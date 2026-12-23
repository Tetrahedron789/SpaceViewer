//! Turns parsed records into a [`Tree`].

use super::collect::{Chunk, Extension, Link, Record};
use super::record::Reference;
use super::unsupported;
use crate::tree::{Batch, FileName, Tree, flags};
use crate::walk::{Progress, ScanError};

const ROOT_RECORD: u32 = 5;
const EXTEND_RECORD: u32 = 11;
/// Records below this number are the file system's own files.
const FIRST_FREE_RECORD: u32 = 16;
const ORPHANS: &str = "[Orphaned files]";

pub(super) fn assemble(
    chunks: Vec<Chunk>,
    root_path: &str,
    progress: &Progress,
) -> Result<Tree, ScanError> {
    let mut table = Table::merge(chunks)?;
    let root = table.records.get_mut(ROOT_RECORD as usize);
    let Some(root) = root.filter(|root| root.in_use && root.is_dir()) else {
        return Err(unsupported("its root folder is missing"));
    };
    root.flags &= !flags::REPARSE;
    root.placed = true;

    let mut batches = table.place_reachable(progress)?;
    table.place_orphans(&mut batches);
    drop(table);

    if progress.is_cancelled() {
        return Err(ScanError::Cancelled);
    }
    let (batches, files) = batches.finish();
    Ok(Tree::from_batches_with_files(
        root_path,
        flags::DIR,
        batches,
        files,
    ))
}

/// The whole MFT, with extension records folded into their base records.
struct Table {
    records: Vec<Record>,
    links: Vec<Link>,
    names: String,
}

impl Table {
    fn merge(chunks: Vec<Chunk>) -> Result<Self, ScanError> {
        let sum = |count: fn(&Chunk) -> usize| chunks.iter().map(count).sum::<usize>();
        let (names, links) = (
            sum(|chunk| chunk.names.len()),
            sum(|chunk| chunk.links.len()),
        );
        let records = sum(|chunk| chunk.records.len());
        // Ids and name positions are 32-bit; orphans add at most one node per record.
        if u32::try_from(names.saturating_add(ORPHANS.len())).is_err()
            || u32::try_from(links.saturating_add(records).saturating_add(2)).is_err()
        {
            return Err(unsupported("it has too many files"));
        }
        let mut table = Self {
            records: Vec::with_capacity(records),
            links: Vec::with_capacity(links),
            names: String::with_capacity(names),
        };
        let mut extensions = Vec::new();
        for chunk in chunks {
            let base = table.names.len() as u32;
            table.records.extend_from_slice(&chunk.records);
            table.names.push_str(&chunk.names);
            table.links.extend(chunk.links.into_iter().map(|link| Link {
                name_start: base + link.name_start,
                ..link
            }));
            extensions.extend(chunk.extensions);
        }
        for extension in &extensions {
            table.extend_record(extension);
        }
        table.settle_flags();
        Ok(table)
    }

    fn extend_record(&mut self, extension: &Extension) {
        if let Some(record) = self.records.get_mut(extension.owner.record as usize)
            && record.accepts(extension.owner.sequence)
        {
            record.allocated = record.allocated.saturating_add(extension.allocated);
            record.logical = record.logical.saturating_add(extension.logical);
            record.flags |= extension.flags;
        }
    }

    fn settle_flags(&mut self) {
        for record in self.records.iter_mut().take(FIRST_FREE_RECORD as usize) {
            record.flags |= flags::SYSTEM | flags::HIDDEN;
        }
        for record in &mut self.records {
            if record.flags & (flags::DIR | flags::REPARSE) != 0 {
                record.allocated = 0;
                record.logical = 0;
            }
        }
        for link in &self.links {
            if link.parent.record == EXTEND_RECORD
                && let Some(record) = self.records.get_mut(link.owner.record as usize)
                && record.accepts(link.owner.sequence)
            {
                record.flags |= flags::SYSTEM | flags::HIDDEN;
            }
        }
    }

    fn owner(&self, link: &Link) -> Option<&Record> {
        self.resolve(link.owner)
    }

    fn resolve(&self, reference: Reference) -> Option<&Record> {
        self.records
            .get(reference.record as usize)
            .filter(|record| record.accepts(reference.sequence))
    }

    fn name(&self, link: &Link) -> &str {
        let start = link.name_start as usize;
        &self.names[start..start + usize::from(link.name_len)]
    }

    /// Whether the link connects an existing file to an existing, listable folder.
    fn is_valid(&self, link: &Link) -> bool {
        link.owner.record != ROOT_RECORD
            && self.owner(link).is_some()
            && self
                .resolve(link.parent)
                .is_some_and(|parent| parent.flags & (flags::DIR | flags::REPARSE) == flags::DIR)
    }

    /// Groups the valid links by parent: those of folder `n` are at `starts[n]..starts[n + 1]`.
    fn index_children(&mut self) -> (Vec<u32>, Vec<u32>) {
        let mut starts = vec![0u32; self.records.len() + 1];
        let mut valid = Vec::with_capacity(self.links.len());
        for index in 0..self.links.len() {
            let link = self.links[index];
            if self.is_valid(&link) {
                starts[link.parent.record as usize] += 1;
                let owner = &mut self.records[link.owner.record as usize];
                owner.links = owner.links.saturating_add(1);
                valid.push(index as u32);
            }
        }
        let mut end = 0;
        for start in &mut starts {
            end += *start;
            *start = end;
        }
        let mut children = vec![0; valid.len()];
        for index in valid.into_iter().rev() {
            let start = &mut starts[self.links[index as usize].parent.record as usize];
            *start -= 1;
            children[*start as usize] = index;
        }
        (starts, children)
    }

    /// Lays out everything connected to the root, breadth first.
    fn place_reachable(&mut self, progress: &Progress) -> Result<Batches, ScanError> {
        /// A name of a file that has several, and where it ended up.
        struct Shared {
            link: Link,
            file: u64,
            position: Position,
        }

        let (starts, children) = self.index_children();
        let mut batches = Batches::default();
        let mut shared = Vec::new();
        let mut folders = std::collections::VecDeque::from([(ROOT_RECORD, Position::default())]);
        while let Some((folder, position)) = folders.pop_front() {
            if progress.is_cancelled() {
                return Err(ScanError::Cancelled);
            }
            let range = starts[folder as usize] as usize..starts[folder as usize + 1] as usize;
            // The root always gets a batch, so that orphans can be added to it.
            if range.is_empty() && folder != ROOT_RECORD {
                continue;
            }
            let number = batches.open(position);
            for &link in &children[range] {
                let link = self.links[link as usize];
                let owner = &mut self.records[link.owner.record as usize];
                // A folder has one name. Honouring more could connect it to itself.
                if owner.is_dir() && std::mem::replace(&mut owner.placed, true) {
                    continue;
                }
                owner.placed = true;
                let owner = *owner;
                let index = batches.push(number, self.name(&link), link.is_lossy, &owner);
                if owner.is_dir() {
                    if owner.flags & flags::REPARSE == 0 {
                        folders.push_back((link.owner.record, Position::new(number, index)));
                    }
                } else if owner.links > 1 {
                    shared.push(Shared {
                        link,
                        file: u64::from(owner.sequence) << 48 | u64::from(link.owner.record),
                        position: Position::new(number, index),
                    });
                }
            }
        }

        shared.sort_unstable_by(|a, b| {
            let key = |shared: &Shared| (shared.link.owner.record, shared.link.parent.record);
            key(a)
                .cmp(&key(b))
                .then_with(|| self.name(&a.link).cmp(self.name(&b.link)))
        });
        // The size goes to the name that comes first.
        batches.shared = shared
            .into_iter()
            .map(|shared| (shared.file, shared.position))
            .collect();
        Ok(batches)
    }

    /// Keeps files whose folder is gone, so that the space they use is accounted for.
    fn place_orphans(&mut self, batches: &mut Batches) {
        let mut orphans = None;
        let mut place = |record: &mut Record, name: &str, is_lossy| {
            if record.placed || (record.allocated, record.logical) == (0, 0) {
                return;
            }
            record.placed = true;
            let number = *orphans.get_or_insert_with(|| batches.open_orphans());
            batches.push(number, name, is_lossy, record);
        };
        for link in &self.links {
            if let Some(record) = self.records.get_mut(link.owner.record as usize)
                && record.accepts(link.owner.sequence)
            {
                let start = link.name_start as usize;
                let name = &self.names[start..start + usize::from(link.name_len)];
                place(record, name, link.is_lossy);
            }
        }
        // Unlike the names found on disk, these have not been counted towards the 4 GiB limit.
        let mut room = (u32::MAX as usize).saturating_sub(self.names.len() + ORPHANS.len());
        for (number, record) in self.records.iter_mut().enumerate() {
            if record.in_use && !record.placed {
                let name = format!("[Record {number}]");
                let Some(left) = room.checked_sub(name.len()) else {
                    break;
                };
                room = left;
                place(record, &name, true);
            }
        }
    }
}

/// Position of a folder among the batches; the root has none and uses the default.
#[derive(Clone, Copy, Default)]
struct Position {
    batch: u32,
    index: u32,
}

impl Position {
    fn new(batch: usize, index: usize) -> Self {
        Self {
            batch: batch as u32,
            index: index as u32,
        }
    }

    /// The node id, once the batch has been given its first one.
    fn id(self, batches: &[Batch]) -> u32 {
        batches[self.batch as usize].first_id + self.index
    }
}

/// Batches in breadth-first order. Ids are handed out last because the root may still grow.
#[derive(Default)]
struct Batches {
    batches: Vec<Batch>,
    parents: Vec<Position>,
    /// File references and names of files that have several.
    shared: Vec<(u64, Position)>,
}

impl Batches {
    fn open(&mut self, parent: Position) -> usize {
        self.batches.push(Batch::default());
        self.parents.push(parent);
        self.batches.len() - 1
    }

    fn push(&mut self, batch: usize, name: &str, is_lossy: bool, record: &Record) -> usize {
        let lossy = if is_lossy { flags::LOSSY_NAME } else { 0 };
        let batch = &mut self.batches[batch];
        batch.push(
            name,
            record.flags | lossy,
            record.allocated,
            record.logical,
            record.modified,
        );
        batch.len() - 1
    }

    fn open_orphans(&mut self) -> usize {
        let folder = Record {
            flags: flags::DIR | flags::SYSTEM,
            ..Record::default()
        };
        let index = self.push(0, ORPHANS, true, &folder);
        self.open(Position::new(0, index))
    }

    fn finish(self) -> (Vec<Batch>, Vec<FileName>) {
        let mut batches = self.batches;
        let mut next = 1;
        for number in 0..batches.len() {
            let parent = self.parents[number];
            let parent = match number {
                0 => 0,
                _ => parent.id(&batches),
            };
            let batch = &mut batches[number];
            batch.first_id = next;
            batch.parent = parent;
            next += batch.len() as u32;
        }
        let files = self.shared.into_iter().map(|(file, position)| FileName {
            file,
            node: position.id(&batches),
        });
        let files = files.collect();
        (batches, files)
    }
}

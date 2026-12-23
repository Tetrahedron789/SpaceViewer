//! What the files below each folder have in common, for drawing a folder as a single tile.

use crate::category::Category;
use crate::tree::{NodeId, SizeMetric, Tree};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gist {
    /// Position in [`Category::ALL`], or [`NONE`].
    kinds: Vec<u8>,
    /// Latest change of any file below, in seconds since 1970; zero if there is none.
    newest: Vec<u32>,
}

const NONE: u8 = u8::MAX;

impl Gist {
    pub fn compute(tree: &Tree, metric: SizeMetric) -> Self {
        let nodes = || (0..tree.len() as u32).map(NodeId);
        let category = |extension: u16| {
            let category = Category::of_extension(tree.extension_name(extension));
            let position = Category::ALL.iter().position(|&other| other == category);
            position.unwrap_or(0) as u8
        };
        let categories: Vec<u8> = (0..tree.extension_count())
            .map(|extension| category(extension as u16))
            .collect();

        // Single precision is plenty for finding the largest of a few sums.
        type Totals = [f32; Category::ALL.len()];
        let mut slots = vec![0u32; tree.len()];
        let mut totals: Vec<Totals> = Vec::new();
        for id in nodes().filter(|&id| tree.is_dir(id) && !tree.is_removed(id)) {
            slots[id.0 as usize] = totals.len() as u32;
            totals.push(Totals::default());
        }

        let mut gist = Self {
            kinds: vec![NONE; tree.len()],
            newest: vec![0; tree.len()],
        };
        // Children always come after their parent, so backwards every folder is complete when it
        // is reached.
        for id in nodes().rev().filter(|&id| !tree.is_removed(id)) {
            let index = id.0 as usize;
            let parent = tree.parent(id).map(|parent| parent.0 as usize);
            let newest = if tree.is_dir(id) {
                let own = totals[slots[index] as usize];
                gist.kinds[index] = (0..)
                    .zip(own)
                    .filter(|&(_, bytes)| bytes > 0.0)
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map_or(NONE, |(kind, _)| kind);
                if let Some(parent) = parent {
                    let sums = &mut totals[slots[parent] as usize];
                    sums.iter_mut().zip(own).for_each(|(sum, own)| *sum += own);
                }
                gist.newest[index]
            } else {
                if let Some(parent) = parent {
                    let kind = categories[usize::from(tree.extension_id(id))];
                    totals[slots[parent] as usize][usize::from(kind)] +=
                        tree.size(id, metric) as f32;
                }
                tree.modified(id).unwrap_or(0)
            };
            if let Some(parent) = parent {
                gist.newest[parent] = gist.newest[parent].max(newest);
            }
        }
        gist
    }

    /// The category that takes most of the space in a folder.
    pub fn category(&self, folder: NodeId) -> Option<Category> {
        let &kind = self.kinds.get(folder.0 as usize)?;
        Category::ALL.get(usize::from(kind)).copied()
    }

    /// When a file in the folder last changed.
    pub fn newest(&self, folder: NodeId) -> Option<u32> {
        let &newest = self.newest.get(folder.0 as usize)?;
        (newest != 0).then_some(newest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Batch, flags};

    #[test]
    fn sums_up_folders() {
        let mut root = Batch::new(0);
        root.first_id = 1;
        root.push("media", flags::DIR, 0, 0, 5);
        root.push("empty", flags::DIR, 0, 0, 5);
        root.push("notes.txt", 0, 10, 100_000, 900);
        let mut media = Batch::new(1);
        media.first_id = 4;
        media.push("clips", flags::DIR, 0, 0, 5);
        media.push("song.mp3", 0, 60, 60, 300);
        let mut clips = Batch::new(4);
        clips.first_id = 6;
        clips.push("a.mp4", 0, 50, 50, 100);
        clips.push("b.mkv", 0, 40, 40, 200);
        let tree = Tree::from_batches("C:\\", flags::DIR, vec![root, media, clips]);
        let node = |path: &str| tree.find(path).unwrap();

        let gist = Gist::compute(&tree, SizeMetric::Allocated);
        assert_eq!(
            gist.category(node("C:\\media\\clips")),
            Some(Category::Video)
        );
        assert_eq!(gist.category(node("C:\\media")), Some(Category::Video));
        assert_eq!(gist.category(NodeId::ROOT), Some(Category::Video));
        assert_eq!(gist.category(node("C:\\empty")), None);
        assert_eq!(gist.category(node("C:\\notes.txt")), None);
        assert_eq!(gist.newest(node("C:\\media\\clips")), Some(200));
        assert_eq!(gist.newest(node("C:\\media")), Some(300));
        assert_eq!(gist.newest(NodeId::ROOT), Some(900));
        assert_eq!(gist.newest(node("C:\\empty")), None);
        assert_eq!(gist.category(NodeId(1000)), None);

        let logical = Gist::compute(&tree, SizeMetric::Logical);
        assert_eq!(logical.category(NodeId::ROOT), Some(Category::Document));
    }
}

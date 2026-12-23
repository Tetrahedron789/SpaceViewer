//! Aggregates over a subtree.

use crate::category::Category;
use crate::tree::{NodeId, SizeMetric, Tree};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionTotal {
    /// Lowercase extension without the dot; empty for files that have none.
    pub extension: String,
    pub extension_id: u16,
    pub category: Category,
    pub bytes: u64,
    pub files: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CategoryTotal {
    pub category: Category,
    pub bytes: u64,
    pub files: u32,
}

/// Per-extension totals beneath `root`, largest first, ties by name.
pub fn extensions(tree: &Tree, root: NodeId, metric: SizeMetric) -> Vec<ExtensionTotal> {
    let mut totals = vec![(0u64, 0u32); tree.extension_count()];
    for_each_file(tree, root, |id| {
        let (bytes, files) = &mut totals[usize::from(tree.extension_id(id))];
        *bytes = bytes.saturating_add(tree.size(id, metric));
        *files += 1;
    });
    let mut result: Vec<_> = (0u16..)
        .zip(totals)
        .filter(|&(_, (_, files))| files > 0)
        .map(|(extension_id, (bytes, files))| {
            let extension = tree.extension_name(extension_id);
            ExtensionTotal {
                extension: extension.to_owned(),
                extension_id,
                category: Category::of_extension(extension),
                bytes,
                files,
            }
        })
        .collect();
    result.sort_unstable_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| a.extension.cmp(&b.extension))
    });
    result
}

/// Per-category totals, largest first; empty categories are omitted.
pub fn categories(extensions: &[ExtensionTotal]) -> Vec<CategoryTotal> {
    let mut totals = Category::ALL.map(|category| CategoryTotal {
        category,
        bytes: 0,
        files: 0,
    });
    for extension in extensions {
        if let Some(total) = totals
            .iter_mut()
            .find(|total| total.category == extension.category)
        {
            total.bytes = total.bytes.saturating_add(extension.bytes);
            total.files += extension.files;
        }
    }
    let mut result: Vec<_> = totals.into_iter().filter(|total| total.files > 0).collect();
    result.sort_by_key(|total| Reverse(total.bytes));
    result
}

/// The `limit` largest files beneath `root`, largest first. Uses a bounded heap.
pub fn largest_files(tree: &Tree, root: NodeId, metric: SizeMetric, limit: usize) -> Vec<NodeId> {
    let mut largest = Largest::new(limit);
    for_each_file(tree, root, |id| largest.push(tree.size(id, metric), id));
    largest.into_vec()
}

fn for_each_file(tree: &Tree, root: NodeId, mut visit: impl FnMut(NodeId)) {
    if root == NodeId::ROOT {
        // A linear pass is much kinder to the cache than following child ranges.
        (1..tree.len() as u32)
            .map(NodeId)
            .filter(|&id| !tree.is_removed(id) && !tree.is_dir(id))
            .for_each(visit);
    } else {
        tree.descendants(root)
            .skip(1)
            .filter(|&id| !tree.is_dir(id))
            .for_each(&mut visit);
    }
}

/// Keeps the `limit` largest nodes offered to it; equal sizes are ordered by id.
pub(crate) struct Largest {
    limit: usize,
    heap: BinaryHeap<Reverse<(u64, Reverse<NodeId>)>>,
}

impl Largest {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            heap: BinaryHeap::new(),
        }
    }

    pub(crate) fn push(&mut self, size: u64, id: NodeId) {
        let item = (size, Reverse(id));
        if self.heap.len() < self.limit {
            self.heap.push(Reverse(item));
        } else if let Some(mut least) = self.heap.peek_mut()
            && item > least.0
        {
            *least = Reverse(item);
        }
    }

    /// Largest first.
    pub(crate) fn into_vec(self) -> Vec<NodeId> {
        self.heap
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse((_, Reverse(id)))| id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::testing::{Dir, File, tree};

    fn sample() -> Tree {
        tree(
            "C:\\",
            vec![
                File("a.mp4", 100),
                File("noext", 7),
                Dir(
                    "sub",
                    vec![
                        File("b.MP4", 50),
                        File("c.zip", 150),
                        File("d.rs", 1),
                        Dir("deep", vec![File("e.7z", 150), File("f.rs", 2)]),
                    ],
                ),
            ],
        )
    }

    fn summary(tree: &Tree, root: NodeId) -> Vec<(String, u64, u32)> {
        extensions(tree, root, SizeMetric::Allocated)
            .into_iter()
            .map(|total| (total.extension, total.bytes, total.files))
            .collect()
    }

    fn names(tree: &Tree, ids: &[NodeId]) -> Vec<String> {
        ids.iter().map(|&id| tree.name(id).to_owned()).collect()
    }

    fn row(extension: &str, bytes: u64, files: u32) -> (String, u64, u32) {
        (extension.to_owned(), bytes, files)
    }

    #[test]
    fn extensions_are_totalled_and_sorted() {
        let mut tree = sample();
        assert_eq!(
            summary(&tree, NodeId::ROOT),
            [
                row("7z", 150, 1),
                row("mp4", 150, 2),
                row("zip", 150, 1),
                row("", 7, 1),
                row("rs", 3, 2),
            ]
        );
        let deep = tree.find("C:\\sub\\deep").unwrap();
        assert_eq!(summary(&tree, deep), [row("7z", 150, 1), row("rs", 2, 1)]);
        tree.remove(deep);
        assert_eq!(summary(&tree, NodeId::ROOT).len(), 4);
        let sub = tree.find("C:\\sub").unwrap();
        assert_eq!(
            summary(&tree, sub),
            [row("zip", 150, 1), row("mp4", 50, 1), row("rs", 1, 1)]
        );
    }

    #[test]
    fn extension_ids_and_categories_are_filled_in() {
        let tree = sample();
        for total in extensions(&tree, NodeId::ROOT, SizeMetric::Logical) {
            assert_eq!(tree.extension_name(total.extension_id), total.extension);
            assert_eq!(total.category, Category::of_extension(&total.extension));
        }
    }

    #[test]
    fn categories_merge_extensions() {
        let total = |extension: &str, category, bytes, files| ExtensionTotal {
            extension: extension.to_owned(),
            extension_id: 0,
            category,
            bytes,
            files,
        };
        let input = [
            total("mp4", Category::Video, 100, 2),
            total("zip", Category::Archive, 80, 1),
            total("7z", Category::Archive, 70, 4),
            total("lnk", Category::Other, 0, 3),
        ];
        let result: Vec<_> = categories(&input)
            .into_iter()
            .map(|total| (total.category, total.bytes, total.files))
            .collect();
        assert_eq!(
            result,
            [
                (Category::Archive, 150, 5),
                (Category::Video, 100, 2),
                (Category::Other, 0, 3)
            ]
        );
        assert!(categories(&[]).is_empty());
    }

    #[test]
    fn largest_files_are_bounded_and_ordered() {
        let mut tree = sample();
        let metric = SizeMetric::Allocated;
        let top = largest_files(&tree, NodeId::ROOT, metric, 3);
        assert_eq!(names(&tree, &top), ["c.zip", "e.7z", "a.mp4"]);
        assert!(largest_files(&tree, NodeId::ROOT, metric, 0).is_empty());
        assert_eq!(
            largest_files(&tree, NodeId::ROOT, metric, usize::MAX).len(),
            7
        );
        tree.remove(top[0]);
        let sub = tree.find("C:\\sub").unwrap();
        let top = largest_files(&tree, sub, metric, 2);
        assert_eq!(names(&tree, &top), ["e.7z", "b.MP4"]);
        assert!(largest_files(&tree, top[0], metric, 5).is_empty());
    }
}

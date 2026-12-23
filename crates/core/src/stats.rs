//! Aggregates over a subtree.

use crate::category::Category;
use crate::tree::{NodeId, SizeMetric, Tree};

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
pub fn extensions(_tree: &Tree, _root: NodeId, _metric: SizeMetric) -> Vec<ExtensionTotal> {
    todo!()
}

/// Per-category totals, largest first; empty categories are omitted.
pub fn categories(_extensions: &[ExtensionTotal]) -> Vec<CategoryTotal> {
    todo!()
}

/// The `limit` largest files beneath `root`, largest first. Uses a bounded heap.
pub fn largest_files(
    _tree: &Tree,
    _root: NodeId,
    _metric: SizeMetric,
    _limit: usize,
) -> Vec<NodeId> {
    todo!()
}

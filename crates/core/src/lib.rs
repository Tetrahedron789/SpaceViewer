//! Platform-neutral engine for SpaceViewer: the file tree, treemap layout, statistics, search,
//! a parallel directory walker and a raw NTFS Master File Table reader.

pub mod category;
pub mod export;
pub mod format;
pub mod gist;
pub mod layout;
pub mod nav;
pub mod ntfs;
pub mod search;
pub mod settings;
pub mod stats;
pub mod tree;
pub mod update;
pub mod walk;

pub use tree::{NodeId, SizeMetric, Tree};

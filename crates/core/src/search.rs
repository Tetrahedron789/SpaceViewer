//! Filter box syntax and matching.
//!
//! Terms are separated by spaces and must all match; `"quoted text"` keeps spaces.
//! * `report` - name contains the text, ignoring case
//! * `*.iso`, `img_????.jpg` - whole-name wildcard when the term has `*` or `?`
//! * `ext:mp4` or `ext:mp4,mkv` - extension
//! * `>100mb`, `<4kb`, `>=1.5gb`, `<=10`, also `size:>100mb` - size (binary units; b/k/kb/m/mb/g/gb/t/tb)
//! * `type:video` - category, matched against the label or its singular
//! * `older:1y`, `newer:30d` - last write age (d, w, m = 30 days, y = 365 days); unknown dates never match
//! * `-term` - excludes

use crate::tree::{NodeId, SizeMetric, Tree};

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    // private fields go here
}

impl Query {
    /// `None` when the text has no terms. Malformed operators are treated as plain name text.
    pub fn parse(_text: &str) -> Option<Self> {
        todo!()
    }

    /// Whether a single *file* matches. Folders match on name terms only when every term is a
    /// name or wildcard term.
    pub fn matches(&self, _tree: &Tree, _id: NodeId, _metric: SizeMetric, _now: i64) -> bool {
        todo!()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Matches {
    /// One bit per tree slot: the node matches, lies in a matching folder, or contains a match.
    lit: Vec<u64>,
    /// Matching files, and matching folders' files, counted once.
    pub files: u32,
    pub bytes: u64,
    /// Directly matching nodes (files or folders), largest first, at most `limit`.
    pub top: Vec<NodeId>,
}

impl Matches {
    /// Evaluates `query` over the live nodes beneath `root`.
    pub fn compute(
        _tree: &Tree,
        _root: NodeId,
        _query: &Query,
        _metric: SizeMetric,
        _now: i64,
        _limit: usize,
    ) -> Self {
        todo!()
    }

    /// Whether the node should be drawn at full strength.
    pub fn is_lit(&self, _id: NodeId) -> bool {
        todo!()
    }
}

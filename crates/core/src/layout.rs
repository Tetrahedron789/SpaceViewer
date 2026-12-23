//! Nested squarified treemap layout, in device-independent pixels.

use crate::tree::{NodeId, SizeMetric, Tree};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub bounds: Rect,
    pub metric: SizeMetric,
    /// Height of the caption strip on folders tall and wide enough to carry one.
    pub header: f32,
    /// Inner margin between a folder's edge and its contents.
    pub padding: f32,
    /// Gap between siblings.
    pub gap: f32,
    /// Cells thinner than this on either axis are merged into a [`Kind::Rest`] cell.
    pub min_side: f32,
    /// Free bytes to show next to the root's children; zero to hide.
    pub free: u64,
    /// Used bytes the scan could not attribute to any file; zero to hide.
    pub unaccounted: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `open` folders have a caption and visible contents; closed ones are drawn as a solid cell.
    Folder {
        open: bool,
    },
    File,
    /// `count` siblings too small to draw individually, `bytes` in total. `node` is their parent.
    Rest {
        count: u32,
        bytes: u64,
    },
    /// Free space on the drive. `node` is the view root.
    Free {
        bytes: u64,
    },
    /// Space in use that the scan could not see. `node` is the view root.
    Unaccounted {
        bytes: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub rect: Rect,
    pub node: NodeId,
    pub kind: Kind,
    /// Zero for direct children of the view root.
    pub depth: u16,
    /// Index one past this cell's last descendant; cells are stored in pre-order.
    pub end: u32,
}

/// Cells in painter's order: every folder precedes its contents.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub cells: Vec<Cell>,
}

impl Layout {
    /// Lays out the contents of `view`; the view folder itself gets no cell.
    pub fn compute(_tree: &Tree, _view: NodeId, _options: &Options) -> Self {
        todo!()
    }

    /// Innermost cell under the point. A point on an open folder's caption or padding hits the
    /// folder. Gaps between siblings resolve to the enclosing folder, or `None` at top level.
    pub fn hit_test(&self, _x: f32, _y: f32) -> Option<usize> {
        todo!()
    }

    /// The cell showing `node`, if it is big enough to be drawn.
    /// Never returns `Rest`, `Free` or `Unaccounted` cells.
    pub fn cell_of(&self, _node: NodeId) -> Option<usize> {
        todo!()
    }

    /// The cell showing `node` or, failing that, its nearest drawn ancestor.
    pub fn nearest_cell(&self, _tree: &Tree, _node: NodeId) -> Option<usize> {
        todo!()
    }

    /// Best spatial neighbour among cells sharing the same parent cell, for arrow keys.
    pub fn neighbor(&self, _from: usize, _direction: Direction) -> Option<usize> {
        todo!()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

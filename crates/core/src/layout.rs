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
    pub fn compute(tree: &Tree, view: NodeId, options: &Options) -> Self {
        let mut cells: Vec<Cell> = Vec::new();
        let bounds = options.bounds;
        let edges = [bounds.x, bounds.y, bounds.right(), bounds.bottom()];
        if view.index() >= tree.len() || !edges.into_iter().all(f32::is_finite) {
            return Self { cells };
        }

        let mut packer = Packer::new(options);
        let extras = [
            (
                Kind::Free {
                    bytes: options.free,
                },
                options.free,
            ),
            (
                Kind::Unaccounted {
                    bytes: options.unaccounted,
                },
                options.unaccounted,
            ),
        ];
        // An explicit stack, because nesting is only bounded by the tree when there is no caption.
        let mut pending = Vec::new();
        packer.pack(tree, view, Area::of(bounds), &extras, 0, &mut pending);
        pending.reverse();
        while let Some(step) = pending.pop() {
            let mut cell = match step {
                Step::Close(index) => {
                    cells[index].end = cells.len() as u32;
                    continue;
                }
                Step::Place(cell) => cell,
            };
            let index = cells.len();
            cell.end = index as u32 + 1;
            if matches!(cell.kind, Kind::Folder { .. })
                && let Some(content) = packer.content(cell.rect)
            {
                pending.push(Step::Close(index));
                let start = pending.len();
                let depth = cell.depth.saturating_add(1);
                packer.pack(tree, cell.node, content, &[], depth, &mut pending);
                if pending.len() == start {
                    pending.pop();
                } else {
                    pending[start..].reverse();
                    cell.kind = Kind::Folder { open: true };
                }
            }
            cells.push(cell);
        }
        Self { cells }
    }

    /// Innermost cell under the point. A point on an open folder's caption or padding hits the
    /// folder. Gaps between siblings resolve to the enclosing folder, or `None` at top level.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<usize> {
        self.innermost(|cell| cell.rect.contains(x, y))
    }

    /// The cell showing `node`, if it is big enough to be drawn.
    /// Never returns `Rest`, `Free` or `Unaccounted` cells.
    pub fn cell_of(&self, node: NodeId) -> Option<usize> {
        self.cells
            .iter()
            .position(|cell| cell.node == node && cell.shows_node())
    }

    /// The cell showing `node` or, failing that, its nearest drawn ancestor.
    pub fn nearest_cell(&self, tree: &Tree, node: NodeId) -> Option<usize> {
        if node.index() >= tree.len() {
            return None;
        }
        // Sorted, because parents have smaller ids than their children.
        let ancestry = tree.ancestry(node);
        self.innermost(|cell| cell.shows_node() && ancestry.binary_search(&cell.node).is_ok())
    }

    /// Best spatial neighbour for arrow keys: a cell beside `from` in the same parent cell, else
    /// beside one of the enclosing cells, else anything in that direction in the same parent.
    pub fn neighbor(&self, from: usize, direction: Direction) -> Option<usize> {
        self.cells.get(from)?;
        std::iter::successors(Some(from), |&index| self.parent(index))
            .find_map(|index| self.sibling_toward(index, direction, true))
            .or_else(|| self.sibling_toward(from, direction, false))
    }

    fn parent(&self, index: usize) -> Option<usize> {
        (0..index)
            .rev()
            .find(|&parent| self.cells[parent].end as usize > index)
    }

    fn sibling_toward(&self, from: usize, direction: Direction, beside: bool) -> Option<usize> {
        let origin = self.cells[from].rect;
        let siblings = match self.parent(from) {
            Some(parent) => parent + 1..self.cells[parent].end as usize,
            None => 0..self.cells.len(),
        };

        struct Candidate {
            index: usize,
            distance: f32,
            offset: f32,
        }
        let mut candidates = Vec::new();
        let mut index = siblings.start;
        while index < siblings.end {
            let rect = self.cells[index].rect;
            let ahead = match direction {
                Direction::Left => origin.x - rect.right(),
                Direction::Right => rect.x - origin.right(),
                Direction::Up => origin.y - rect.bottom(),
                Direction::Down => rect.y - origin.bottom(),
            };
            if index != from && ahead >= 0.0 {
                let (from_side, to_side) = match direction {
                    Direction::Left | Direction::Right => {
                        ((origin.y, origin.bottom()), (rect.y, rect.bottom()))
                    }
                    Direction::Up | Direction::Down => {
                        ((origin.x, origin.right()), (rect.x, rect.right()))
                    }
                };
                let aside = from_side.0.max(to_side.0) - from_side.1.min(to_side.1);
                if aside < 0.0 || !beside {
                    candidates.push(Candidate {
                        index,
                        distance: ahead.hypot(aside.max(0.0)),
                        offset: ((from_side.0 + from_side.1) - (to_side.0 + to_side.1)).abs(),
                    });
                }
            }
            index = self.next_sibling(index);
        }

        // Cells along a shared edge are equally near up to rounding; prefer the best aligned one.
        let nearest = candidates
            .iter()
            .map(|candidate| candidate.distance)
            .fold(f32::INFINITY, f32::min);
        candidates
            .into_iter()
            .filter(|candidate| candidate.distance <= nearest + 0.5)
            .min_by(|a, b| a.offset.total_cmp(&b.offset))
            .map(|candidate| candidate.index)
    }

    /// Descends through matching cells, assuming at most one sibling matches at each level.
    fn innermost(&self, matches: impl Fn(&Cell) -> bool) -> Option<usize> {
        let mut found = None;
        let mut index = 0;
        let mut end = self.cells.len();
        while index < end {
            let next = self.next_sibling(index);
            if matches(&self.cells[index]) {
                found = Some(index);
                end = next.min(end);
                index += 1;
            } else {
                index = next;
            }
        }
        found
    }

    fn next_sibling(&self, index: usize) -> usize {
        (self.cells[index].end as usize).max(index + 1)
    }
}

impl Cell {
    fn shows_node(&self) -> bool {
        matches!(self.kind, Kind::File | Kind::Folder { .. })
    }
}

/// Work list entry; `Close` fills in the `end` of an open folder once its contents are placed.
enum Step {
    Place(Cell),
    Close(usize),
}

/// Rectangle by its edges, in double precision so that siblings share them exactly.
#[derive(Clone, Copy)]
struct Area {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Area {
    fn of(rect: Rect) -> Self {
        Self {
            left: rect.x.into(),
            top: rect.y.into(),
            right: rect.right().into(),
            bottom: rect.bottom().into(),
        }
    }

    fn width(&self) -> f64 {
        self.right - self.left
    }

    fn height(&self) -> f64 {
        self.bottom - self.top
    }

    fn transposed_if(self, condition: bool) -> Self {
        if condition {
            Self {
                left: self.top,
                top: self.left,
                right: self.bottom,
                bottom: self.right,
            }
        } else {
            self
        }
    }

    /// `None` if the area vanishes at the precision of the coordinates.
    fn to_rect(self) -> Option<Rect> {
        fn span(from: f64, to: f64) -> Option<(f32, f32)> {
            let (from, to) = (from as f32, to as f32);
            let mut length = to - from;
            while length > 0.0 && from + length > to {
                length = length.next_down();
            }
            (length > 0.0).then_some((from, length))
        }
        let (x, w) = span(self.left, self.right)?;
        let (y, h) = span(self.top, self.bottom)?;
        Some(Rect { x, y, w, h })
    }
}

struct Item {
    node: NodeId,
    kind: Kind,
    size: u64,
}

struct Packer {
    metric: SizeMetric,
    header: f64,
    padding: f64,
    gap: f64,
    min_side: f64,
    items: Vec<Item>,
    areas: Vec<f64>,
}

impl Packer {
    fn new(options: &Options) -> Self {
        let length = |value: f32| {
            if value.is_finite() {
                f64::from(value.max(0.0))
            } else {
                0.0
            }
        };
        Self {
            metric: options.metric,
            header: length(options.header),
            padding: length(options.padding),
            gap: length(options.gap),
            // Without a floor, a folder of a million tiny files would get a million cells.
            min_side: length(options.min_side).max(1.0),
            items: Vec::new(),
            areas: Vec::new(),
        }
    }

    /// Room for a folder's contents, or `None` if it is too small to open.
    fn content(&self, rect: Rect) -> Option<Area> {
        let outer = Area::of(rect);
        let inner = Area {
            left: outer.left + self.padding,
            top: outer.top + self.header,
            right: outer.right - self.padding,
            bottom: outer.bottom - self.padding,
        };
        (outer.width() >= self.header * 2.5
            && outer.height() >= self.header * 2.0
            && inner.width() >= self.min_side
            && inner.height() >= self.min_side)
            .then_some(inner)
    }

    /// Appends cells for the children of `folder` and any `extras`, filling `bounds`.
    fn pack(
        &mut self,
        tree: &Tree,
        folder: NodeId,
        bounds: Area,
        extras: &[(Kind, u64)],
        depth: u16,
        out: &mut Vec<Step>,
    ) {
        // Every slot includes the gap on its right and bottom, so slots tile without gaps.
        let mut free = Area {
            right: bounds.right + self.gap,
            bottom: bounds.bottom + self.gap,
            ..bounds
        };
        let thinnest = self.min_side + self.gap;
        if free.width() < thinnest || free.height() < thinnest {
            return;
        }
        let space = free.width() * free.height();
        let smallest = thinnest * thinnest;

        let size_of = |node| tree.size(node, self.metric);
        let mut total: f64 = tree.children(folder).map(|node| size_of(node) as f64).sum();
        self.items.clear();
        for &(kind, size) in extras {
            let bytes = size as f64;
            if size > 0 && bytes * space >= smallest * (total + bytes) {
                total += bytes;
                self.items.push(Item {
                    node: folder,
                    kind,
                    size,
                });
            }
        }
        if total <= 0.0 {
            return;
        }

        let scale = space / total;
        let mut rest = Rest::default();
        for node in tree.children(folder) {
            let size = size_of(node);
            if size as f64 * scale >= smallest {
                let kind = if tree.is_dir(node) {
                    Kind::Folder { open: false }
                } else {
                    Kind::File
                };
                self.items.push(Item { node, kind, size });
            } else {
                rest.add(size);
            }
        }
        // Usually sorted already, which the stable sort detects in linear time.
        self.items.sort_by_key(|item| std::cmp::Reverse(item.size));
        self.areas.clear();
        self.areas
            .extend(self.items.iter().map(|item| item.size as f64 * scale));
        if rest.count > 0 {
            self.areas.push(rest.area * scale);
        }

        let mut place = |slot: Area, node, kind| {
            let visible = Area {
                right: (slot.right - self.gap).min(bounds.right),
                bottom: (slot.bottom - self.gap).min(bounds.bottom),
                ..slot
            };
            if let Some(rect) = visible.to_rect() {
                out.push(Step::Place(Cell {
                    rect,
                    node,
                    kind,
                    depth,
                    end: 0,
                }));
            }
        };

        let mut start = 0;
        while start < self.areas.len() {
            // Rows are laid out as columns at the left; wide or tall is a matter of transposition.
            let tall = free.height() > free.width();
            let mut around = free.transposed_if(tall);
            let side = around.height();
            let row = row_length(&self.areas[start..], side, thinnest);
            if row == 0 {
                break;
            }
            let end = start + row;
            let thickness = self.areas[start..end].iter().sum::<f64>() / side;
            let mut slot = around;
            if end < self.areas.len() {
                slot.right = (around.left + thickness).min(around.right);
            }
            for index in start..end {
                slot.bottom = if index + 1 < end {
                    (slot.top + self.areas[index] / thickness).min(around.bottom)
                } else {
                    around.bottom
                };
                let (node, kind) = match self.items.get(index) {
                    Some(item) => (item.node, item.kind),
                    None => (folder, rest.kind()),
                };
                place(slot.transposed_if(tall), node, kind);
                slot.top = slot.bottom;
            }
            around.left = slot.right;
            free = around.transposed_if(tall);
            start = end;
        }

        if start < self.areas.len() && free.width() >= thinnest && free.height() >= thinnest {
            for item in &self.items[start.min(self.items.len())..] {
                if matches!(item.kind, Kind::File | Kind::Folder { .. }) {
                    rest.add(item.size);
                }
            }
            if rest.count > 0 {
                place(free, folder, rest.kind());
            }
        }
    }
}

/// Siblings too small to draw individually.
#[derive(Default)]
struct Rest {
    count: u32,
    bytes: u64,
    area: f64,
}

impl Rest {
    fn add(&mut self, size: u64) {
        if size > 0 {
            self.count += 1;
            self.bytes = self.bytes.saturating_add(size);
            self.area += size as f64;
        }
    }

    fn kind(&self) -> Kind {
        Kind::Rest {
            count: self.count,
            bytes: self.bytes,
        }
    }
}

/// How many of the leading `areas` to stack along `side` for the squarest cells, or zero if every
/// choice has a cell thinner than `thinnest`.
fn row_length(areas: &[f64], side: f64, thinnest: f64) -> usize {
    let (mut sum, mut min, mut max) = (0.0, f64::INFINITY, 0.0_f64);
    let mut best = (f64::INFINITY, 0);
    for (index, &area) in areas.iter().enumerate() {
        sum += area;
        min = min.min(area);
        max = max.max(area);
        let thickness = sum / side;
        // Adding more items only shortens the shortest one further.
        if min / thickness < thinnest {
            break;
        }
        let square = thickness * thickness;
        let worst = (max / square).max(square / min);
        if worst > best.0 {
            break;
        }
        if thickness >= thinnest {
            best = (worst, index + 1);
        }
    }
    best.1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::testing::{Dir, File, Item, tree};
    use crate::tree::{Batch, flags};

    /// SplitMix64.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
        fn below(&mut self, limit: u64) -> u64 {
            self.next() % limit
        }
        fn within(&mut self, low: f32, high: f32) -> f32 {
            low + (high - low) * (self.below(10_001) as f32 / 10_000.0)
        }
    }

    fn options(w: f32, h: f32) -> Options {
        Options {
            bounds: Rect::new(0.0, 0.0, w, h),
            metric: SizeMetric::Allocated,
            header: 20.0,
            padding: 3.0,
            gap: 1.0,
            min_side: 4.0,
            free: 0,
            unaccounted: 0,
        }
    }

    /// Random shape and heavy-tailed sizes; the two metrics are unrelated, so one is unsorted.
    fn random_tree(random: &mut Random, nodes: u32) -> Tree {
        let mut batches = Vec::new();
        let mut folders = std::collections::VecDeque::from([0]);
        let mut next = 1;
        while let Some(parent) = folders.pop_front() {
            if next >= nodes {
                break;
            }
            let mut batch = Batch::new(parent);
            batch.first_id = next;
            let exponent = 1 + random.below(3) as i32 * 2;
            for _ in 0..1 + random.below(60) {
                let mut size = || match random.below(12) {
                    0 => 0,
                    _ => ((random.below(1000) as f64 / 100.0).powi(exponent) * 1000.0) as u64,
                };
                let (allocated, logical) = (size(), size());
                if random.below(4) == 0 {
                    folders.push_back(next);
                    batch.push("d", flags::DIR, 0, 0, 0);
                } else {
                    batch.push("f", 0, allocated, logical, 0);
                }
                next += 1;
            }
            batches.push(batch);
        }
        let mut tree = Tree::from_batches("C:\\", flags::DIR, batches);
        for _ in 0..random.below(5) {
            tree.remove(NodeId(random.below(tree.len() as u64) as u32));
        }
        tree
    }

    fn children(layout: &Layout, parent: Option<usize>) -> Vec<usize> {
        let (mut index, end) = match parent {
            Some(parent) => (parent + 1, layout.cells[parent].end as usize),
            None => (0, layout.cells.len()),
        };
        let mut found = Vec::new();
        while index < end {
            found.push(index);
            index = layout.cells[index].end as usize;
        }
        assert_eq!(index, end, "subtrees must nest");
        found
    }

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
    }

    fn check(tree: &Tree, view: NodeId, options: &Options, layout: &Layout) {
        let mut pending = vec![None];
        let mut visited = 0;
        while let Some(parent) = pending.pop() {
            let (outer, owner, depth) = match parent {
                Some(index) => {
                    let cell: Cell = layout.cells[index];
                    let r = cell.rect;
                    let content = Rect::new(
                        r.x + options.padding,
                        r.y + options.header,
                        r.w - 2.0 * options.padding,
                        r.h - options.padding - options.header,
                    );
                    (content, cell.node, cell.depth + 1)
                }
                None => (options.bounds, view, 0),
            };
            let cells = children(layout, parent);
            visited += cells.len();
            let tolerance = 1e-5 * (outer.right().abs() + outer.bottom().abs() + 1.0);
            let mut counted = 0;
            let mut hidden = 0;
            let mut rests = 0;
            for (position, &index) in cells.iter().enumerate() {
                let Cell {
                    rect,
                    node,
                    kind,
                    depth: actual,
                    end,
                } = layout.cells[index];
                assert_eq!(actual, depth);
                assert!(
                    [rect.x, rect.y, rect.w, rect.h]
                        .into_iter()
                        .all(f32::is_finite)
                );
                assert!(rect.w >= options.min_side.max(1.0) - tolerance, "{rect:?}");
                assert!(rect.h >= options.min_side.max(1.0) - tolerance, "{rect:?}");
                assert!(rect.x >= outer.x - tolerance && rect.y >= outer.y - tolerance);
                assert!(
                    rect.right() <= outer.right() + tolerance,
                    "{rect:?} {outer:?}"
                );
                assert!(rect.bottom() <= outer.bottom() + tolerance);
                if let Some(parent) = parent {
                    let r = layout.cells[parent].rect;
                    assert!(rect.x >= r.x && rect.right() <= r.right());
                    assert!(rect.y >= r.y && rect.bottom() <= r.bottom());
                }
                for &other in &cells[position + 1..] {
                    assert!(!overlaps(rect, layout.cells[other].rect));
                }
                let open = kind == Kind::Folder { open: true };
                assert_eq!(
                    open,
                    end as usize > index + 1,
                    "open means visible contents"
                );
                match kind {
                    Kind::File | Kind::Folder { .. } => {
                        assert_eq!(tree.parent(node), Some(owner));
                        assert_eq!(tree.is_dir(node), kind != Kind::File);
                        assert!(!tree.is_removed(node) && tree.size(node, options.metric) > 0);
                        assert_eq!(layout.cell_of(node), Some(index));
                        counted += 1;
                    }
                    Kind::Rest { count, bytes } => {
                        assert_eq!(node, owner);
                        assert!(count > 0 && bytes > 0);
                        rests += 1;
                        hidden = count;
                    }
                    Kind::Free { bytes } => {
                        assert_eq!((node, bytes, depth), (view, options.free, 0));
                    }
                    Kind::Unaccounted { bytes } => {
                        assert_eq!((node, bytes, depth), (view, options.unaccounted, 0));
                    }
                }
                if open {
                    assert!(rect.w >= options.header * 2.5 && rect.h >= options.header * 2.0);
                    pending.push(Some(index));
                }
            }
            assert!(rests <= 1);
            if rests == 1 {
                let live = tree
                    .children(owner)
                    .filter(|&child| tree.size(child, options.metric) > 0)
                    .count();
                assert_eq!(live, counted + hidden as usize);
            }
            check_proportions(tree, options, layout, &cells, tolerance);
        }
        assert_eq!(visited, layout.cells.len());
    }

    /// Slots, which include the gap, share one scale among siblings.
    fn check_proportions(
        tree: &Tree,
        options: &Options,
        layout: &Layout,
        cells: &[usize],
        tolerance: f32,
    ) {
        let samples: Vec<_> = cells
            .iter()
            .map(|&index| {
                let cell = layout.cells[index];
                let bytes = match cell.kind {
                    Kind::File | Kind::Folder { .. } => tree.size(cell.node, options.metric),
                    Kind::Rest { bytes, .. }
                    | Kind::Free { bytes }
                    | Kind::Unaccounted { bytes } => bytes,
                };
                let (w, h) = (cell.rect.w + options.gap, cell.rect.h + options.gap);
                let slack = 4.0 * tolerance * (w + h);
                (f64::from(w * h), bytes as f64, f64::from(slack))
            })
            .collect();
        let area: f64 = samples.iter().map(|sample| sample.0).sum();
        let bytes: f64 = samples.iter().map(|sample| sample.1).sum();
        for (actual, size, slack) in &samples {
            let expected = size / bytes * area;
            assert!(
                (actual - expected).abs() <= slack * samples.len() as f64 + expected * 1e-3,
                "{actual} is not {expected}"
            );
        }
    }

    #[test]
    fn random_layouts_hold_every_invariant() {
        let mut random = Random(7);
        let mut kinds = [0; 5];
        for round in 0..400 {
            let nodes = 1 + random.below(1500) as u32;
            let tree = random_tree(&mut random, nodes);
            let total = tree.size(NodeId::ROOT, SizeMetric::Allocated);
            let mut options = options(random.within(0.0, 2000.0), random.within(0.0, 1200.0));
            options.bounds.x = random.within(-500.0, 500.0);
            options.bounds.y = random.within(-500.0, 500.0);
            options.header = random.within(0.0, 30.0);
            options.padding = random.within(0.0, 6.0);
            options.gap = random.within(0.0, 4.0);
            options.min_side = random.within(0.0, 12.0);
            if round % 2 == 0 {
                options.metric = SizeMetric::Logical;
            }
            if round % 3 == 0 {
                options.free = random.below(total + 1);
                options.unaccounted = random.below(total / 4 + 1);
            }
            let view = match round % 5 {
                0 => NodeId(random.below(tree.len() as u64) as u32),
                _ => NodeId::ROOT,
            };
            let layout = Layout::compute(&tree, view, &options);
            check(&tree, view, &options, &layout);
            for cell in &layout.cells {
                kinds[match cell.kind {
                    Kind::File => 0,
                    Kind::Folder { .. } => 1,
                    Kind::Rest { .. } => 2,
                    Kind::Free { .. } => 3,
                    Kind::Unaccounted { .. } => 4,
                }] += 1;
            }
            check_queries(&tree, &layout, &options, &mut random);
        }
        assert!(kinds.into_iter().all(|count| count > 50), "{kinds:?}");
    }

    fn check_queries(tree: &Tree, layout: &Layout, options: &Options, random: &mut Random) {
        let bounds = options.bounds;
        for _ in 0..50 {
            let x = random.within(bounds.x - 5.0, bounds.right() + 5.0);
            let y = random.within(bounds.y - 5.0, bounds.bottom() + 5.0);
            // Pre-order makes the last match the innermost one.
            let expected = layout
                .cells
                .iter()
                .rposition(|cell| cell.rect.contains(x, y));
            assert_eq!(layout.hit_test(x, y), expected);

            let node = NodeId(random.below(tree.len() as u64) as u32);
            let expected = tree
                .ancestry(node)
                .into_iter()
                .rev()
                .find_map(|id| layout.cell_of(id));
            assert_eq!(layout.nearest_cell(tree, node), expected);
        }
    }

    #[test]
    fn proportional_without_gaps() {
        let tree = tree(
            "C:\\",
            [6, 6, 4, 3, 2, 2, 1]
                .map(|size| File("f", size * 1000))
                .into(),
        );
        let options = Options {
            gap: 0.0,
            ..options(600.0, 400.0)
        };
        let layout = Layout::compute(&tree, NodeId::ROOT, &options);
        assert_eq!(layout.cells.len(), 7);
        for cell in &layout.cells {
            let expected = tree.size(cell.node, SizeMetric::Allocated) as f32 * 10.0;
            assert!((cell.rect.w * cell.rect.h - expected).abs() < 1.0);
            // The example of Bruls et al. never gets worse than 25:9.
            let aspect = (cell.rect.w / cell.rect.h).max(cell.rect.h / cell.rect.w);
            assert!(aspect < 2.8, "{aspect}");
        }
    }

    #[test]
    fn folders_open_only_with_room_for_a_caption() {
        let tree = tree("C:\\", vec![Dir("a", vec![Dir("b", vec![File("c", 9)])])]);
        let compute = |w, h| Layout::compute(&tree, NodeId::ROOT, &options(w, h)).cells;
        let cells = compute(300.0, 200.0);
        assert_eq!(cells.len(), 3);
        assert_eq!(cells[0].rect, Rect::new(0.0, 0.0, 300.0, 200.0));
        assert_eq!(cells[1].rect, Rect::new(3.0, 20.0, 294.0, 177.0));
        assert_eq!(cells[2].rect, Rect::new(6.0, 40.0, 288.0, 154.0));
        assert_eq!(
            cells.iter().map(|cell| cell.end).collect::<Vec<_>>(),
            [3; 3]
        );
        for (w, h) in [(49.0, 200.0), (300.0, 39.0)] {
            let cells = compute(w, h);
            assert_eq!(cells.len(), 1);
            assert_eq!(cells[0].kind, Kind::Folder { open: false });
        }
    }

    #[test]
    fn tiny_files_share_one_cell() {
        let mut items = vec![File("big", 1_000_000)];
        items.extend((0..200_000).map(|_| File("t", 5)));
        items.push(File("empty", 0));
        let tree = tree("C:\\", items);
        let layout = Layout::compute(&tree, NodeId::ROOT, &options(800.0, 600.0));
        assert_eq!(layout.cells.len(), 2);
        assert!(layout.cells.iter().any(|cell| cell.kind
            == Kind::Rest {
                count: 200_000,
                bytes: 1_000_000
            }
            && cell.node == NodeId::ROOT));
    }

    #[test]
    fn free_space_fills_an_empty_drive() {
        let tree = tree("C:\\", vec![]);
        let mut options = options(300.0, 200.0);
        assert_eq!(
            Layout::compute(&tree, NodeId::ROOT, &options),
            Layout::default()
        );
        options.free = 100;
        let layout = Layout::compute(&tree, NodeId::ROOT, &options);
        assert_eq!(layout.cells.len(), 1);
        assert_eq!(layout.cells[0].rect, options.bounds);
        assert_eq!(layout.cells[0].kind, Kind::Free { bytes: 100 });
        assert_eq!(layout.cell_of(NodeId::ROOT), None);
        assert_eq!(layout.nearest_cell(&tree, NodeId::ROOT), None);
    }

    #[test]
    fn survives_degenerate_input() {
        let tree = tree(
            "C:\\",
            vec![
                File("a", u64::MAX - 1),
                Dir("b", vec![File("c", u64::MAX), File("d", u64::MAX)]),
                File("e", 1),
            ],
        );
        let values = [
            0.0,
            -5.0,
            1e-30,
            0.5,
            3.0,
            1e4,
            1e18,
            f32::MAX,
            f32::INFINITY,
            f32::NAN,
        ];
        for w in values {
            for h in values {
                for origin in [0.0, -1e9, 1e9, f32::MAX, f32::NAN] {
                    let mut options = options(w, h);
                    options.bounds.x = origin;
                    options.free = u64::MAX;
                    options.unaccounted = u64::MAX;
                    for length in values {
                        options.gap = length;
                        options.min_side = length;
                        options.header = length;
                        options.padding = length;
                        let layout = Layout::compute(&tree, NodeId::ROOT, &options);
                        for cell in &layout.cells {
                            let Rect { x, y, w, h } = cell.rect;
                            assert!([x, y].into_iter().all(f32::is_finite));
                            assert!([w, h].into_iter().all(|v| v.is_finite() && v > 0.0));
                            assert!(cell.rect.right() <= options.bounds.right());
                            assert!(cell.rect.bottom() <= options.bounds.bottom());
                        }
                        layout.hit_test(w, h);
                    }
                }
            }
        }
        let layout = Layout::compute(&tree, NodeId(u32::MAX), &options(100.0, 100.0));
        assert!(layout.cells.is_empty());
        assert_eq!(layout.nearest_cell(&tree, NodeId(u32::MAX)), None);
    }

    #[test]
    fn deep_nesting_uses_no_call_stack() {
        let count = 200_000;
        let batches = (0..count)
            .map(|parent| {
                let mut batch = Batch::new(parent);
                batch.first_id = parent + 1;
                let is_file = parent + 1 == count;
                batch.push(
                    "n",
                    if is_file { 0 } else { flags::DIR },
                    u64::from(is_file),
                    0,
                    0,
                );
                batch
            })
            .collect();
        let tree = Tree::from_batches("C:\\", flags::DIR, batches);
        let options = Options {
            header: 0.0,
            padding: 0.0,
            ..options(100.0, 100.0)
        };
        let layout = Layout::compute(&tree, NodeId::ROOT, &options);
        assert_eq!(layout.cells.len(), count as usize);
        assert_eq!(layout.cells[70_000].depth, u16::MAX);
        assert_eq!(layout.hit_test(50.0, 50.0), Some(count as usize - 1));
        assert_eq!(
            layout.nearest_cell(&tree, NodeId(count)),
            Some(count as usize - 1)
        );
    }

    #[test]
    fn hit_test_resolves_captions_and_gaps() {
        let tree = tree(
            "C:\\",
            vec![Dir("a", vec![File("b", 5), File("c", 5)]), File("d", 10)],
        );
        let options = Options {
            gap: 4.0,
            ..options(404.0, 200.0)
        };
        let layout = Layout::compute(&tree, NodeId::ROOT, &options);
        let index = |name: &str| {
            let node = tree.find(&format!("C:\\{name}")).unwrap();
            layout.cell_of(node).unwrap()
        };
        let folder = layout.cells[index("a")].rect;
        assert_eq!(
            layout.hit_test(folder.x + 50.0, folder.y + 5.0),
            Some(index("a"))
        );
        assert_eq!(
            layout.hit_test(folder.x + 1.0, folder.y + 90.0),
            Some(index("a"))
        );
        let (b, c) = (
            layout.cells[index("a\\b")].rect,
            layout.cells[index("a\\c")].rect,
        );
        assert_eq!(layout.hit_test(b.x + 1.0, b.y + 1.0), Some(index("a\\b")));
        assert!((c.x - b.right() - 4.0).abs() < 1e-3, "{b:?} {c:?}");
        assert_eq!(
            layout.hit_test(b.right() + 2.0, b.y + 9.0),
            Some(index("a"))
        );
        assert_eq!(layout.hit_test(folder.right() + 2.0, 50.0), None);
        assert_eq!(layout.hit_test(-1.0, 50.0), None);
        assert_eq!(layout.hit_test(f32::NAN, 50.0), None);
    }

    fn cell(x: f32, y: f32, w: f32, h: f32, end: u32) -> Cell {
        Cell {
            rect: Rect::new(x, y, w, h),
            node: NodeId(1),
            kind: Kind::File,
            depth: 0,
            end,
        }
    }

    #[test]
    fn neighbors_follow_the_arrows() {
        use Direction::*;
        // 0 holds 1 | 2 over 3; 4 is a wide sibling of 0 below, 5 sits right of everything.
        let layout = Layout {
            cells: vec![
                cell(0.0, 0.0, 100.0, 100.0, 4),
                cell(5.0, 20.0, 40.0, 75.0, 2),
                cell(46.0, 20.0, 49.0, 24.0, 3),
                cell(46.0, 45.0, 49.0, 50.0, 4),
                cell(0.0, 101.0, 100.0, 50.0, 5),
                cell(101.0, 0.0, 50.0, 30.0, 6),
            ],
        };
        assert_eq!(layout.neighbor(1, Right), Some(3));
        assert_eq!(layout.neighbor(2, Left), Some(1));
        assert_eq!(layout.neighbor(2, Down), Some(3));
        assert_eq!(layout.neighbor(3, Up), Some(2));
        assert_eq!(layout.neighbor(3, Down), Some(4), "leaves the folder");
        assert_eq!(
            layout.neighbor(3, Right),
            Some(5),
            "a neighbour of the folder"
        );
        assert_eq!(layout.neighbor(1, Left), None);
        assert_eq!(layout.neighbor(0, Down), Some(4));
        assert_eq!(layout.neighbor(0, Right), Some(5));
        assert_eq!(
            layout.neighbor(4, Right),
            Some(5),
            "falls back to a diagonal"
        );
        assert_eq!(layout.neighbor(5, Down), Some(4));
        assert_eq!(layout.neighbor(4, Up), Some(0));
        assert_eq!(layout.neighbor(9, Up), None);
    }

    #[test]
    fn every_cell_can_be_reached_with_arrows() {
        let mut random = Random(3);
        let items: Vec<Item<'_>> = (0..40)
            .map(|_| File("f", 100 + random.below(3000)))
            .collect();
        let tree = tree("C:\\", items);
        let layout = Layout::compute(&tree, NodeId::ROOT, &options(900.0, 600.0));
        let mut reached = vec![false; layout.cells.len()];
        let mut pending = vec![0];
        while let Some(index) = pending.pop() {
            if !std::mem::replace(&mut reached[index], true) {
                pending.extend(
                    [
                        Direction::Left,
                        Direction::Right,
                        Direction::Up,
                        Direction::Down,
                    ]
                    .into_iter()
                    .filter_map(|direction| layout.neighbor(index, direction)),
                );
            }
        }
        assert!(reached.into_iter().all(|reached| reached));
    }

    #[test]
    fn large_trees_lay_out_quickly() {
        let mut random = Random(11);
        let nodes = if cfg!(debug_assertions) {
            200_000
        } else {
            2_000_000
        };
        let tree = random_tree(&mut random, nodes);
        let options = options(2560.0, 1440.0);
        let mut best = std::time::Duration::MAX;
        let mut cells = 0;
        for _ in 0..5 {
            let start = std::time::Instant::now();
            cells = Layout::compute(&tree, NodeId::ROOT, &options).cells.len();
            best = best.min(start.elapsed());
        }
        println!("{} nodes, {cells} cells, {best:?}", tree.len());
        assert!(cells > 1000);
        // Generous, as shared machines stall; walking the whole tree per cell would still fail.
        assert!(best.as_millis() < 250, "{best:?}");
    }
}

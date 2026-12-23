//! The treemap surface: drawing, hit testing, keyboard and pointer input, and zoom transitions.
//!
//! Pointer handling runs synchronously against the geometry of the last submitted frame and only
//! talks to the rest of the app through [`MapEvent`]s, so hovering never re-renders the XAML tree.

use crate::model::{SharedTree, describe_kind, read};
use spaceviewer_core::category::{self, Category, Rgb};
use spaceviewer_core::gist::Gist;
use spaceviewer_core::layout::{Cell, Direction, Kind, Layout, Options, Rect as Area};
use spaceviewer_core::search::Matches;
use spaceviewer_core::settings::{ColorMode, Density};
use spaceviewer_core::tree::flags;
use spaceviewer_core::{NodeId, SizeMetric, Tree, format};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows_canvas::{
    Brush, Canvas, ColorF, DrawContext, DrawingSession, Invalidator, Rect, RenderTarget, Result,
    RoundedRect, Vector2,
};
use windows_reactor::{
    Border, Callback, ElementRef, InputModifiers, KeyEventInfo, PointerEventInfo, RoutedCallback,
    View, VirtualKey,
};
use windows_text::{
    FontWeight, ParagraphAlignment, TextAlignment, TextFormat, TextLayout, Trimming, WordWrapping,
};

/// How far the tile of a folder is from the colour of a file.
const FOLDER_GREY: f32 = 0.35;
const ZOOM_TIME: Duration = Duration::from_millis(260);
/// Pause between wheel zooms so one flick does not fall through several levels.
const WHEEL_REST: Duration = Duration::from_millis(280);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapEvent {
    Select(Option<NodeId>),
    /// Selected with the keyboard.
    Step(NodeId),
    Hover(Option<NodeId>),
    Zoom(NodeId),
    Open(NodeId),
    Delete {
        node: NodeId,
        permanent: bool,
    },
    CopyPath(NodeId),
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub dark: bool,
    pub color_mode: ColorMode,
    pub density: Density,
    pub metric: SizeMetric,
    pub animate: bool,
}

/// Space on the drive that no scanned file accounts for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Extra {
    pub free: u64,
    pub unaccounted: u64,
}

#[derive(Clone)]
pub struct Map {
    state: Rc<RefCell<State>>,
    invalidator: Invalidator,
    surface: View,
    focus: ElementRef<Border>,
}

struct State {
    tree: Option<SharedTree>,
    view: NodeId,
    extra: Extra,
    style: Style,
    matches: Option<Rc<Matches>>,
    gist: Option<Gist>,
    selected: Option<NodeId>,
    now: i64,

    layout: Layout,
    size: (f32, f32),
    layout_stale: bool,
    base: Option<RenderTarget>,
    base_stale: bool,
    /// The view being left, until the next frame has laid out the new one.
    departure: Option<NodeId>,
    zoom: Option<Zoom>,

    hover: Option<usize>,
    /// What the last [`MapEvent::Hover`] said.
    reported: Option<NodeId>,
    pointer: Option<(f32, f32)>,
    wheel: i32,
    wheel_at: Option<Instant>,
}

/// A running transition between two views.
struct Zoom {
    from: RenderTarget,
    /// Where the nested view sits inside the enclosing one.
    window: Area,
    inward: bool,
    /// Set when the first frame is drawn, so layout time does not eat into the animation.
    started: Option<Instant>,
}

impl Map {
    pub fn new(style: Style) -> Self {
        let invalidator = Invalidator::new();
        let state = Rc::new(RefCell::new(State::new(style)));
        let surface = Canvas::invalidated(&invalidator, {
            let state = Rc::clone(&state);
            move |ctx| state.borrow_mut().draw(ctx)
        })
        .on_submitted({
            let state = Rc::clone(&state);
            let invalidator = invalidator.clone();
            move || {
                if state.borrow().zoom.is_some() {
                    invalidator.invalidate();
                }
            }
        })
        .on_error(|error| eprintln!("treemap drawing failed: {error:?}"))
        .into();
        Self {
            state,
            invalidator,
            surface,
            focus: ElementRef::new(),
        }
    }

    /// Shows another tree, or nothing, from its root without a transition.
    pub fn set_tree(&self, tree: Option<SharedTree>) {
        let mut state = self.state.borrow_mut();
        let style = state.style;
        let size = state.size;
        *state = State::new(style);
        state.size = size;
        state.tree = tree;
        drop(state);
        self.invalidator.invalidate();
    }

    pub fn set_view(&self, view: NodeId, extra: Extra, matches: Option<Rc<Matches>>) {
        let mut state = self.state.borrow_mut();
        state.extra = extra;
        state.matches = matches;
        if state.view != view {
            if state.style.animate && state.base.is_some() {
                state.departure = Some(state.view);
            }
            state.view = view;
            state.hover = None;
        }
        state.reported = None;
        state.layout_stale = true;
        drop(state);
        self.invalidator.invalidate();
    }

    /// Follows the tree after it has renumbered its nodes; `view` is still the same folder.
    pub fn renumbered(&self, view: NodeId) {
        let mut state = self.state.borrow_mut();
        state.view = view;
        state.layout = Layout::default();
        state.layout_stale = true;
        state.matches = None;
        state.gist = None;
        state.selected = None;
        state.hover = None;
        state.departure = None;
        state.zoom = None;
    }

    /// Changes the highlighted items without laying out again.
    pub fn set_matches(&self, matches: Option<Rc<Matches>>) {
        let mut state = self.state.borrow_mut();
        if state.matches.is_none() && matches.is_none() {
            return;
        }
        state.matches = matches;
        state.base_stale = true;
        drop(state);
        self.invalidator.invalidate();
    }

    /// Provides the colours of folders that are drawn as a single tile.
    pub fn set_gist(&self, gist: Gist) {
        let mut state = self.state.borrow_mut();
        state.gist = Some(gist);
        state.base_stale = true;
        drop(state);
        self.invalidator.invalidate();
    }

    pub fn set_style(&self, style: Style) {
        let mut state = self.state.borrow_mut();
        if state.style == style {
            return;
        }
        state.style = style;
        state.layout_stale = true;
        state.zoom = None;
        drop(state);
        self.invalidator.invalidate();
    }

    pub fn set_selected(&self, selected: Option<NodeId>) {
        self.state.borrow_mut().selected = selected;
        self.invalidator.invalidate();
    }

    pub fn focus(&self) {
        _ = self.focus.request_focus();
    }

    /// The interactive surface. `emit` receives every user action.
    pub fn view(&self, emit: Callback<MapEvent>, name: &str) -> Border {
        let routed = |handler: fn(&mut State, PointerEventInfo) -> (bool, Option<MapEvent>)| {
            let state = Rc::clone(&self.state);
            let invalidator = self.invalidator.clone();
            let emit = emit.clone();
            RoutedCallback::new(move |info: PointerEventInfo| {
                let (redraw, event) = handler(&mut state.borrow_mut(), info);
                if redraw {
                    invalidator.invalidate();
                }
                if let Some(event) = event {
                    emit.call(event);
                }
                event.is_some()
            })
        };
        let leave = {
            let state = Rc::clone(&self.state);
            let invalidator = self.invalidator.clone();
            let emit = emit.clone();
            RoutedCallback::new(move |_: PointerEventInfo| {
                let mut state = state.borrow_mut();
                state.pointer = None;
                state.hover = None;
                state.reported = None;
                drop(state);
                invalidator.invalidate();
                emit.call(MapEvent::Hover(None));
                false
            })
        };
        let double = {
            let state = Rc::clone(&self.state);
            let emit = emit.clone();
            move || {
                if let Some(target) = state.borrow().zoom_target() {
                    emit.call(MapEvent::Zoom(target));
                }
            }
        };
        let keys = {
            let state = Rc::clone(&self.state);
            let emit = emit.clone();
            RoutedCallback::new(move |info: KeyEventInfo| {
                let event = state.borrow().key(info);
                if let Some(event) = event {
                    emit.call(event);
                }
                event.is_some()
            })
        };
        Border::new()
            .element_ref(&self.focus)
            .automation_id("treemap")
            .automation_name(name)
            .automation_help_text(
                "Arrow keys move between neighbouring items, Enter opens, Backspace goes up. \
                 The Contents list shows the same items as text.",
            )
            .is_tab_stop(true)
            .focus_on_pointer_release(true)
            .on_pointer_moved(routed(State::pointer_moved))
            .on_pointer_pressed(routed(State::pointer_pressed))
            .on_pointer_wheel_changed(routed(State::wheel))
            .on_pointer_exited(leave)
            .on_double_tapped(double)
            .on_preview_key_down(keys)
            .content(self.surface.clone())
    }
}

impl State {
    fn new(style: Style) -> Self {
        Self {
            tree: None,
            view: NodeId::ROOT,
            extra: Extra::default(),
            style,
            matches: None,
            gist: None,
            selected: None,
            now: crate::platform::process::now(),
            layout: Layout::default(),
            size: (0.0, 0.0),
            layout_stale: true,
            base: None,
            base_stale: true,
            departure: None,
            zoom: None,
            hover: None,
            reported: None,
            pointer: None,
            wheel: 0,
            wheel_at: None,
        }
    }

    // ---- input -------------------------------------------------------------------------------

    fn cell_node(&self, index: usize) -> Option<NodeId> {
        let cell = self.layout.cells.get(index)?;
        match cell.kind {
            Kind::Folder { .. } | Kind::File => Some(cell.node),
            Kind::Rest { .. } => (cell.node != self.view).then_some(cell.node),
            Kind::Free { .. } | Kind::Unaccounted { .. } => None,
        }
    }

    fn pointer_moved(&mut self, info: PointerEventInfo) -> (bool, Option<MapEvent>) {
        self.point_at(&info);
        let node = self.hover.and_then(|index| self.cell_node(index));
        let changed = node != self.reported;
        self.reported = node;
        (true, changed.then_some(MapEvent::Hover(node)))
    }

    fn point_at(&mut self, info: &PointerEventInfo) {
        let (x, y) = (info.x as f32, info.y as f32);
        self.pointer = Some((x, y));
        self.hover = self.layout.hit_test(x, y);
    }

    fn pointer_pressed(&mut self, info: PointerEventInfo) -> (bool, Option<MapEvent>) {
        self.point_at(&info);
        let node = self.hover.and_then(|index| self.cell_node(index));
        self.selected = node;
        (true, Some(MapEvent::Select(node)))
    }

    fn wheel(&mut self, info: PointerEventInfo) -> (bool, Option<MapEvent>) {
        if info.is_horizontal_mouse_wheel {
            return (false, None);
        }
        let now = Instant::now();
        if self
            .wheel_at
            .is_some_and(|at| now.duration_since(at) < WHEEL_REST)
        {
            return (false, None);
        }
        if self.wheel.signum() != info.wheel_delta.signum() {
            self.wheel = 0;
        }
        self.wheel += info.wheel_delta;
        if self.wheel.abs() < 120 {
            return (false, None);
        }
        let inward = self.wheel > 0;
        self.wheel = 0;
        self.wheel_at = Some(now);
        self.point_at(&info);
        let event = if inward {
            self.hover.and_then(|index| self.top_level_folder(index))
        } else {
            (self.view != NodeId::ROOT).then_some(MapEvent::Up)
        };
        (true, event)
    }

    /// One wheel step enters only the outermost folder under the pointer.
    fn top_level_folder(&self, index: usize) -> Option<MapEvent> {
        let tree = read(self.tree.as_ref()?);
        let mut node = self.cell_node(index)?;
        while tree.parent(node)? != self.view {
            node = tree.parent(node)?;
        }
        tree.is_dir(node).then_some(MapEvent::Zoom(node))
    }

    /// Folders zoom to themselves, files to the folder that holds them.
    fn zoom_target(&self) -> Option<NodeId> {
        let node = self.selected?;
        let tree = read(self.tree.as_ref()?);
        let folder = if tree.is_dir(node) {
            node
        } else {
            tree.parent(node)?
        };
        (folder != self.view).then_some(folder)
    }

    fn key(&self, info: KeyEventInfo) -> Option<MapEvent> {
        if info.modifiers.contains(InputModifiers::ALT) {
            return None;
        }
        let control = info.modifiers.contains(InputModifiers::CONTROL);
        if control {
            return (info.key == VirtualKey::C)
                .then(|| self.selected.map(MapEvent::CopyPath))
                .flatten();
        }
        let step = |direction| {
            let tree = read(self.tree.as_ref()?);
            let current = self
                .selected
                .and_then(|node| self.layout.nearest_cell(&tree, node));
            // Free space and collapsed items cannot be selected, only passed over.
            let selectable = |index: usize| {
                let kind = self.layout.cells.get(index).map(|cell| cell.kind);
                matches!(kind, Some(Kind::Folder { .. } | Kind::File))
            };
            let next = match current {
                Some(index) => {
                    let mut next = self.layout.neighbor(index, direction)?;
                    while !selectable(next) {
                        next = self.layout.neighbor(next, direction)?;
                    }
                    next
                }
                None => (0..self.layout.cells.len()).find(|&index| selectable(index))?,
            };
            self.cell_node(next).map(MapEvent::Step)
        };
        match info.key {
            VirtualKey::LEFT => step(Direction::Left),
            VirtualKey::RIGHT => step(Direction::Right),
            VirtualKey::UP => step(Direction::Up),
            VirtualKey::DOWN => step(Direction::Down),
            VirtualKey::BACK => (self.view != NodeId::ROOT).then_some(MapEvent::Up),
            VirtualKey::HOME => (self.view != NodeId::ROOT).then_some(MapEvent::Zoom(NodeId::ROOT)),
            VirtualKey::ENTER => {
                let node = self.selected?;
                let is_dir = read(self.tree.as_ref()?).is_dir(node);
                Some(if is_dir {
                    MapEvent::Zoom(node)
                } else {
                    MapEvent::Open(node)
                })
            }
            VirtualKey::DELETE => Some(MapEvent::Delete {
                node: self.selected?,
                permanent: info.modifiers.contains(InputModifiers::SHIFT),
            }),
            _ => None,
        }
    }

    // ---- drawing -----------------------------------------------------------------------------

    fn draw(&mut self, ctx: &DrawContext<'_>) -> Result<()> {
        let palette = Palette::new(self.style.dark);
        ctx.clear(color(palette.background));
        let size = (ctx.width, ctx.height);
        if ctx.device_changed() {
            self.base = None;
            self.zoom = None;
            self.base_stale = true;
        }
        if self.size != size {
            self.size = size;
            self.layout_stale = true;
            self.zoom = None;
            self.departure = None;
        }
        let Some(tree) = self.tree.clone() else {
            return Ok(());
        };
        let tree = read(&tree);
        if size.0 < 8.0 || size.1 < 8.0 {
            return Ok(());
        }

        if self.layout_stale {
            let departure = self.departure.take();
            let nested_before = departure
                .and_then(|_| self.layout.nearest_cell(&tree, self.view))
                .map(|index| self.layout.cells[index].rect);
            self.layout = Layout::compute(&tree, self.view, &self.options());
            self.layout_stale = false;
            self.base_stale = true;
            self.hover = self.pointer.and_then(|(x, y)| self.layout.hit_test(x, y));
            self.zoom = departure.and_then(|departure| {
                let from = self.base.take()?;
                let inward = tree.is_within(self.view, departure);
                let window = if inward {
                    nested_before?
                } else {
                    let index = self.layout.nearest_cell(&tree, departure)?;
                    self.layout.cells[index].rect
                };
                (window.w >= 2.0 && window.h >= 2.0).then_some(Zoom {
                    from,
                    window,
                    inward,
                    started: None,
                })
            });
        }
        if self.base_stale || self.base.is_none() {
            let scale = ctx.scale();
            let pixels = |length: f32| ((length * scale).round() as u32).max(1);
            let base = ctx.device().create_render_target_with_dpi(
                pixels(size.0),
                pixels(size.1),
                96.0 * scale,
                96.0 * scale,
            )?;
            base.draw(|session| {
                session.clear(color(palette.background));
                self.draw_cells(session, &tree, &palette)
            })?;
            self.base = Some(base);
            self.base_stale = false;
        }

        if self.draw_zoom(ctx) {
            return Ok(());
        }
        if let Some(base) = &self.base {
            ctx.draw_bitmap(
                &base.bitmap(),
                &Rect::from_xywh(0.0, 0.0, size.0, size.1),
                1.0,
            );
        }
        self.draw_overlay(ctx, &tree, &palette)
    }

    fn options(&self) -> Options {
        let (header, padding, min_side) = match self.style.density {
            Density::Low => (22.0, 4.0, 14.0),
            Density::Medium => (20.0, 3.0, 7.0),
            Density::High => (18.0, 2.0, 3.0),
        };
        Options {
            bounds: Area::new(0.0, 0.0, self.size.0, self.size.1),
            metric: self.style.metric,
            header,
            padding,
            gap: 1.0,
            min_side,
            free: self.extra.free,
            unaccounted: self.extra.unaccounted,
        }
    }

    /// Draws a transition frame; returns `false` once the resting view should be shown.
    fn draw_zoom(&mut self, ctx: &DrawContext<'_>) -> bool {
        let Some(zoom) = &mut self.zoom else {
            return false;
        };
        let started = *zoom.started.get_or_insert_with(Instant::now);
        let progress = started.elapsed().as_secs_f32() / ZOOM_TIME.as_secs_f32();
        let Some(base) = self.base.as_ref().filter(|_| progress < 1.0) else {
            self.zoom = None;
            return false;
        };
        let eased = 1.0 - (1.0 - progress).powi(3);
        let depth = if zoom.inward { eased } else { 1.0 - eased };
        let full = Area::new(0.0, 0.0, self.size.0, self.size.1);
        let camera = lerp(full, zoom.window, depth);
        let project = |area: Area| {
            let (sx, sy) = (full.w / camera.w, full.h / camera.h);
            Rect::from_xywh(
                (area.x - camera.x) * sx,
                (area.y - camera.y) * sy,
                area.w * sx,
                area.h * sy,
            )
        };
        let (outer, inner) = if zoom.inward {
            (&zoom.from, base)
        } else {
            (base, &zoom.from)
        };
        ctx.draw_bitmap(&outer.bitmap(), &project(full), 1.0);
        ctx.draw_bitmap(&inner.bitmap(), &project(zoom.window), depth);
        true
    }

    fn fill(&self, tree: &Tree, cell: &Cell, palette: &Palette) -> Rgb {
        let dark = self.style.dark;
        let folder = matches!(cell.kind, Kind::Folder { .. });
        let gist = self.gist.as_ref().filter(|_| folder);
        // A muted version of what the folder mostly contains.
        let muted = |tint: Option<Rgb>| {
            tint.map_or(palette.folder, |tint| tint.mix(palette.folder, FOLDER_GREY))
        };
        let own = match self.style.color_mode {
            ColorMode::Depth => category::depth_color(usize::from(cell.depth), dark),
            ColorMode::Kind if folder => muted(
                gist.and_then(|gist| gist.category(cell.node))
                    .map(|kind| category::category_color(kind, dark)),
            ),
            ColorMode::Kind => {
                category::category_color(Category::of_extension(tree.extension(cell.node)), dark)
            }
            ColorMode::Age if folder => muted(
                gist.and_then(|gist| gist.newest(cell.node))
                    .map(|newest| category::age_color(Some(newest), self.now, dark)),
            ),
            ColorMode::Age => category::age_color(tree.modified(cell.node), self.now, dark),
        };
        match cell.kind {
            Kind::Free { .. } => palette.free,
            Kind::Unaccounted { .. } => palette.unaccounted,
            Kind::Rest { .. } => palette.surface(cell.depth).mix(palette.folder, 0.45),
            Kind::Folder { open: true } if self.style.color_mode != ColorMode::Depth => {
                palette.surface(cell.depth)
            }
            _ => own,
        }
    }

    fn draw_cells(
        &self,
        session: &DrawingSession<'_>,
        tree: &Tree,
        palette: &Palette,
    ) -> Result<()> {
        let mut brushes = Brushes::new(session);
        let caption = text_format(12.0, FontWeight::SEMI_BOLD)
            .with_paragraph_alignment(ParagraphAlignment::Center);
        let name = text_format(12.0, FontWeight::NORMAL)
            .with_alignment(TextAlignment::Center)
            .with_paragraph_alignment(ParagraphAlignment::Trailing);
        let single = name
            .clone()
            .with_paragraph_alignment(ParagraphAlignment::Center);
        let detail = text_format(11.0, FontWeight::NORMAL).with_alignment(TextAlignment::Center);
        let header = self.options().header;

        for cell in &self.layout.cells {
            let area = cell.rect;
            let dimmed = self
                .matches
                .as_ref()
                .is_some_and(|matches| match cell.kind {
                    Kind::File | Kind::Folder { .. } => !matches.is_lit(cell.node),
                    _ => true,
                });
            let mut fill = self.fill(tree, cell, palette);
            let text = if dimmed {
                fill = fill.mix(palette.background, 0.82);
                fill.mix(fill.text_color(), 0.35)
            } else {
                fill.text_color()
            };
            fill_area(session, area, radius(area), &*brushes.get(fill)?);

            if let Kind::Folder { open: true } = cell.kind {
                let bytes = format::bytes(tree.size(cell.node, self.style.metric));
                let line = Area::new(area.x + 6.0, area.y, area.w - 12.0, header);
                let brush = brushes.get(text)?;
                let size_width = bytes.len() as f32 * 6.4 + 8.0;
                let named = if line.w > size_width + 72.0 {
                    let right = Area::new(line.right() - size_width, line.y, size_width, line.h);
                    let faint = brushes.get(fill.mix(text, 0.72))?;
                    session.draw_text(
                        &bytes,
                        &caption
                            .clone()
                            .with_weight(FontWeight::NORMAL)
                            .with_alignment(TextAlignment::Trailing),
                        &rect(right),
                        &*faint,
                    );
                    Area::new(line.x, line.y, line.w - size_width - 6.0, line.h)
                } else {
                    line
                };
                session.draw_text(tree.name(cell.node), &caption, &rect(named), &*brush);
                continue;
            }

            if area.w < 34.0 || area.h < 16.0 {
                continue;
            }
            let (title, bytes) = self.label(tree, cell);
            let inner = Area::new(area.x + 4.0, area.y, area.w - 8.0, area.h);
            let brush = brushes.get(text)?;
            if area.h >= 36.0 && area.w >= 48.0 {
                let middle = inner.y + inner.h / 2.0;
                let top = Area::new(inner.x, inner.y, inner.w, inner.h / 2.0 + 1.0);
                let bottom = Area::new(inner.x, middle + 1.0, inner.w, inner.h / 2.0 - 1.0);
                session.draw_text(&title, &name, &rect(top), &*brush);
                let faint = brushes.get(fill.mix(text, 0.8))?;
                session.draw_text(&format::bytes(bytes), &detail, &rect(bottom), &*faint);
            } else {
                session.draw_text(&title, &single, &rect(inner), &*brush);
            }
        }
        Ok(())
    }

    fn label(&self, tree: &Tree, cell: &Cell) -> (String, u64) {
        match cell.kind {
            Kind::Free { bytes } => ("Free space".into(), bytes),
            Kind::Unaccounted { bytes } => ("System and unreadable".into(), bytes),
            Kind::Rest { count, bytes } => {
                (format!("{} smaller", format::count(count.into())), bytes)
            }
            Kind::File | Kind::Folder { .. } => (
                tree.name(cell.node).to_owned(),
                tree.size(cell.node, self.style.metric),
            ),
        }
    }

    fn draw_overlay(&self, ctx: &DrawContext<'_>, tree: &Tree, palette: &Palette) -> Result<()> {
        let outline = |area: Area, tint: Rgb, width: f32| -> Result<()> {
            let brush = ctx.create_solid_brush(color(tint))?;
            let inset = width / 2.0;
            let area = Area::new(
                area.x + inset,
                area.y + inset,
                (area.w - width).max(1.0),
                (area.h - width).max(1.0),
            );
            ctx.draw_rounded_rect(
                &RoundedRect::uniform(rect(area), radius(area)),
                &brush,
                width,
            );
            Ok(())
        };
        let selected = self.selected.and_then(|node| self.layout.cell_of(node));
        if let Some(cell) = self.hover.and_then(|index| self.layout.cells.get(index)) {
            let mut veil = color(palette.outline);
            veil.a = 0.10;
            fill_area(
                ctx,
                cell.rect,
                radius(cell.rect),
                &ctx.create_solid_brush(veil)?,
            );
            if selected != self.hover {
                outline(cell.rect, palette.outline, 1.5)?;
            }
        }
        if let Some(index) = selected {
            let area = self.layout.cells[index].rect;
            outline(area, palette.accent, 3.0)?;
            if area.w > 12.0 && area.h > 12.0 {
                let inner = Area::new(area.x + 3.0, area.y + 3.0, area.w - 6.0, area.h - 6.0);
                outline(inner, palette.background, 1.0)?;
            }
        }
        self.draw_tooltip(ctx, tree, palette)
    }

    fn draw_tooltip(&self, ctx: &DrawContext<'_>, tree: &Tree, palette: &Palette) -> Result<()> {
        let (Some((x, y)), Some(cell)) = (
            self.pointer,
            self.hover.and_then(|index| self.layout.cells.get(index)),
        ) else {
            return Ok(());
        };
        let (title, bytes) = self.label(tree, cell);
        let total = tree
            .size(self.view, self.style.metric)
            .saturating_add(self.extra.free)
            .saturating_add(self.extra.unaccounted);
        let mut lines = vec![format!(
            "{}  ·  {}",
            format::bytes(bytes),
            format::percent(bytes, total)
        )];
        match cell.kind {
            Kind::File | Kind::Folder { .. } => {
                lines.push(describe_kind(tree, cell.node));
                if tree.is_dir(cell.node)
                    && let Some(gist) = &self.gist
                    && let Some(kind) = gist.category(cell.node)
                    && kind != Category::Other
                {
                    lines.push(format!("Mostly {}", kind.label().to_lowercase()));
                }
                if let Some(modified) = tree.modified(cell.node) {
                    lines.push(format!(
                        "Changed {} ({})",
                        format::age(modified.into(), self.now),
                        format::date(modified.into())
                    ));
                }
                if tree.has_flag(cell.node, flags::DENIED) {
                    lines.push("Some contents could not be read".into());
                }
            }
            Kind::Rest { .. } => lines.push(format!(
                "Items in {} too small to draw",
                tree.name(cell.node)
            )),
            Kind::Free { .. } => {}
            Kind::Unaccounted { .. } => {
                lines.push("Used space that the scan could not attribute to a file".into());
            }
        }

        let limit = (self.size.0 - 32.0).clamp(80.0, 340.0);
        let head = TextLayout::new(
            &title,
            &text_format(13.0, FontWeight::SEMI_BOLD).with_word_wrapping(WordWrapping::NoWrap),
            limit,
            24.0,
        );
        let body = TextLayout::new(
            &lines.join("\n"),
            &text_format(12.0, FontWeight::NORMAL),
            limit,
            200.0,
        );
        let (head_size, body_size) = (head.metrics(), body.metrics());
        let width = head_size.width.max(body_size.width).min(limit) + 24.0;
        let height = head_size.height + body_size.height + 24.0;
        let left = if x + 18.0 + width > self.size.0 {
            (x - 12.0 - width).max(4.0)
        } else {
            x + 18.0
        };
        let top = if y + 20.0 + height > self.size.1 {
            (y - 12.0 - height).max(4.0)
        } else {
            y + 20.0
        };
        for step in 1..=5 {
            let spread = step as f32 * 1.6;
            let shadow = Area::new(
                left - spread,
                top - spread + 3.0,
                width + spread * 2.0,
                height + spread * 2.0,
            );
            let brush = ctx.create_solid_brush(ColorF::new(0.0, 0.0, 0.0, 0.05))?;
            fill_area(ctx, shadow, 8.0 + spread, &brush);
        }
        let card = Area::new(left, top, width, height);
        fill_area(
            ctx,
            card,
            8.0,
            &ctx.create_solid_brush(color(palette.card))?,
        );
        ctx.draw_rounded_rect(
            &RoundedRect::uniform(rect(card), 8.0),
            &ctx.create_solid_brush(color(palette.stroke))?,
            1.0,
        );
        let text = palette.card.text_color();
        ctx.draw_text_layout(
            Vector2::new(left + 12.0, top + 10.0),
            &head,
            &ctx.create_solid_brush(color(text))?,
        );
        ctx.draw_text_layout(
            Vector2::new(left + 12.0, top + 14.0 + head_size.height),
            &body,
            &ctx.create_solid_brush(color(palette.card.mix(text, 0.78)))?,
        );
        Ok(())
    }
}

struct Palette {
    background: Rgb,
    folder: Rgb,
    free: Rgb,
    unaccounted: Rgb,
    outline: Rgb,
    accent: Rgb,
    card: Rgb,
    stroke: Rgb,
    dark: bool,
}

impl Palette {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                background: Rgb(32, 32, 32),
                folder: Rgb(84, 90, 102),
                free: Rgb(40, 42, 45),
                unaccounted: Rgb(58, 54, 62),
                outline: Rgb(255, 255, 255),
                accent: Rgb(96, 205, 255),
                card: Rgb(44, 44, 44),
                stroke: Rgb(72, 72, 72),
                dark,
            }
        } else {
            Self {
                background: Rgb(243, 243, 243),
                folder: Rgb(188, 196, 210),
                free: Rgb(252, 252, 252),
                unaccounted: Rgb(224, 219, 230),
                outline: Rgb(20, 20, 20),
                accent: Rgb(0, 95, 184),
                card: Rgb(253, 253, 253),
                stroke: Rgb(214, 214, 214),
                dark,
            }
        }
    }

    /// Open folders alternate between two quiet surfaces that step away from the background.
    fn surface(&self, depth: u16) -> Rgb {
        let step = 0.10 + 0.07 * f32::from(depth.min(6));
        let toward = if self.dark {
            Rgb(150, 160, 180)
        } else {
            Rgb(110, 122, 145)
        };
        self.background.mix(toward, step)
    }
}

struct Brushes<'a> {
    session: &'a DrawingSession<'a>,
    cache: HashMap<(u8, u8, u8), Rc<Brush>>,
}

impl<'a> Brushes<'a> {
    fn new(session: &'a DrawingSession<'a>) -> Self {
        Self {
            session,
            cache: HashMap::new(),
        }
    }

    fn get(&mut self, tint: Rgb) -> Result<Rc<Brush>> {
        let key = (tint.0, tint.1, tint.2);
        if let Some(brush) = self.cache.get(&key) {
            return Ok(Rc::clone(brush));
        }
        let brush = Rc::new(self.session.create_solid_brush(color(tint))?);
        self.cache.insert(key, Rc::clone(&brush));
        Ok(brush)
    }
}

fn fill_area(session: &DrawingSession<'_>, area: Area, radius: f32, brush: &Brush) {
    if radius < 1.0 {
        session.fill_rect(&rect(area), brush);
    } else {
        session.fill_rounded_rect(&RoundedRect::uniform(rect(area), radius), brush);
    }
}

fn radius(area: Area) -> f32 {
    (area.w.min(area.h) / 8.0).min(4.0)
}

fn text_format(size: f32, weight: FontWeight) -> TextFormat {
    TextFormat::new("Segoe UI Variable Text", size)
        .with_weight(weight)
        .with_word_wrapping(WordWrapping::NoWrap)
        .with_trimming(Trimming::Character)
}

fn color(tint: Rgb) -> ColorF {
    let channel = |value: u8| f32::from(value) / 255.0;
    ColorF::new(channel(tint.0), channel(tint.1), channel(tint.2), 1.0)
}

fn rect(area: Area) -> Rect {
    Rect::from_xywh(area.x, area.y, area.w, area.h)
}

fn lerp(from: Area, to: Area, t: f32) -> Area {
    let mix = |a: f32, b: f32| a + (b - a) * t;
    Area::new(
        mix(from.x, to.x),
        mix(from.y, to.y),
        mix(from.w, to.w),
        mix(from.h, to.h),
    )
}

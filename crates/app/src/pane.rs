//! The side pane: contents, largest files, file types, and details of the selection.

use crate::model::*;
use crate::view::{faint, node_menu, swatch};
use spaceviewer_core::category::{self, Category, Rgb};
use spaceviewer_core::settings::ColorMode;
use spaceviewer_core::stats::ExtensionTotal;
use spaceviewer_core::{NodeId, SizeMetric, Tree, format};
use std::rc::Rc;
use std::sync::Arc;
use windows_reactor::*;

#[derive(Clone, Debug)]
pub enum PaneEvent {
    Tab(Tab),
    Row(NodeId),
    PickType(String),
    Act(Action, NodeId),
}

#[derive(Clone)]
pub struct PaneInput {
    pub tree: SharedTree,
    /// Changes whenever any list or the tree itself does.
    pub revision: u64,
    pub view: NodeId,
    /// Which filter `largest` belongs to; a new one starts at the top of the list.
    pub filter_run: u64,
    /// Rows are known by their node ids, so none may outlive those.
    pub numbering: u64,
    pub metric: SizeMetric,
    pub color_mode: ColorMode,
    pub dark: bool,
    pub tab: Tab,
    pub filtered: bool,
    pub analyzing: bool,
    pub selected: Option<NodeId>,
    pub contents: Rc<Vec<NodeId>>,
    pub largest: Rc<Vec<NodeId>>,
    pub types: Rc<Vec<ExtensionTotal>>,
    pub on_event: Callback<PaneEvent>,
}

impl PartialEq for PaneInput {
    /// Leaves out `on_event`, which is always new but only depends on `numbering`.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.tree, &other.tree)
            && self.revision == other.revision
            && self.view == other.view
            && self.filter_run == other.filter_run
            && self.numbering == other.numbering
            && self.metric == other.metric
            && self.color_mode == other.color_mode
            && self.dark == other.dark
            && self.tab == other.tab
            && self.filtered == other.filtered
            && self.analyzing == other.analyzing
            && self.selected == other.selected
    }
}

pub struct Pane;

impl Component for Pane {
    type Input = PaneInput;
    type Message = ();

    fn create(_: &PaneInput, _: &ComponentContext<Self>) -> Self {
        Self
    }

    fn view(&self, input: &PaneInput, _: &mut ViewContext<Self>) -> View {
        let filtered = input.filtered;
        let tab = |tab: Tab| {
            keyed(
                tab.key(),
                SelectorBarItem::new()
                    .automation_id(format!("tab-{}", tab.key()))
                    .text(tab.label(filtered))
                    .is_selected(input.tab == tab),
            )
        };
        let on_event = input.on_event.clone();
        let tabs = SelectorBar::new()
            .keyed_items(Tab::ALL.map(tab))
            // The payload is the text of the item, not its key.
            .on_selection_changed(move |label: Option<Rc<str>>| {
                let picked = Tab::ALL
                    .into_iter()
                    .find(|tab| Some(tab.label(filtered)) == label.as_deref());
                if let Some(tab) = picked {
                    on_event.call(PaneEvent::Tab(tab));
                }
            });

        let (empty, list) = match input.tab {
            Tab::Contents => (
                input.contents.is_empty().then_some("This folder is empty"),
                node_list(input, &input.contents, false),
            ),
            Tab::Largest => (
                input.largest.is_empty().then_some(if input.analyzing {
                    "Looking for files"
                } else if input.filtered {
                    "Nothing matches the filter"
                } else {
                    "No files here"
                }),
                node_list(input, &input.largest, true),
            ),
            Tab::Types => (
                input.types.is_empty().then_some(if input.analyzing {
                    "Counting file types"
                } else {
                    "No files here"
                }),
                type_list(input),
            ),
        };
        let body: View = match empty {
            Some(text) => faint(text).margin(12.0).into(),
            None => list,
        };
        let mut rows = vec![
            keyed("tabs", tabs),
            keyed(
                "list",
                Grid::new().grid_row(1).keyed_children([keyed(
                    format!(
                        "{}-{}-{}-{}",
                        input.tab.key(),
                        input.numbering,
                        input.view.0,
                        input.filter_run
                    ),
                    body,
                )]),
            ),
        ];
        if let Some(details) = details(input) {
            rows.push(keyed("details", details));
        }
        Border::new()
            .background(ThemeBrush::CardBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(1.0)
            .corner_radius(8.0)
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                    .keyed_children(rows),
            )
            .into()
    }
}

fn node_color(tree: &Tree, node: NodeId, mode: ColorMode, dark: bool) -> Rgb {
    if tree.is_dir(node) {
        return if dark {
            Rgb(232, 190, 92)
        } else {
            Rgb(214, 160, 40)
        };
    }
    match mode {
        ColorMode::Age => {
            category::age_color(tree.modified(node), crate::platform::process::now(), dark)
        }
        ColorMode::Kind | ColorMode::Depth => {
            category::category_color(Category::of_extension(tree.extension(node)), dark)
        }
    }
}

/// Everything one list line shows.
struct Line {
    title: String,
    detail: String,
    size: String,
    share: f64,
    tint: Rgb,
    folder: bool,
    selected: bool,
    dark: bool,
}

fn line(line: Line, id: String, on_click: impl Fn() + 'static) -> Border {
    let icon: View = if line.folder {
        FontIcon::new()
            .glyph("\u{e8b7}")
            .font_size(16.0)
            .foreground(swatch(line.tint))
            .vertical_alignment(VerticalAlignment::Center)
            .into()
    } else {
        Border::new()
            .width(12.0)
            .height(12.0)
            .corner_radius(3.0)
            .background(swatch(line.tint))
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .into()
    };
    let highlight = match (line.selected, line.dark) {
        (false, _) => Color::transparent(),
        (true, true) => Color::argb(28, 255, 255, 255),
        (true, false) => Color::argb(22, 0, 0, 0),
    };
    Border::new()
        .background(highlight)
        .corner_radius(4.0)
        .margin(Thickness::xy(4.0, 1.0))
        .content(
            Button::new()
                .automation_id(id)
                .automation_name(format!("{}, {}, {}", line.title, line.size, line.detail))
                .style(ButtonStyle::Subtle)
                .height(50.0)
                .padding(Thickness::xy(8.0, 4.0))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .on_click(on_click)
                .content(
                    Grid::new()
                        .columns([GridLength::Pixel(20.0), GridLength::STAR, GridLength::Auto])
                        .rows([GridLength::Auto, GridLength::Auto])
                        .column_spacing(10.0)
                        .children((
                            Border::new().grid_row_span(2).content(icon),
                            TextBlock::new()
                                .grid_column(1)
                                .text(line.title)
                                .text_trimming(TextTrimming::CharacterEllipsis),
                            TextBlock::new().grid_column(2).text(line.size),
                            faint(line.detail).grid_row(1).grid_column(1),
                            ProgressBar::new()
                                .grid_row(1)
                                .grid_column(2)
                                .width(64.0)
                                .maximum(1.0)
                                .value(line.share)
                                .vertical_alignment(VerticalAlignment::Center),
                        )),
                ),
        )
}

fn node_list(input: &PaneInput, nodes: &Rc<Vec<NodeId>>, with_folder: bool) -> View {
    let keys = Rc::clone(nodes);
    let nodes = Rc::clone(nodes);
    let input = input.clone();
    let count = nodes.len();
    let revision = input.revision;
    let source = VirtualSource::new(
        revision,
        count,
        move |index| u64::from(keys[index].0),
        move |index| {
            let node = nodes[index];
            let tree = read(&input.tree);
            let bytes = tree.size(node, input.metric);
            let whole = tree.size(input.view, input.metric).max(1);
            let detail = if with_folder {
                tree.parent(node)
                    .map(|parent| tree.path(parent))
                    .unwrap_or_default()
            } else {
                describe_kind(&tree, node)
            };
            let click = input.on_event.clone();
            let act = input.on_event.clone();
            line(
                Line {
                    title: tree.name(node).to_owned(),
                    detail,
                    size: format::bytes(bytes),
                    share: bytes as f64 / whole as f64,
                    tint: node_color(&tree, node, input.color_mode, input.dark),
                    folder: tree.is_dir(node),
                    selected: input.selected == Some(node),
                    dark: input.dark,
                },
                format!("row-{index}"),
                move || click.call(PaneEvent::Row(node)),
            )
            .menu(node_menu(&tree, node, input.view, move |action| {
                act.call(PaneEvent::Act(action, node));
            }))
        },
    );
    ScrollViewer::new()
        .automation_id("list")
        .content(ItemsRepeater::new().virtual_source(source))
        .into()
}

fn type_list(input: &PaneInput) -> View {
    let types = Rc::clone(&input.types);
    let keys = Rc::clone(&types);
    let whole = types.iter().map(|total| total.bytes).sum::<u64>().max(1);
    let on_event = input.on_event.clone();
    let dark = input.dark;
    let source = VirtualSource::new(
        input.revision,
        types.len(),
        move |index| format!("ext-{}", keys[index].extension),
        move |index| -> View {
            let total = &types[index];
            let extension = total.extension.clone();
            let on_event = on_event.clone();
            line(
                Line {
                    title: if extension.is_empty() {
                        "No extension".into()
                    } else {
                        format!(".{extension}")
                    },
                    detail: format!(
                        "{}, {}",
                        total.category.label(),
                        plural(total.files.into(), "file", "files")
                    ),
                    size: format::bytes(total.bytes),
                    share: total.bytes as f64 / whole as f64,
                    tint: category::category_color(total.category, dark),
                    folder: false,
                    selected: false,
                    dark,
                },
                format!("type-{index}"),
                move || on_event.call(PaneEvent::PickType(extension.clone())),
            )
            .into()
        },
    );
    ScrollViewer::new()
        .automation_id("types")
        .content(ItemsRepeater::new().virtual_source(source))
        .into()
}

fn details(input: &PaneInput) -> Option<View> {
    let node = input.selected?;
    let tree = read(&input.tree);
    if tree.is_removed(node) {
        return None;
    }
    let is_dir = tree.is_dir(node);
    let act = |action: Action, id: &str, label: &str| -> View {
        let on_event = input.on_event.clone();
        Button::new()
            .automation_id(id)
            .on_click(move || on_event.call(PaneEvent::Act(action, node)))
            .content(label)
            .into()
    };
    let mut buttons = Vec::new();
    if is_dir && node != input.view {
        buttons.push(act(Action::Zoom, "detail-zoom", "Zoom in"));
    } else if !is_dir {
        buttons.push(act(Action::Open, "detail-open", "Open"));
    }
    buttons.push(act(Action::Reveal, "detail-reveal", "Show in Explorer"));
    let row = |buttons: Vec<View>| {
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .margin(Thickness::new(0.0, 8.0, 0.0, 0.0))
            .children(buttons)
    };
    let mut rows = vec![row(buttons).into()];
    if node != NodeId::ROOT {
        rows.push(
            row(vec![
                act(Action::Recycle, "detail-recycle", "Recycle"),
                act(Action::Delete, "detail-delete", "Delete permanently"),
            ])
            .into(),
        );
    }
    let mut facts = vec![
        describe_kind(&tree, node),
        format!(
            "{} on disk, {} in size",
            format::bytes(tree.size(node, SizeMetric::Allocated)),
            format::bytes(tree.size(node, SizeMetric::Logical))
        ),
    ];
    if let Some(modified) = tree.modified(node) {
        facts.push(format!("Changed {}", format::date(modified.into())));
    }
    Some(
        Border::new()
            .grid_row(2)
            .automation_id("details")
            .automation_name("Details")
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
            .padding(14.0)
            .content(
                StackPanel::new().spacing(4.0).children((
                    TextBlock::new()
                        .automation_id("detail-name")
                        .text(tree.name(node))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .text_trimming(TextTrimming::CharacterEllipsis),
                    faint(tree.path(node))
                        .text_wrapping(TextWrapping::Wrap)
                        .max_lines(3),
                    faint(facts.join("\n")),
                    StackPanel::new().children(rows),
                )),
            )
            .into(),
    )
}

//! Declarative layout of the main window.

use crate::app::{Message, SpaceViewer};
use crate::model::*;
use crate::pane::{Pane, PaneEvent, PaneInput};
use crate::platform::drives::{Drive, DriveKind};
use crate::platform::scan::Method;
use spaceviewer_core::category::{self, Rgb};
use spaceviewer_core::settings::{ColorMode, Density, Theme};
use spaceviewer_core::stats;
use spaceviewer_core::tree::flags;
use spaceviewer_core::{NodeId, SizeMetric, format};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use windows_reactor::*;

const ICON: &[u8] = include_bytes!("../assets/icon.png");
/// Ancestors shown in the address row before the rest collapses into a menu.
const CRUMBS: usize = 4;

pub fn swatch(tint: Rgb) -> Color {
    Color::rgb(tint.0, tint.1, tint.2)
}

pub fn faint(text: impl AsRef<str>) -> TextBlock {
    TextBlock::new()
        .text(text)
        .font_size(12.0)
        .opacity(0.72)
        .text_trimming(TextTrimming::CharacterEllipsis)
}

fn row(spacing: f64) -> StackPanel {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(spacing)
        .vertical_alignment(VerticalAlignment::Center)
}

fn labelled(glyph: &str, text: &str) -> StackPanel {
    row(8.0).children((
        FontIcon::new().glyph(glyph).font_size(14.0),
        TextBlock::new().text(text),
    ))
}

fn icon_button(
    id: &str,
    glyph: &str,
    name: &str,
    enabled: bool,
    click: impl IntoUnitCallback,
) -> View {
    Button::new()
        .automation_id(id)
        .automation_name(name)
        .style(ButtonStyle::Subtle)
        .width(36.0)
        .height(32.0)
        .padding(0.0)
        .is_enabled(enabled)
        .on_click(click)
        .content(FontIcon::new().glyph(glyph).font_size(14.0))
        .tooltip(name)
}

/// The menu shared by the treemap and the lists.
pub fn node_menu(
    tree: &spaceviewer_core::Tree,
    node: NodeId,
    view: NodeId,
    act: impl Fn(Action) + 'static,
) -> Menu {
    let is_dir = tree.is_dir(node);
    let item = |action: Action, label: &str| MenuItem::item(action.key(), label);
    let mut items = Vec::new();
    if is_dir && node != view {
        items.push(item(Action::Zoom, "Zoom in"));
    }
    items.push(item(
        Action::Open,
        if is_dir {
            "Open in File Explorer"
        } else {
            "Open"
        },
    ));
    items.push(item(Action::Reveal, "Show in File Explorer"));
    items.push(MenuItem::separator("edit"));
    items.push(item(Action::CopyPath, "Copy path"));
    items.push(item(Action::Properties, "Properties"));
    if is_dir && !tree.has_flag(node, flags::REPARSE) {
        items.push(item(Action::Rescan, "Rescan this folder"));
    }
    if node != NodeId::ROOT {
        items.push(MenuItem::separator("remove"));
        items.push(item(Action::Recycle, "Move to Recycle Bin"));
        items.push(item(Action::Delete, "Delete permanently"));
    }
    Menu::new(items, move |key: Key| {
        if let Some(action) = key.as_str().and_then(Action::from_key) {
            act(action);
        }
    })
}

impl SpaceViewer {
    pub(crate) fn render(&self, context: &mut ViewContext<Self>) -> View {
        let title = match (&self.job, &self.document) {
            (Some(job), _) => format!("Scanning {} - SpaceViewer", job.path),
            (None, Some(document)) => format!("{} - SpaceViewer", document.path),
            (None, None) => "SpaceViewer".into(),
        };
        context.window_title(title);
        context.window_visuals(self.visuals());
        context.on_color_scheme(context.callback(Message::ColorScheme));
        context.on_window_placement(context.callback(Message::Placed));
        context.on_window_size(context.callback(Message::Resized));
        let sender = context.sender();
        context.use_effect("ready", (), move || {
            _ = sender.send(Message::Ready);
            None
        });

        let replacing = self.job.as_ref().filter(|_| self.replacing());
        let (key, page) = if self.show_settings {
            ("settings", self.settings_page(context))
        } else if let Some(job) = replacing {
            ("scanning", self.scanning_page(job, context))
        } else if let Some(document) = &self.document {
            ("document", self.document_page(document, context))
        } else {
            ("home", self.home_page(context))
        };
        let map = self.map.clone();
        let shown = self.document.as_ref().map(|document| document.id);
        let cancel = self.cancel_button.clone();
        context.use_effect("focus", (key, shown), move || {
            match key {
                "document" => map.focus(),
                "scanning" => _ = cancel.request_focus(),
                _ => {}
            }
            None
        });

        let mut rows = vec![
            keyed("title", self.title_bar(key == "document", context)),
            keyed(
                "page",
                Grid::new().grid_row(2).keyed_children([keyed(key, page)]),
            ),
        ];
        if let Some(bar) = self.notice_bar(context) {
            rows.push(keyed("notice", bar));
        }
        let root = Grid::new()
            .rows([GridLength::Auto, GridLength::Auto, GridLength::STAR])
            .keyed_children(rows)
            .content_dialog(self.dialog(context));

        Border::new()
            .drop_policy(DragDropPolicy::new().storage_items(
                DragDropAction::new(DragDropOperation::Link).caption("Scan this folder"),
            ))
            .on_drop(context.callback(Message::Dropped))
            .on_preview_key_down(self.shortcuts(key == "document", context))
            .content(root)
            .into()
    }

    fn visuals(&self) -> WindowVisuals {
        let visuals = WindowVisuals::new()
            .backdrop(SystemBackdrop::Mica)
            .theme(match self.settings.theme {
                Theme::System => WindowTheme::System,
                Theme::Light => WindowTheme::Light,
                Theme::Dark => WindowTheme::Dark,
            })
            .constraints(WindowConstraints {
                min_width: Some(640.0),
                min_height: Some(420.0),
                max_width: None,
                max_height: None,
            });
        match self.settings.placement {
            Some(place) => visuals.initial_placement(WindowPlacement {
                x: place.x,
                y: place.y,
                width: place.width,
                height: place.height,
                maximized: place.maximized,
            }),
            None => visuals.client_size(1180.0, 760.0),
        }
    }

    fn shortcuts(
        &self,
        document_shown: bool,
        context: &ViewContext<Self>,
    ) -> RoutedCallback<KeyEventInfo> {
        const F5: VirtualKey = VirtualKey(0x74);
        let forward = context.forward();
        let page_keys = document_shown && self.doomed.is_none();
        RoutedCallback::new(move |info: KeyEventInfo| {
            let alt = info.modifiers == InputModifiers::ALT;
            let control = info.modifiers == InputModifiers::CONTROL;
            let plain = info.modifiers == InputModifiers::NONE;
            let message = match info.key {
                VirtualKey::O if control => Message::ChooseFolder,
                VirtualKey::ESCAPE if plain => Message::Escape,
                F5 if plain && page_keys => Message::Rescan,
                VirtualKey::F if control && page_keys => Message::FocusFilter,
                VirtualKey::LEFT if alt && page_keys => Message::Back,
                VirtualKey::RIGHT if alt && page_keys => Message::Forward,
                VirtualKey::UP if alt && page_keys => Message::Up,
                _ => return false,
            };
            if !info.status.was_down {
                forward.call(message);
            }
            true
        })
    }

    fn title_bar(&self, filterable: bool, context: &ViewContext<Self>) -> View {
        let bar = TitleBar::new()
            // As `title`, it would replace the title of the window, which names the folder.
            .subtitle("SpaceViewer")
            .icon(Icon::image_data(EncodedImage::from_static(ICON)))
            .preferred_height(WindowTitleBarHeight::Tall)
            .right_header(icon_button(
                "settings",
                "\u{e713}",
                "Settings",
                true,
                context.callback(|()| Message::ToggleSettings),
            ));
        if !filterable {
            return bar.into();
        }
        bar.content(
            TextBox::new()
                .element_ref(&self.filter_box)
                .automation_id("filter")
                .automation_name("Filter")
                .automation_help_text(
                    "Matches names. Also understands *.iso, ext:mp4, >100mb, type:video and older:1y.",
                )
                .width(380.0)
                .placeholder_text("Filter: name, *.iso, >100mb, type:video, older:1y")
                .text(&self.filter)
                .on_text_changed(
                    context.callback(|text: Rc<str>| Message::Filter(text.to_string())),
                ),
        )
        .into()
    }

    fn notice_bar(&self, context: &ViewContext<Self>) -> Option<View> {
        let bar = if let Some(busy) = &self.busy {
            InfoBar::new()
                .severity(InfoBarSeverity::Informational)
                .title(busy)
                .is_closable(false)
        } else if let Some(notice) = &self.notice {
            let bar = InfoBar::new()
                .severity(notice.severity)
                .title(&notice.title)
                .message(&notice.message)
                .is_closable(true)
                .on_closed(context.callback(|()| Message::DismissNotice));
            match notice.action {
                Some(NoticeAction::Elevate) => bar.action_button(
                    Button::new()
                        .automation_id("notice-elevate")
                        .on_click(context.callback(|()| Message::NoticeAction))
                        .content("Restart as administrator"),
                ),
                None => bar,
            }
        } else {
            self.update_bar(context)?
        };
        Some(
            bar.automation_id("notice")
                .automation_live_setting(AutomationLiveSetting::Polite)
                .is_open(true)
                .grid_row(1)
                .margin(Thickness::new(12.0, 0.0, 12.0, 8.0))
                .into(),
        )
    }

    fn update_bar(&self, context: &ViewContext<Self>) -> Option<InfoBar> {
        let bar = InfoBar::new().severity(InfoBarSeverity::Informational);
        match &self.update {
            Update::Downloading(release) => Some(
                bar.title(format!("Downloading SpaceViewer {}", release.version))
                    .is_closable(false),
            ),
            Update::Available(release) if !self.update_dismissed => Some(
                bar.title(format!("SpaceViewer {} is available", release.version))
                    .message(match &release.setup {
                        Some(setup) if setup.needs_approval() => {
                            "SpaceViewer closes, asks for an administrator's approval, installs \
                             the update and opens again."
                        }
                        Some(_) => "SpaceViewer closes, installs the update and opens again.",
                        None => "Download it and replace this copy.",
                    })
                    .is_closable(true)
                    .on_closed(context.callback(|()| Message::DismissUpdate))
                    .action_button(
                        Button::new()
                            .automation_id("notice-update")
                            .on_click(context.callback(|()| Message::InstallUpdate))
                            .content(update_label(release.setup.is_some())),
                    ),
            ),
            _ => None,
        }
    }

    fn dialog(&self, context: &ViewContext<Self>) -> ContentDialog {
        let dialog = match &self.doomed {
            Some(doomed) => {
                let body = StackPanel::new().spacing(8.0).max_width(420.0).children((
                    TextBlock::new()
                        .text(&doomed.path)
                        .text_wrapping(TextWrapping::Wrap),
                    faint(&doomed.summary).text_wrapping(TextWrapping::Wrap),
                    TextBlock::new()
                        .text(if doomed.permanent {
                            "This cannot be undone."
                        } else {
                            "You can restore it from the Recycle Bin. The space is freed when the \
                             Recycle Bin is emptied."
                        })
                        .text_wrapping(TextWrapping::Wrap),
                ));
                let dialog = ContentDialog::new().content(body);
                if doomed.permanent {
                    dialog
                        .title(format!("Permanently delete {}?", doomed.name))
                        .primary_button_text("Delete permanently")
                        .default_button(ContentDialogButton::Close)
                } else {
                    dialog
                        .title(format!("Move {} to the Recycle Bin?", doomed.name))
                        .primary_button_text("Move to Recycle Bin")
                        .default_button(ContentDialogButton::Primary)
                }
            }
            None => ContentDialog::new(),
        };
        dialog
            .close_button_text("Cancel")
            .is_open(self.doomed.is_some())
            .on_closed(context.callback(Message::ConfirmClosed))
    }

    // ---- home --------------------------------------------------------------------------------

    fn home_page(&self, context: &ViewContext<Self>) -> View {
        let mut sections = vec![
            keyed(
                "heading",
                TextBlock::new()
                    .automation_id("home-heading")
                    .text("What is taking up space?")
                    .font_size(28.0)
                    .font_weight(FontWeight::SEMI_BOLD),
            ),
            keyed("drives", self.drive_cards(context)),
            keyed(
                "folder",
                row(12.0).children((
                    Button::new()
                        .automation_id("choose-folder")
                        .on_click(context.callback(|()| Message::ChooseFolder))
                        .content(labelled("\u{e8b7}", "Choose a folder")),
                    faint("or drop one anywhere in this window")
                        .vertical_alignment(VerticalAlignment::Center),
                )),
            ),
        ];
        let drives = self.drives.as_deref().map_or(&[][..], Vec::as_slice);
        let recent: Vec<_> = self
            .settings
            .recent
            .iter()
            .filter(|path| {
                !drives
                    .iter()
                    .any(|drive| drive.root.eq_ignore_ascii_case(path))
            })
            .collect();
        if !recent.is_empty() {
            let links = recent.into_iter().map(|path| {
                let target = path.clone();
                keyed(
                    path.clone(),
                    HyperlinkButton::new()
                        .on_click(context.callback(move |()| Message::Scan(target.clone())))
                        .content(path.clone()),
                )
            });
            sections.push(keyed(
                "recent",
                StackPanel::new().spacing(4.0).children((
                    TextBlock::new()
                        .text("Recent folders")
                        .font_weight(FontWeight::SEMI_BOLD),
                    StackPanel::new()
                        .horizontal_alignment(HorizontalAlignment::Left)
                        .keyed_children(links),
                )),
            ));
        }
        if !self.elevated {
            sections.push(keyed(
                "elevate",
                Border::new()
                    .background(ThemeBrush::CardBackground)
                    .border_brush(ThemeBrush::CardStroke)
                    .border_thickness(1.0)
                    .corner_radius(8.0)
                    .padding(16.0)
                    .content(
                        Grid::new()
                            .columns([GridLength::STAR, GridLength::Auto])
                            .column_spacing(16.0)
                            .children((
                                StackPanel::new().spacing(2.0).children((
                                    TextBlock::new()
                                        .text("Scan whole drives in seconds")
                                        .font_weight(FontWeight::SEMI_BOLD),
                                    faint(
                                        "As administrator, SpaceViewer reads the NTFS file table \
                                         directly and sees protected folders too.",
                                    )
                                    .text_wrapping(TextWrapping::Wrap),
                                )),
                                Button::new()
                                    .automation_id("elevate")
                                    .is_enabled(self.busy.is_none())
                                    .grid_column(1)
                                    .vertical_alignment(VerticalAlignment::Center)
                                    .on_click(context.callback(|()| Message::Elevate))
                                    .content(labelled("\u{ea18}", "Restart as administrator")),
                            )),
                    ),
            ));
        }
        page(sections)
    }

    fn drive_cards(&self, context: &ViewContext<Self>) -> View {
        match &self.drives {
            None => row(12.0)
                .children((
                    ProgressRing::new().is_active(true).width(20.0).height(20.0),
                    "Looking for drives",
                ))
                .into(),
            Some(drives) if drives.is_empty() => faint("No drives are ready.").into(),
            Some(drives) => StackPanel::new()
                .spacing(8.0)
                .keyed_children(
                    drives
                        .iter()
                        .map(|drive| keyed(drive.root.clone(), drive_card(drive, context))),
                )
                .into(),
        }
    }

    // ---- scanning ----------------------------------------------------------------------------

    fn scanning_page(&self, job: &Job, context: &ViewContext<Self>) -> View {
        let files = job.progress.files.load(Ordering::Relaxed);
        let folders = job.progress.folders.load(Ordering::Relaxed);
        let bytes = job.progress.bytes.load(Ordering::Relaxed);
        let fraction = Self::scan_fraction(job);
        let bar = ProgressBar::new()
            .automation_name("Scan progress")
            .maximum(1.0)
            .value(fraction.unwrap_or(0.0))
            .is_indeterminate(fraction.is_none());
        StackPanel::new()
            .automation_id("scanning")
            .width(480.0)
            .spacing(14.0)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .children((
                TextBlock::new()
                    .text(format!("Scanning {}", job.path))
                    .font_size(20.0)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .text_trimming(TextTrimming::CharacterEllipsis),
                bar,
                TextBlock::new()
                    .text(format!(
                        "{} in {} and {}",
                        format::bytes(bytes),
                        plural(files, "file", "files"),
                        plural(folders, "folder", "folders"),
                    ))
                    .automation_id("scan-progress"),
                faint(job.progress.current()).height(18.0),
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .children((
                        faint(format::duration(job.started.elapsed()))
                            .vertical_alignment(VerticalAlignment::Center),
                        Button::new()
                            .element_ref(&self.cancel_button)
                            .automation_id("cancel-scan")
                            .grid_column(1)
                            .on_click(context.callback(|()| Message::CancelScan))
                            .content("Cancel"),
                    )),
            ))
            .into()
    }

    // ---- document ----------------------------------------------------------------------------

    fn document_page(&self, document: &Document, context: &ViewContext<Self>) -> View {
        let tree = read(&document.tree);
        let view = self.history.current();
        let label = format!(
            "Treemap of {}, {}",
            tree.path(view),
            format::bytes(tree.size(view, self.settings.metric))
        );
        let surface = self
            .map
            .view(context.callback(self.within(Message::Map)), &label)
            .grid_column(0);
        let surface: View = match self.selected {
            Some(node) => {
                let act = context.callback(self.within(move |action| Message::Act(action, node)));
                surface.menu(node_menu(&tree, node, view, move |action| act.call(action)))
            }
            None => surface.into(),
        };
        drop(tree);

        let mut body = vec![keyed("map", surface)];
        let mut columns = vec![GridLength::STAR];
        if self.settings.show_pane {
            columns.extend([GridLength::Auto, GridLength::Pixel(self.shown_pane_width())]);
            body.push(keyed("grip", self.pane_grip(context)));
            body.push(keyed(
                "pane",
                Border::new()
                    .grid_column(2)
                    .content(View::component::<Pane>(self.pane_input(document, context))),
            ));
        }
        Grid::new()
            .rows([
                GridLength::Auto,
                GridLength::STAR,
                GridLength::Auto,
                GridLength::Auto,
            ])
            .children((
                self.toolbar(document, context),
                Grid::new()
                    .grid_row(1)
                    .margin(Thickness::new(12.0, 0.0, 12.0, 0.0))
                    .columns(columns)
                    .keyed_children(body),
                self.legend().grid_row(2),
                self.status(document).grid_row(3),
            ))
            .into()
    }

    /// Makes messages that lapse once the nodes have been renumbered.
    fn within<T, F: Fn(T) -> Message>(&self, message: F) -> impl Fn(T) -> Message + use<T, F> {
        let numbering = self.numbering;
        move |value| Message::Within(numbering, Box::new(message(value)))
    }

    fn pane_grip(&self, context: &ViewContext<Self>) -> View {
        Border::new()
            .grid_column(1)
            .automation_id("pane-grip")
            .width(12.0)
            .background(Color::transparent())
            .capture_pointer_on_press(true)
            .pointer_cursor(InputSystemCursorShape::SizeWestEast)
            .on_pointer_pressed(context.callback(Message::PaneGrab))
            .on_pointer_moved(context.callback(Message::PaneDrag))
            .on_pointer_released(context.callback(|_| Message::PaneRelease))
            .on_pointer_capture_lost(context.callback(|()| Message::PaneRelease))
            .on_pointer_canceled(context.callback(|()| Message::PaneRelease))
            .content(
                Border::new()
                    .width(3.0)
                    .height(32.0)
                    .corner_radius(1.5)
                    .background(ThemeBrush::CardStroke)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Center),
            )
            .into()
    }

    fn pane_input(&self, document: &Document, context: &ViewContext<Self>) -> PaneInput {
        PaneInput {
            tree: Arc::clone(&document.tree),
            revision: self.lists_revision,
            view: self.history.current(),
            filter_run: self.filter_run,
            numbering: self.numbering,
            metric: self.settings.metric,
            color_mode: self.settings.color_mode,
            dark: self.dark,
            tab: self.tab,
            filtered: self.matches.is_some(),
            analyzing: self.analyzing,
            selected: self.selected,
            contents: Rc::clone(&self.contents),
            largest: Rc::clone(&self.largest),
            types: Rc::clone(&self.types),
            on_event: context.callback(self.within(|event| match event {
                PaneEvent::Tab(tab) => Message::Tab(tab),
                PaneEvent::Row(node) => Message::Row(node),
                PaneEvent::PickType(extension) => Message::PickType(extension),
                PaneEvent::Act(action, node) => Message::Act(action, node),
            })),
        }
    }

    fn toolbar(&self, document: &Document, context: &ViewContext<Self>) -> View {
        let view = self.history.current();
        let navigation = row(2.0).children((
            icon_button(
                "home",
                "\u{e80f}",
                "Drives and folders",
                true,
                context.callback(|()| Message::Home),
            ),
            icon_button(
                "back",
                "\u{e72b}",
                "Back (Alt+Left)",
                self.history.can_back(),
                context.callback(|()| Message::Back),
            ),
            icon_button(
                "forward",
                "\u{e72a}",
                "Forward (Alt+Right)",
                self.history.can_forward(),
                context.callback(|()| Message::Forward),
            ),
            icon_button(
                "up",
                "\u{e74a}",
                "Up one folder (Alt+Up)",
                view != NodeId::ROOT,
                context.callback(|()| Message::Up),
            ),
        ));
        let actions = row(2.0).children((
            icon_button(
                "rescan",
                "\u{e72c}",
                "Rescan this folder (F5)",
                self.job.is_none(),
                context.callback(|()| Message::Rescan),
            ),
            icon_button(
                "export",
                "\u{ede1}",
                "Export to CSV",
                self.busy.is_none(),
                context.callback(|()| Message::Export),
            ),
            self.view_button(context),
            icon_button(
                "toggle-pane",
                "\u{e90d}",
                if self.settings.show_pane {
                    "Hide the side pane"
                } else {
                    "Show the side pane"
                },
                true,
                context.callback(|()| Message::TogglePane),
            ),
        ));
        Grid::new()
            .margin(Thickness::new(12.0, 0.0, 12.0, 8.0))
            .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
            .column_spacing(8.0)
            .children((
                navigation,
                self.breadcrumb(document, context),
                Border::new().grid_column(2).content(actions),
            ))
            .into()
    }

    fn breadcrumb(&self, document: &Document, context: &ViewContext<Self>) -> View {
        let tree = read(&document.tree);
        let chain = tree.ancestry(self.history.current());
        // What the buttons on both sides leave, and what each enclosing folder may take of it.
        let room = self.width - 420.0;
        let last_width = (room - 60.0).clamp(80.0, 260.0);
        let enclosing = ((room - last_width - 60.0) / 180.0).max(0.0) as usize;
        let hidden = chain.len().saturating_sub(1 + enclosing.min(CRUMBS - 1));
        let mut parts = Vec::new();
        if hidden > 0 {
            let items: Vec<_> = chain[..hidden]
                .iter()
                .rev()
                .map(|&node| MenuItem::item(node.0.to_string(), tree.name(node)))
                .collect();
            let go = context.callback(self.within(Message::Go));
            parts.push(keyed(
                "more",
                Button::new()
                    .automation_id("crumb-more")
                    .automation_name("Enclosing folders")
                    .style(ButtonStyle::Subtle)
                    .padding(Thickness::xy(8.0, 4.0))
                    .content("\u{2026}")
                    .menu(Menu::new(items, move |key: Key| {
                        if let Some(id) = key.as_str().and_then(|key| key.parse().ok()) {
                            go.call(NodeId(id));
                        }
                    })),
            ));
        }
        for (index, &node) in chain.iter().enumerate().skip(hidden) {
            if index > 0 {
                parts.push(keyed(
                    format!("chevron-{}", node.0),
                    FontIcon::new()
                        .glyph("\u{e76c}")
                        .font_size(9.0)
                        .opacity(0.6)
                        .vertical_alignment(VerticalAlignment::Center),
                ));
            }
            let last = index + 1 == chain.len();
            parts.push(keyed(
                format!("crumb-{}", node.0),
                Button::new()
                    .automation_name(tree.name(node))
                    .style(ButtonStyle::Subtle)
                    .padding(Thickness::xy(8.0, 4.0))
                    .on_click(context.callback(self.within(move |()| Message::Go(node))))
                    .content(
                        TextBlock::new()
                            .text(tree.name(node))
                            .max_width(if last { last_width } else { 150.0 })
                            .font_weight(if last {
                                FontWeight::SEMI_BOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_trimming(TextTrimming::CharacterEllipsis),
                    ),
            ));
        }
        StackPanel::new()
            .grid_column(1)
            .automation_id("breadcrumb")
            .orientation(Orientation::Horizontal)
            .spacing(2.0)
            .vertical_alignment(VerticalAlignment::Center)
            .keyed_children(parts)
            .into()
    }

    fn view_button(&self, context: &ViewContext<Self>) -> View {
        let settings = &self.settings;
        let options = StackPanel::new().spacing(16.0).width(240.0).children((
            RadioButtons::new()
                .automation_id("color-mode")
                .header("Colour by")
                .items_source(["Kind of file", "Folder depth", "Last change"])
                .selected_index(match settings.color_mode {
                    ColorMode::Kind => 0,
                    ColorMode::Depth => 1,
                    ColorMode::Age => 2,
                })
                .on_selection_changed(context.callback(|index: Option<usize>| {
                    Message::SetColorMode(match index {
                        Some(1) => ColorMode::Depth,
                        Some(2) => ColorMode::Age,
                        _ => ColorMode::Kind,
                    })
                })),
            RadioButtons::new()
                .automation_id("density")
                .header("Detail")
                .items_source(["Low", "Medium", "High"])
                .selected_index(match settings.density {
                    Density::Low => 0,
                    Density::Medium => 1,
                    Density::High => 2,
                })
                .on_selection_changed(context.callback(|index: Option<usize>| {
                    Message::SetDensity(match index {
                        Some(0) => Density::Low,
                        Some(2) => Density::High,
                        _ => Density::Medium,
                    })
                })),
            RadioButtons::new()
                .automation_id("metric")
                .header("Measure")
                .items_source(["Size on disk", "File size"])
                .selected_index(match settings.metric {
                    SizeMetric::Allocated => 0,
                    SizeMetric::Logical => 1,
                })
                .on_selection_changed(context.callback(|index: Option<usize>| {
                    Message::SetMetric(if index == Some(1) {
                        SizeMetric::Logical
                    } else {
                        SizeMetric::Allocated
                    })
                })),
            ToggleSwitch::new()
                .automation_id("show-free")
                .header("Free space")
                .is_on(settings.show_free)
                .on_content("Shown")
                .off_content("Hidden")
                .on_toggled(context.callback(Message::SetShowFree)),
        ));
        Button::new()
            .automation_id("view-options")
            .automation_name("View options")
            .style(ButtonStyle::Subtle)
            .height(32.0)
            .padding(Thickness::xy(10.0, 0.0))
            .content(labelled("\u{e790}", "View"))
            .flyout_with(Flyout::rich(options).placement(FlyoutPlacement::BottomEdgeAlignedRight))
    }

    fn legend(&self) -> StackPanel {
        let entries: Vec<(String, Rgb)> = match self.settings.color_mode {
            ColorMode::Kind => stats::categories(&self.types)
                .into_iter()
                .take(((self.width - 26.0) / 140.0).clamp(1.0, 7.0) as usize)
                .map(|total| {
                    (
                        format!("{}  {}", total.category.label(), format::bytes(total.bytes)),
                        category::category_color(total.category, self.dark),
                    )
                })
                .collect(),
            ColorMode::Age => category::age_legend(self.dark)
                .into_iter()
                .map(|(label, tint)| (label.to_owned(), tint))
                .collect(),
            ColorMode::Depth => Vec::new(),
        };
        row(16.0)
            .automation_id("legend")
            .margin(Thickness::new(14.0, 8.0, 12.0, 0.0))
            .children(
                entries
                    .into_iter()
                    .map(|(label, tint)| {
                        row(6.0)
                            .children((
                                Border::new()
                                    .width(10.0)
                                    .height(10.0)
                                    .corner_radius(2.0)
                                    .background(swatch(tint))
                                    .vertical_alignment(VerticalAlignment::Center),
                                faint(label),
                            ))
                            .into()
                    })
                    .collect::<Vec<View>>(),
            )
    }

    fn status(&self, document: &Document) -> Grid {
        let tree = read(&document.tree);
        let metric = self.settings.metric;
        let live = |node: &NodeId| !tree.is_removed(*node);
        let item = |node: NodeId| {
            let size = format::bytes(tree.size(node, metric));
            format!("{}   {size}", tree.path(node))
        };
        // The side pane shows the selection as well, but nothing else sums up a filter.
        let selected = self.selected.filter(live);
        let left = if let Some(node) = self.hover.filter(live) {
            item(node)
        } else if let Some(matches) = &self.matches
            && (self.settings.show_pane || selected.is_none())
        {
            let one = matches.files == 1;
            format!(
                "{} {}, {}",
                plural(matches.files.into(), "file", "files"),
                if one { "matches" } else { "match" },
                format::bytes(matches.bytes)
            )
        } else if let Some(node) = selected {
            item(node)
        } else {
            let view = self.history.current();
            format!(
                "{} in {}",
                format::bytes(tree.size(view, metric)),
                describe_kind(&tree, view)
            )
        };
        let right = if let Some(job) = &self.job {
            format!(
                "Rescanning: {}",
                plural(job.progress.files.load(Ordering::Relaxed), "file", "files")
            )
        } else {
            let how = match document.method {
                Method::MasterFileTable => " from the NTFS file table",
                Method::Folders => "",
            };
            let volume = document
                .volume
                .map(|(total, free)| {
                    format!(
                        "{} free of {}  ·  ",
                        format::bytes(free),
                        format::bytes(total)
                    )
                })
                .unwrap_or_default();
            let elapsed = if document.elapsed.as_millis() < 100 {
                "under 0.1 s".into()
            } else {
                format::duration(document.elapsed)
            };
            format!("{volume}scanned in {elapsed}{how}")
        };
        Grid::new()
            .automation_id("status")
            .margin(Thickness::new(14.0, 6.0, 14.0, 10.0))
            .columns([GridLength::STAR, GridLength::Auto])
            .column_spacing(24.0)
            .children((
                faint(left).automation_id("status-item"),
                faint(right).automation_id("status-scan").grid_column(1),
            ))
    }

    // ---- settings ----------------------------------------------------------------------------

    fn settings_page(&self, context: &ViewContext<Self>) -> View {
        let settings = &self.settings;
        let theme = ComboBox::new()
            .automation_id("theme")
            .automation_name("Theme")
            .width(180.0)
            .items_source(["Use Windows setting", "Light", "Dark"])
            .selected_index(match settings.theme {
                Theme::System => 0,
                Theme::Light => 1,
                Theme::Dark => 2,
            })
            .on_selection_changed(context.callback(|index: Option<usize>| {
                Message::SetTheme(match index {
                    Some(1) => Theme::Light,
                    Some(2) => Theme::Dark,
                    _ => Theme::System,
                })
            }));
        let switch = |id: &str, name: &str, on: bool, change: Callback<bool>| -> View {
            ToggleSwitch::new()
                .automation_id(id)
                .automation_name(name)
                // Without the space for a long label, the switches line up on the right.
                .min_width(0.0)
                .is_on(on)
                .on_toggled(change)
                .into()
        };
        page(vec![
            keyed(
                "heading",
                row(12.0).children((
                    icon_button(
                        "close-settings",
                        "\u{e72b}",
                        "Close settings (Esc)",
                        true,
                        context.callback(|()| Message::ToggleSettings),
                    ),
                    TextBlock::new()
                        .text("Settings")
                        .font_size(28.0)
                        .font_weight(FontWeight::SEMI_BOLD),
                )),
            ),
            keyed("theme", setting("Theme", "", theme)),
            keyed(
                "animate",
                setting(
                    "Zoom animations",
                    "Also off when animation effects are disabled in Windows",
                    switch(
                        "animate",
                        "Zoom animations",
                        settings.animate,
                        context.callback(Message::SetAnimate),
                    ),
                ),
            ),
            keyed(
                "confirm",
                setting(
                    "Ask before moving to the Recycle Bin",
                    "Permanent deletion always asks",
                    switch(
                        "confirm",
                        "Ask before moving to the Recycle Bin",
                        settings.confirm_recycle,
                        context.callback(Message::SetConfirm),
                    ),
                ),
            ),
            keyed(
                "fast",
                setting(
                    "Read the NTFS file table directly",
                    "Used for whole drives when running as administrator",
                    switch(
                        "fast-scan",
                        "Read the NTFS file table directly",
                        settings.fast_scan,
                        context.callback(Message::SetFastScan),
                    ),
                ),
            ),
            keyed(
                "check-updates",
                setting(
                    "Look for updates automatically",
                    "Asks GitHub once a day whether there is a new version",
                    switch(
                        "auto-update",
                        "Look for updates automatically",
                        settings.check_updates,
                        context.callback(Message::SetCheckUpdates),
                    ),
                ),
            ),
            keyed("about", self.about(context)),
            keyed(
                "licenses",
                setting(
                    "Licences",
                    "MIT licence, with components of Microsoft and others under their own terms",
                    Button::new()
                        .automation_id("licenses")
                        .on_click(context.callback(|()| Message::ShowLicenses))
                        .content("Show"),
                ),
            ),
        ])
    }

    /// The version of this program, and what is known about newer ones.
    fn about(&self, context: &ViewContext<Self>) -> View {
        let (status, label, message) = match &self.update {
            Update::Unknown => (String::new(), "Check for updates", Message::CheckUpdates),
            Update::Checking => (
                "Checking...".into(),
                "Check for updates",
                Message::CheckUpdates,
            ),
            Update::Current => (
                "This is the latest version".into(),
                "Check for updates",
                Message::CheckUpdates,
            ),
            Update::Failed(error) => (error.clone(), "Try again", Message::CheckUpdates),
            Update::Available(release) => (
                format!("Version {} is available", release.version),
                update_label(release.setup.is_some()),
                Message::InstallUpdate,
            ),
            Update::Downloading(release) => (
                format!("Downloading version {}", release.version),
                "Update",
                Message::InstallUpdate,
            ),
        };
        let idle = !matches!(self.update, Update::Checking | Update::Downloading(_));
        let install = matches!(message, Message::InstallUpdate);
        setting(
            &format!("SpaceViewer {}", self.version),
            &status,
            Button::new()
                .automation_id("check-updates")
                .automation_help_text(&status)
                .is_enabled(idle)
                .on_click(context.callback(move |()| {
                    if install {
                        Message::InstallUpdate
                    } else {
                        Message::CheckUpdates
                    }
                }))
                .content(label),
        )
    }
}

/// A copy that is neither installed nor portable can only be replaced by hand.
fn update_label(installed: bool) -> &'static str {
    if installed {
        "Update"
    } else {
        "Open download page"
    }
}

fn page(sections: Vec<KeyedView>) -> View {
    ScrollViewer::new()
        .content(
            StackPanel::new()
                .max_width(720.0)
                .margin(Thickness::new(32.0, 16.0, 32.0, 32.0))
                .spacing(20.0)
                .keyed_children(sections),
        )
        .into()
}

fn setting(title: &str, detail: &str, control: impl Into<View>) -> View {
    let mut text: Vec<View> = vec![TextBlock::new().text(title).into()];
    if !detail.is_empty() {
        text.push(faint(detail).text_wrapping(TextWrapping::Wrap).into());
    }
    Border::new()
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(1.0)
        .corner_radius(6.0)
        .padding(Thickness::xy(16.0, 12.0))
        .content(
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .column_spacing(16.0)
                .children((
                    StackPanel::new()
                        .vertical_alignment(VerticalAlignment::Center)
                        .children(text),
                    Border::new()
                        .grid_column(1)
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(control),
                )),
        )
        .into()
}

fn drive_card(drive: &Drive, context: &ViewContext<SpaceViewer>) -> View {
    let used = drive.total.saturating_sub(drive.free);
    let glyph = match drive.kind {
        DriveKind::Fixed | DriveKind::Ram => "\u{eda2}",
        DriveKind::Removable => "\u{e88e}",
        DriveKind::Network => "\u{e8ce}",
        DriveKind::Optical => "\u{e958}",
    };
    let nearly_full = drive.total > 0 && drive.free < drive.total / 10;
    let root = drive.root.clone();
    let name = format!("{} ({})", drive.label, drive.root.trim_end_matches('\\'));
    let space = format!(
        "{} free of {}",
        format::bytes(drive.free),
        format::bytes(drive.total)
    );
    Button::new()
        .automation_id(format!(
            "drive-{}",
            drive.root.trim_end_matches([':', '\\'])
        ))
        .automation_name(format!("Scan {name}, {space}"))
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .padding(Thickness::xy(16.0, 14.0))
        .on_click(context.callback(move |()| Message::Scan(root.clone())))
        .content(
            Grid::new()
                .columns([GridLength::Auto, GridLength::STAR])
                .column_spacing(16.0)
                .children((
                    FontIcon::new()
                        .glyph(glyph)
                        .font_size(28.0)
                        .vertical_alignment(VerticalAlignment::Center),
                    StackPanel::new().grid_column(1).spacing(6.0).children((
                        Grid::new()
                            .columns([GridLength::STAR, GridLength::Auto])
                            .children((
                                TextBlock::new()
                                    .text(name)
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .text_trimming(TextTrimming::CharacterEllipsis),
                                faint(&drive.file_system).grid_column(1),
                            )),
                        ProgressBar::new()
                            .maximum(1.0)
                            .value(if drive.total == 0 {
                                0.0
                            } else {
                                used as f64 / drive.total as f64
                            })
                            .show_error(nearly_full),
                        faint(space),
                    )),
                )),
        )
        .into()
}

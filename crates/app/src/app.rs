//! The main window's state and everything that changes it.

use crate::map::{Extra, Map, MapEvent, Style};
use crate::model::*;
use crate::platform::{drives, process, scan, shell, store};
use spaceviewer_core::nav::History;
use spaceviewer_core::search::{Matches, Query};
use spaceviewer_core::settings::{ColorMode, Density, Placement, Settings, Theme};
use spaceviewer_core::stats::{self, ExtensionTotal};
use spaceviewer_core::walk::{Progress, ScanError};
use spaceviewer_core::{NodeId, SizeMetric, export, format};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use windows_pickers::{FolderPicker, SaveFilePicker};
use windows_reactor::*;

const TICK: Duration = Duration::from_millis(120);
const SAVE_DELAY: Duration = Duration::from_millis(700);
const FILTER_DELAY: Duration = Duration::from_millis(180);
const LARGEST: usize = 500;

#[derive(Clone, PartialEq)]
pub struct Launch {
    pub initial: Option<String>,
}

pub enum Message {
    Ready,
    DrivesListed(Vec<drives::Drive>),
    ChooseFolder,
    FolderChosen(Result<Option<PathBuf>, String>),
    Scan(String),
    Dropped(DroppedData),
    Tick,
    Scanned(Box<Scanned>),
    BinScanned(u64, Option<Box<scan::Outcome>>),
    CancelScan,
    Home,
    Map(MapEvent),
    Go(NodeId),
    Back,
    Forward,
    Up,
    Rescan,
    Filter(String),
    FilterSettled,
    Analyzed(Box<Analysis>),
    Tab(Tab),
    Row(NodeId),
    PickType(String),
    Act(Action, NodeId),
    ConfirmClosed(ContentDialogResult),
    Dispose(Box<Doomed>, isize),
    Disposed(Box<Doomed>, Result<shell::Disposed, String>),
    DismissNotice,
    NoticeAction,
    Elevate,
    Export,
    ExportTo(Result<Option<PathBuf>, String>),
    Exported(Result<String, String>),
    ToggleSettings,
    Escape,
    FocusFilter,
    ColorScheme(ColorScheme),
    Placed(WindowPlacement),
    SaveSettings,
    SetTheme(Theme),
    SetColorMode(ColorMode),
    SetDensity(Density),
    SetMetric(SizeMetric),
    SetShowFree(bool),
    SetAnimate(bool),
    SetConfirm(bool),
    SetFastScan(bool),
    TogglePane,
    PaneGrab(PointerEventInfo),
    PaneDrag(PointerEventInfo),
    PaneRelease,
}

pub struct SpaceViewer {
    pub(crate) settings: Settings,
    pub(crate) elevated: bool,
    pub(crate) dark: bool,
    pub(crate) drives: Drives,
    pub(crate) document: Option<Document>,
    pub(crate) job: Option<Job>,
    pub(crate) history: History,
    pub(crate) map: Map,
    pub(crate) selected: Option<NodeId>,
    pub(crate) hover: Option<NodeId>,
    pub(crate) filter: String,
    pub(crate) matches: Option<Rc<Matches>>,
    pub(crate) tab: Tab,
    pub(crate) contents: Rc<Vec<NodeId>>,
    pub(crate) largest: Rc<Vec<NodeId>>,
    pub(crate) types: Rc<Vec<ExtensionTotal>>,
    pub(crate) lists_revision: u64,
    pub(crate) analyzing: bool,
    pub(crate) notice: Option<Notice>,
    pub(crate) busy: Option<String>,
    pub(crate) doomed: Option<Doomed>,
    pub(crate) show_settings: bool,
    pub(crate) filter_box: ElementRef<TextBox>,
    pub(crate) version: &'static str,
    next_id: u64,
    request: u64,
    tick: Option<ComponentTimer>,
    save: Option<ComponentTimer>,
    settle: Option<ComponentTimer>,
    pane_grab: Option<(f64, f64)>,
}

impl Component for SpaceViewer {
    type Input = Launch;
    type Message = Message;

    fn create(_: &Launch, context: &ComponentContext<Self>) -> Self {
        let settings = store::load();
        // The first color-scheme notification corrects this for the system theme.
        let dark = settings.theme == Theme::Dark;
        let viewer = Self {
            map: Map::new(style(&settings, dark)),
            settings,
            elevated: process::is_elevated(),
            dark,
            drives: None,
            document: None,
            job: None,
            history: History::default(),
            selected: None,
            hover: None,
            filter: String::new(),
            matches: None,
            tab: Tab::default(),
            contents: Rc::default(),
            largest: Rc::default(),
            types: Rc::default(),
            lists_revision: 0,
            analyzing: false,
            notice: None,
            busy: None,
            doomed: None,
            show_settings: false,
            filter_box: ElementRef::new(),
            version: env!("CARGO_PKG_VERSION"),
            next_id: 0,
            request: 0,
            tick: None,
            save: None,
            settle: None,
            pane_grab: None,
        };
        viewer.list_drives(context);
        viewer
    }

    fn update(&mut self, message: Message, context: &ComponentContext<Self>) {
        match message {
            Message::Ready => {
                _ = context.run_window(|window| {
                    process::set_window_icon(window.as_raw() as isize);
                    Message::Tick
                });
                if let Some(path) = &context.input().initial {
                    self.scan_path(path, context);
                }
            }
            Message::DrivesListed(drives) => self.drives = Some(Rc::new(drives)),
            Message::ChooseFolder => {
                _ = FolderPicker::new()
                    .title("Choose a folder to scan")
                    .commit_label("Scan")
                    .request(context, |result| {
                        Message::FolderChosen(result.map_err(|error| error.message()))
                    });
            }
            Message::FolderChosen(Ok(Some(path))) => {
                self.scan_path(&path.to_string_lossy(), context);
            }
            Message::FolderChosen(Ok(None)) => {}
            Message::FolderChosen(Err(error)) => self.fail("The folder picker failed", error),
            Message::Scan(path) => self.scan_path(&path, context),
            Message::Dropped(DroppedData::StorageItems(items)) => {
                if let Some(item) = items.first() {
                    self.scan_path(&item.path, context);
                }
            }
            Message::Dropped(_) => {}
            Message::Tick => {
                self.tick = self
                    .job
                    .is_some()
                    .then(|| context.set_timeout(TICK, Message::Tick));
            }
            Message::Scanned(scanned) => self.scanned(*scanned, context),
            Message::BinScanned(document, outcome) => {
                if let Some(outcome) = outcome {
                    self.refresh_bin(document, &outcome, context);
                }
            }
            Message::CancelScan => {
                if let Some(job) = self.job.take() {
                    job.progress.cancel();
                }
            }
            Message::Home => {
                self.cancel_job();
                self.close_document();
                self.show_settings = false;
                self.notice = None;
                self.list_drives(context);
            }
            Message::Map(event) => self.map_event(event, context),
            Message::Go(node) => self.go(node, context),
            Message::Back => {
                if self.document.is_some() && self.history.back() {
                    self.moved(context);
                }
            }
            Message::Forward => {
                if self.document.is_some() && self.history.forward() {
                    self.moved(context);
                }
            }
            Message::Up => {
                let from = self.history.current();
                let parent = self
                    .document
                    .as_ref()
                    .and_then(|document| read(&document.tree).parent(from));
                if let Some(parent) = parent {
                    self.go(parent, context);
                    self.select(Some(from));
                }
            }
            Message::Rescan => self.rescan(self.history.current(), context),
            Message::Filter(text) => {
                if text != self.filter {
                    self.filter = text;
                    self.settle = Some(context.set_timeout(FILTER_DELAY, Message::FilterSettled));
                }
            }
            Message::FilterSettled => {
                self.settle = None;
                if Query::parse(&self.filter).is_some() {
                    self.tab = Tab::Largest;
                }
                self.analyze(context);
            }
            Message::Analyzed(analysis) => self.analyzed(*analysis),
            Message::Tab(tab) => self.tab = tab,
            Message::Row(node) => {
                let is_dir = self
                    .document
                    .as_ref()
                    .is_some_and(|document| read(&document.tree).is_dir(node));
                if is_dir && self.selected == Some(node) {
                    self.go(node, context);
                } else {
                    self.select(Some(node));
                }
            }
            Message::PickType(extension) => {
                self.filter = if extension.is_empty() {
                    "-*.*".into()
                } else {
                    format!("ext:{extension}")
                };
                self.settle = Some(context.set_timeout(Duration::ZERO, Message::FilterSettled));
            }
            Message::Act(action, node) => self.act(action, node, context),
            Message::ConfirmClosed(result) => {
                if let Some(doomed) = self.doomed.take()
                    && result == ContentDialogResult::Primary
                {
                    self.dispose(doomed, context);
                }
            }
            Message::Dispose(doomed, owner) => {
                context.spawn_background(move |_| {
                    let how = if doomed.permanent {
                        shell::Disposal::Permanent
                    } else {
                        shell::Disposal::Recycle
                    };
                    let result = shell::dispose(&doomed.path, how, owner);
                    Message::Disposed(doomed, result)
                });
            }
            Message::Disposed(doomed, result) => self.disposed(*doomed, result, context),
            Message::DismissNotice => self.notice = None,
            Message::NoticeAction => {
                if let Some(NoticeAction::Elevate) =
                    self.notice.as_ref().and_then(|notice| notice.action)
                {
                    self.elevate(context);
                }
            }
            Message::Elevate => self.elevate(context),
            Message::Export => {
                if self.document.is_some() {
                    _ = SaveFilePicker::new()
                        .title("Export the current folder")
                        .filter_extensions("CSV spreadsheet", ["csv"])
                        .default_extension("csv")
                        .suggested_name("SpaceViewer.csv")
                        .request(context, |result| {
                            Message::ExportTo(result.map_err(|error| error.message()))
                        });
                }
            }
            Message::ExportTo(Ok(Some(path))) => self.export(path, context),
            Message::ExportTo(Ok(None)) => {}
            Message::ExportTo(Err(error)) => self.fail("The save dialog failed", error),
            Message::Exported(result) => {
                self.busy = None;
                match result {
                    Ok(path) => self.inform("Export finished", path),
                    Err(error) => self.fail("The export failed", error),
                }
            }
            Message::ToggleSettings => self.show_settings = !self.show_settings,
            Message::Escape => {
                if self.show_settings {
                    self.show_settings = false;
                } else if !self.filter.is_empty() {
                    self.filter.clear();
                    self.analyze(context);
                    self.map.focus();
                } else if self.job.is_some() {
                    self.update(Message::CancelScan, context);
                } else {
                    self.select(None);
                }
            }
            Message::FocusFilter => _ = self.filter_box.request_focus(),
            Message::ColorScheme(scheme) => {
                self.dark = scheme == ColorScheme::Dark;
                self.restyle();
            }
            Message::Placed(placement) => {
                self.settings.placement = Some(Placement {
                    x: placement.x,
                    y: placement.y,
                    width: placement.width,
                    height: placement.height,
                    maximized: placement.maximized,
                });
                self.save_soon(context);
            }
            Message::SaveSettings => {
                self.save = None;
                if let Err(error) = store::save(&self.settings) {
                    self.fail("Settings could not be saved", error.to_string());
                }
            }
            Message::SetTheme(theme) => {
                self.settings.theme = theme;
                self.save_soon(context);
            }
            Message::SetColorMode(mode) => {
                self.settings.color_mode = mode;
                self.lists_revision += 1;
                self.restyle();
                self.save_soon(context);
            }
            Message::SetDensity(density) => {
                self.settings.density = density;
                self.restyle();
                self.save_soon(context);
            }
            Message::SetMetric(metric) => {
                self.settings.metric = metric;
                self.restyle();
                self.show_view();
                self.analyze(context);
                self.save_soon(context);
            }
            Message::SetShowFree(show) => {
                self.settings.show_free = show;
                self.show_view();
                self.save_soon(context);
            }
            Message::SetAnimate(animate) => {
                self.settings.animate = animate;
                self.restyle();
                self.save_soon(context);
            }
            Message::SetConfirm(confirm) => {
                self.settings.confirm_recycle = confirm;
                self.save_soon(context);
            }
            Message::SetFastScan(fast) => {
                self.settings.fast_scan = fast;
                self.save_soon(context);
            }
            Message::TogglePane => {
                self.settings.show_pane = !self.settings.show_pane;
                self.save_soon(context);
            }
            Message::PaneGrab(info) => {
                if info.is_left_button_pressed && info.capture_succeeded == Some(true) {
                    self.pane_grab = Some((info.window_x, self.settings.pane_width));
                }
            }
            Message::PaneDrag(info) => {
                if let Some((start, width)) = self.pane_grab {
                    if info.is_left_button_pressed {
                        let (min, max) = Settings::PANE_RANGE;
                        self.settings.pane_width = (width + start - info.window_x).clamp(min, max);
                    } else {
                        self.pane_grab = None;
                    }
                }
            }
            Message::PaneRelease => {
                if self.pane_grab.take().is_some() {
                    self.save_soon(context);
                }
            }
        }
    }

    fn view(&self, _: &Launch, context: &mut ViewContext<Self>) -> View {
        self.render(context)
    }
}

fn style(settings: &Settings, dark: bool) -> Style {
    Style {
        dark,
        color_mode: settings.color_mode,
        density: settings.density,
        metric: settings.metric,
        animate: settings.animate && process::animations_enabled(),
    }
}

impl SpaceViewer {
    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn fail(&mut self, title: &str, message: impl Into<String>) {
        self.notice = Some(Notice {
            severity: InfoBarSeverity::Error,
            title: title.into(),
            message: message.into(),
            action: None,
        });
    }

    fn inform(&mut self, title: &str, message: impl Into<String>) {
        self.notice = Some(Notice {
            severity: InfoBarSeverity::Success,
            title: title.into(),
            message: message.into(),
            action: None,
        });
    }

    fn save_soon(&mut self, context: &ComponentContext<Self>) {
        self.save = Some(context.set_timeout(SAVE_DELAY, Message::SaveSettings));
    }

    fn list_drives(&self, context: &ComponentContext<Self>) {
        context.spawn_background(|_| Message::DrivesListed(drives::list()));
    }

    fn restyle(&self) {
        self.map.set_style(style(&self.settings, self.dark));
    }

    // ---- scanning ----------------------------------------------------------------------------

    fn scan_path(&mut self, path: &str, context: &ComponentContext<Self>) {
        self.show_settings = false;
        let Some(path) = drives::normalize(path) else {
            self.fail(
                "Nothing to scan there",
                format!("{path} is not a folder that can be opened."),
            );
            return;
        };
        self.start(path, Target::Replace { restore: None }, context);
    }

    fn rescan(&mut self, node: NodeId, context: &ComponentContext<Self>) {
        let Some(document) = &self.document else {
            return;
        };
        let id = document.id;
        if node == NodeId::ROOT {
            let path = document.path.clone();
            let restore = Some(read(&document.tree).path(self.history.current()));
            self.start(path, Target::Replace { restore }, context);
        } else if let Some(path) = self.exact_path(node) {
            self.start(path, Target::Folder { document: id, node }, context);
        }
    }

    fn start(&mut self, path: String, target: Target, context: &ComponentContext<Self>) {
        self.cancel_job();
        self.notice = None;
        let id = self.id();
        let progress = Arc::new(Progress::default());
        let whole_volume = drives::is_volume_root(&path);
        self.job = Some(Job {
            id,
            path: path.clone(),
            progress: Arc::clone(&progress),
            started: Instant::now(),
            expected: whole_volume
                .then(|| drives::usage(&path))
                .flatten()
                .map(|(total, free)| total.saturating_sub(free)),
            target,
        });
        let fast = self.settings.fast_scan;
        context.spawn_background(move |_| {
            Message::Scanned(Box::new(Scanned {
                job: id,
                result: scan::scan(&path, fast, &progress),
            }))
        });
        self.tick = Some(context.set_timeout(TICK, Message::Tick));
    }

    fn cancel_job(&mut self) {
        if let Some(job) = self.job.take() {
            job.progress.cancel();
        }
    }

    fn scanned(&mut self, scanned: Scanned, context: &ComponentContext<Self>) {
        let Some(job) = self.job.take_if(|job| job.id == scanned.job) else {
            return;
        };
        self.tick = None;
        let outcome = match scanned.result {
            Ok(outcome) => outcome,
            Err(ScanError::Cancelled) => return,
            Err(ScanError::Root(error))
                if error.kind() == std::io::ErrorKind::NotFound
                    && let Target::Folder { document, node } = job.target =>
            {
                // The folder was deleted elsewhere since the last scan.
                if let Some(current) = self.document.as_ref().filter(|d| d.id == document) {
                    write(&current.tree).remove(node);
                    self.edited(context);
                }
                return;
            }
            Err(error) => {
                self.fail(
                    &format!("{} could not be scanned", job.path),
                    error.to_string(),
                );
                return;
            }
        };
        match job.target {
            Target::Folder { document, node } => {
                let Some(current) = self.document.as_mut().filter(|d| d.id == document) else {
                    return;
                };
                {
                    let mut tree = write(&current.tree);
                    if tree.is_removed(node) {
                        return;
                    }
                    tree.graft(node, &outcome.tree);
                }
                self.edited(context);
            }
            Target::Replace { restore } => {
                self.settings.remember(&job.path);
                self.save_soon(context);
                let id = self.id();
                let document = Document::new(id, job.path, outcome);
                if document.denied > 0 {
                    let count = plural(
                        document.denied,
                        "folder could not be read",
                        "folders could not be read",
                    );
                    self.notice = Some(Notice {
                        severity: InfoBarSeverity::Informational,
                        title: count,
                        message: if self.elevated {
                            "Windows does not allow access to them, so their size is missing."
                        } else {
                            "Restart as administrator to include them."
                        }
                        .into(),
                        action: (!self.elevated).then_some(NoticeAction::Elevate),
                    });
                }
                self.map.set_tree(Some(Arc::clone(&document.tree)));
                self.history = History::default();
                self.selected = None;
                self.hover = None;
                self.matches = None;
                if let Some(node) = restore.and_then(|path| read(&document.tree).find(&path)) {
                    self.history.go(node);
                }
                self.document = Some(document);
                self.show_view();
                self.analyze(context);
                self.map.focus();
            }
        }
    }

    fn close_document(&mut self) {
        self.document = None;
        self.map.set_tree(None);
        self.history = History::default();
        self.selected = None;
        self.hover = None;
        self.matches = None;
        self.filter.clear();
        self.contents = Rc::default();
        self.largest = Rc::default();
        self.types = Rc::default();
        self.request += 1;
        self.analyzing = false;
        self.lists_revision += 1;
    }

    // ---- navigation --------------------------------------------------------------------------

    fn map_event(&mut self, event: MapEvent, context: &ComponentContext<Self>) {
        match event {
            MapEvent::Select(node) => self.select(node),
            MapEvent::Hover(node) => self.hover = node,
            MapEvent::Zoom(node) => self.go(node, context),
            MapEvent::Open(node) => self.act(Action::Open, node, context),
            MapEvent::Delete { node, permanent } => {
                let action = if permanent {
                    Action::Delete
                } else {
                    Action::Recycle
                };
                self.act(action, node, context);
            }
            MapEvent::CopyPath(node) => self.act(Action::CopyPath, node, context),
            MapEvent::Up => self.update(Message::Up, context),
        }
    }

    fn select(&mut self, node: Option<NodeId>) {
        self.selected = node;
        self.map.set_selected(node);
    }

    fn go(&mut self, node: NodeId, context: &ComponentContext<Self>) {
        let valid = self.document.as_ref().is_some_and(|document| {
            let tree = read(&document.tree);
            tree.is_dir(node) && !tree.is_removed(node)
        });
        if valid && self.history.go(node) {
            self.moved(context);
        }
    }

    fn moved(&mut self, context: &ComponentContext<Self>) {
        self.hover = None;
        self.select(None);
        self.show_view();
        self.analyze(context);
    }

    /// Pushes the current folder to the map and rebuilds the contents list.
    fn show_view(&mut self) {
        let Some(document) = &self.document else {
            return;
        };
        let view = self.history.current();
        let metric = self.settings.metric;
        let tree = read(&document.tree);
        let mut contents: Vec<_> = tree.children(view).collect();
        contents.sort_by_key(|&node| std::cmp::Reverse(tree.size(node, metric)));
        self.contents = Rc::new(contents);
        self.lists_revision += 1;

        let mut extra = Extra::default();
        if view == NodeId::ROOT
            && let Some((total, free)) = document.volume
            && metric == SizeMetric::Allocated
        {
            if self.settings.show_free {
                extra.free = free;
            }
            extra.unaccounted = total
                .saturating_sub(free)
                .saturating_sub(tree.size(NodeId::ROOT, metric));
        }
        drop(tree);
        self.map.set_view(view, extra, self.matches.clone());
    }

    /// Starts the background pass that fills the lists and evaluates the filter.
    fn analyze(&mut self, context: &ComponentContext<Self>) {
        let Some(document) = &self.document else {
            return;
        };
        self.request += 1;
        self.analyzing = true;
        let request = self.request;
        let tree = Arc::clone(&document.tree);
        let view = self.history.current();
        let metric = self.settings.metric;
        let query = Query::parse(&self.filter);
        context.spawn_background(move |_| {
            let tree = read(&tree);
            let matches = query.map(|query| {
                Matches::compute(&tree, view, &query, metric, process::now(), LARGEST)
            });
            Message::Analyzed(Box::new(Analysis {
                request,
                largest: match &matches {
                    Some(matches) => matches.top.clone(),
                    None => stats::largest_files(&tree, view, metric, LARGEST),
                },
                types: stats::extensions(&tree, view, metric),
                matches,
            }))
        });
    }

    fn analyzed(&mut self, analysis: Analysis) {
        if analysis.request != self.request {
            return;
        }
        self.analyzing = false;
        self.largest = Rc::new(analysis.largest);
        self.types = Rc::new(analysis.types);
        self.matches = analysis.matches.map(Rc::new);
        self.lists_revision += 1;
        self.map.set_matches(self.matches.clone());
    }

    /// Refreshes everything derived from the tree after it changed in place.
    fn edited(&mut self, context: &ComponentContext<Self>) {
        let Some(document) = &mut self.document else {
            return;
        };
        if document.volume.is_some() {
            document.volume = drives::usage(&document.path);
        }
        let tree = Arc::clone(&document.tree);
        {
            let tree = read(&tree);
            self.history.prune(&tree);
            if self.selected.is_some_and(|node| tree.is_removed(node)) {
                self.selected = None;
            }
        }
        self.hover = None;
        self.map.set_selected(self.selected);
        self.show_view();
        self.analyze(context);
    }

    // ---- actions on files --------------------------------------------------------------------

    fn exact_path(&mut self, node: NodeId) -> Option<String> {
        let document = self.document.as_ref()?;
        let tree = read(&document.tree);
        if tree.is_removed(node) {
            return None;
        }
        if tree.has_exact_path(node) {
            return Some(tree.path(node));
        }
        let name = tree.name(node).to_owned();
        drop(tree);
        self.fail(
            "This item cannot be opened by name",
            format!("The name of {name} contains characters that are not valid text."),
        );
        None
    }

    fn act(&mut self, action: Action, node: NodeId, context: &ComponentContext<Self>) {
        if action == Action::Zoom {
            return self.go(node, context);
        }
        let Some(path) = self.exact_path(node) else {
            return;
        };
        let result = match action {
            Action::Zoom => Ok(()),
            Action::Open => shell::open(&path),
            Action::Reveal => shell::reveal(&path),
            Action::CopyPath => shell::copy_text(&path),
            Action::Properties => shell::properties(&path),
            Action::Rescan => {
                self.rescan(node, context);
                Ok(())
            }
            Action::Recycle | Action::Delete => {
                self.doom(node, path.clone(), action == Action::Delete, context);
                Ok(())
            }
        };
        if let Err(error) = result {
            self.fail(&path, error);
        }
    }

    fn doom(
        &mut self,
        node: NodeId,
        path: String,
        permanent: bool,
        context: &ComponentContext<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let Some(document) = &self.document else {
            return;
        };
        if node == NodeId::ROOT {
            return self.fail(
                "Not deleted",
                "The scanned folder itself cannot be deleted here.",
            );
        }
        if let Some(reason) = shell::protection(&path) {
            return self.fail("Not deleted", reason);
        }
        let tree = read(&document.tree);
        let size = format::bytes(tree.size(node, self.settings.metric));
        let doomed = Doomed {
            document: document.id,
            node,
            name: tree.name(node).to_owned(),
            summary: if tree.is_dir(node) {
                format!("{size} in {}", describe_kind(&tree, node))
            } else {
                size
            },
            path,
            permanent,
        };
        drop(tree);
        if permanent || self.settings.confirm_recycle {
            self.doomed = Some(doomed);
        } else {
            self.dispose(doomed, context);
        }
    }

    fn dispose(&mut self, doomed: Doomed, context: &ComponentContext<Self>) {
        self.notice = None;
        self.busy = Some(if doomed.permanent {
            format!("Deleting {}", doomed.name)
        } else {
            format!("Moving {} to the Recycle Bin", doomed.name)
        });
        let started = context
            .run_window(move |window| Message::Dispose(Box::new(doomed), window.as_raw() as isize));
        if !started {
            self.busy = None;
        }
    }

    fn disposed(
        &mut self,
        doomed: Doomed,
        result: Result<shell::Disposed, String>,
        context: &ComponentContext<Self>,
    ) {
        self.busy = None;
        let current = self
            .document
            .as_ref()
            .filter(|document| document.id == doomed.document);
        match result {
            Ok(shell::Disposed::Done) => {
                let Some(document) = current else {
                    return;
                };
                let whole_volume = document.volume.is_some();
                let (id, root) = (document.id, document.path.clone());
                let removed = write(&document.tree).remove(doomed.node);
                if removed {
                    self.edited(context);
                }
                // Recycled files still occupy the drive, so show where they went.
                if whole_volume && !doomed.permanent {
                    context.spawn_background(move |_| {
                        let progress = Progress::default();
                        let bin = format!("{root}$Recycle.Bin");
                        let outcome = scan::scan(&bin, false, &progress).ok();
                        Message::BinScanned(id, outcome.map(Box::new))
                    });
                }
            }
            Ok(shell::Disposed::Cancelled) => {
                if current.is_some() {
                    self.recheck(doomed.node, context);
                }
            }
            Err(error) => {
                let recheck = current.is_some();
                if recheck {
                    self.recheck(doomed.node, context);
                }
                self.fail(&format!("{} was not fully deleted", doomed.name), error);
            }
        }
    }

    /// Part of a folder may be gone after an interrupted deletion.
    fn recheck(&mut self, node: NodeId, context: &ComponentContext<Self>) {
        let is_dir = self
            .document
            .as_ref()
            .is_some_and(|document| read(&document.tree).is_dir(node));
        if is_dir {
            self.rescan(node, context);
        }
    }

    fn refresh_bin(
        &mut self,
        document: u64,
        outcome: &scan::Outcome,
        context: &ComponentContext<Self>,
    ) {
        let Some(current) = self.document.as_ref().filter(|d| d.id == document) else {
            return;
        };
        {
            let mut tree = write(&current.tree);
            let Some(bin) = tree.find(&format!("{}$Recycle.Bin", current.path)) else {
                return;
            };
            tree.graft(bin, &outcome.tree);
        }
        self.edited(context);
    }

    fn elevate(&mut self, context: &ComponentContext<Self>) {
        let path = self.document.as_ref().map(|document| document.path.clone());
        if let Err(error) = store::save(&self.settings) {
            return self.fail("Settings could not be saved", error.to_string());
        }
        match process::relaunch_elevated(path.as_deref()) {
            Ok(true) => _ = context.close_window(),
            Ok(false) => {}
            Err(error) => self.fail("SpaceViewer could not restart", error),
        }
    }

    fn export(&mut self, path: PathBuf, context: &ComponentContext<Self>) {
        let Some(document) = &self.document else {
            return;
        };
        self.busy = Some(format!("Exporting to {}", path.display()));
        let tree = Arc::clone(&document.tree);
        let view = self.history.current();
        context.spawn_background(move |_| {
            let write = || -> std::io::Result<()> {
                let mut file = std::io::BufWriter::new(std::fs::File::create(&path)?);
                export::csv(&read(&tree), view, &mut file)?;
                file.into_inner()?.sync_all()
            };
            Message::Exported(
                write()
                    .map(|()| path.display().to_string())
                    .map_err(|error| error.to_string()),
            )
        });
    }

    /// Completion of the running scan from 0 to 1, when it can be estimated.
    pub(crate) fn scan_fraction(job: &Job) -> Option<f64> {
        let permille = job.progress.permille.load(Ordering::Relaxed);
        if permille > 0 {
            return Some(permille as f64 / 1000.0);
        }
        let expected = job.expected.filter(|&bytes| bytes > 0)?;
        let found = job.progress.bytes.load(Ordering::Relaxed);
        Some((found as f64 / expected as f64).min(0.99))
    }
}

//! The main window's state and everything that changes it.

use crate::map::{Extra, Map, MapEvent, Style};
use crate::model::*;
use crate::platform::{drives, process, scan, shell, store, update};
use spaceviewer_core::gist::Gist;
use spaceviewer_core::nav::History;
use spaceviewer_core::search::{Matches, Query};
use spaceviewer_core::settings::{ColorMode, Density, Placement, Settings, Theme};
use spaceviewer_core::stats::{self, ExtensionTotal};
use spaceviewer_core::tree::{Remap, flags};
use spaceviewer_core::walk::{Progress, ScanError};
use spaceviewer_core::{NodeId, SizeMetric, Tree, export, format};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use windows_pickers::{FolderPicker, SaveFilePicker};
use windows_reactor::*;

const NOT_A_FOLDER: &str = "This is not a folder that can be opened.";
const TICK: Duration = Duration::from_millis(120);
const SAVE_DELAY: Duration = Duration::from_millis(700);
const FILTER_DELAY: Duration = Duration::from_millis(180);
const LARGEST: usize = 500;
const RECYCLE_BIN: &str = "$Recycle.Bin";
/// Seconds between two automatic checks for a new version.
const CHECK_INTERVAL: i64 = 24 * 60 * 60;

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
    /// The full path of a folder to scan instead of what is being scanned, if there is one.
    Probed(u64, String, Option<String>),
    /// A message with node ids, valid for the given `SpaceViewer::numbering` only.
    Within(u64, Box<Message>),
    Dropped(DroppedData),
    Tick,
    Scanned(Box<Scanned>),
    BinScanned(u64, Option<Box<scan::Outcome>>),
    Usage(u64, Option<(u64, u64)>),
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
    Vetted(Box<Doomed>, Option<&'static str>),
    ConfirmClosed(ContentDialogResult),
    Dispose(Box<Doomed>, isize),
    /// The path to put on the clipboard, and the window that does.
    Copy(String, isize),
    Disposed(Box<Doomed>, shell::Disposed),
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
    Resized(WindowSize),
    SaveSettings,
    SetTheme(Theme),
    SetColorMode(ColorMode),
    SetDensity(Density),
    SetMetric(SizeMetric),
    SetShowFree(bool),
    SetAnimate(bool),
    SetConfirm(bool),
    SetFastScan(bool),
    SetCheckUpdates(bool),
    CheckUpdates,
    /// Whether the user asked for the check, and its result.
    UpdatesChecked(bool, Result<Option<update::Release>, String>),
    DismissUpdate,
    ShowLicenses,
    InstallUpdate,
    UpdateDownloaded(Result<Box<update::Installer>, String>),
    TogglePane,
    PaneGrab(PointerEventInfo),
    PaneDrag(PointerEventInfo),
    PaneRelease,
}

pub struct SpaceViewer {
    pub(crate) settings: Settings,
    /// `settings` as last read or written, to tell this window's changes from those of others.
    stored: Settings,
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
    pub(crate) update: Update,
    /// A downloaded update, which waits until nothing else is going on.
    installer: Option<update::Installer>,
    /// Whether to leave the user alone with an available update until they ask.
    pub(crate) update_dismissed: bool,
    pub(crate) show_settings: bool,
    /// Revision of the tree and metric that the folder colours of the treemap stem from.
    gist_of: Option<(u64, SizeMetric)>,
    /// Counts applied filters, so that a list of new matches starts at its top.
    pub(crate) filter_run: u64,
    pub(crate) filter_box: ElementRef<TextBox>,
    pub(crate) cancel_button: ElementRef<Button>,
    /// Client width of the window.
    pub(crate) width: f64,
    pub(crate) version: &'static str,
    next_id: u64,
    request: u64,
    tick: Option<ComponentTimer>,
    save: Option<ComponentTimer>,
    settle: Option<ComponentTimer>,
    pane_grab: Option<(f64, f64)>,
    /// Paths deleted since the running scan began, which may have listed them before.
    gone: Vec<String>,
    /// Folders to scan again after the running scan, because it began before they changed.
    recheck: Vec<String>,
    /// The latest check of a path to scan.
    probe: u64,
    /// Changes whenever node ids get another meaning.
    pub(crate) numbering: u64,
    bin: BinScan,
}

/// The rescan of the Recycle Bin that follows recycling something.
#[derive(Clone, Copy, Default, PartialEq)]
enum BinScan {
    #[default]
    Idle,
    Running,
    /// Something else was recycled in the meantime.
    Outdated,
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
            stored: settings.clone(),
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
            update: Update::default(),
            installer: None,
            update_dismissed: false,
            show_settings: false,
            gist_of: None,
            filter_run: 0,
            filter_box: ElementRef::new(),
            cancel_button: ElementRef::new(),
            width: 1180.0,
            version: env!("CARGO_PKG_VERSION"),
            next_id: 0,
            request: 0,
            tick: None,
            save: None,
            settle: None,
            pane_grab: None,
            gone: Vec::new(),
            recheck: Vec::new(),
            probe: 0,
            numbering: 0,
            bin: BinScan::default(),
        };
        viewer.list_drives(context);
        viewer
    }

    fn update(&mut self, message: Message, context: &ComponentContext<Self>) {
        match message {
            Message::Ready => {
                _ = context.run_window(|window| {
                    process::set_window_icon(window.as_raw() as isize);
                    process::set_window_program(window.as_raw() as isize);
                    Message::Tick
                });
                if let Some(path) = &context.input().initial {
                    self.scan_path(path.clone(), context);
                }
                let since = process::now() - self.settings.last_check;
                let due = self.settings.check_updates && !(0..CHECK_INTERVAL).contains(&since);
                self.check_updates(false, due, context);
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
                self.scan_path(path.to_string_lossy().into_owned(), context);
            }
            Message::FolderChosen(Ok(None)) => {}
            Message::FolderChosen(Err(error)) => self.fail("The folder picker failed", error),
            Message::Scan(path) => self.scan_path(path, context),
            Message::Probed(probe, _, Some(path)) if probe == self.probe => {
                self.start(path, Target::Replace { restore: None }, context);
            }
            Message::Probed(probe, path, None) if probe == self.probe => {
                self.fail(&format!("{path} could not be scanned"), NOT_A_FOLDER);
            }
            Message::Probed(..) => {}
            Message::Within(numbering, message) => {
                if numbering == self.numbering {
                    self.update(*message, context);
                }
            }
            Message::Dropped(DroppedData::StorageItems(items)) => {
                if let Some(item) = items.first() {
                    self.scan_path(item.path.to_string(), context);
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
            Message::BinScanned(document, outcome) => self.bin_scanned(document, outcome, context),
            Message::Usage(document, usage) => {
                if let Some(current) = self.document.as_mut().filter(|d| d.id == document)
                    && usage.is_some()
                    && current.volume != usage
                {
                    current.volume = usage;
                    self.show_view();
                }
            }
            Message::CancelScan => {
                self.probe += 1;
                self.cancel_job();
                self.scan_changed(context);
            }
            Message::Home => {
                self.probe += 1;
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
            Message::Rescan => self.rescan_now(self.history.current(), context),
            Message::Filter(text) => {
                if text != self.filter {
                    self.filter = text;
                    self.settle = Some(context.set_timeout(FILTER_DELAY, Message::FilterSettled));
                }
            }
            Message::FilterSettled => {
                self.settle = None;
                self.filter_run += 1;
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
                self.filter = match extension.as_str() {
                    "" => "ext:\"\"".into(),
                    list if list.contains(',') => format!("*.{list}"),
                    single => format!("ext:{single}"),
                };
                self.settle = Some(context.set_timeout(Duration::ZERO, Message::FilterSettled));
            }
            Message::Act(action, node) => self.act(action, node, context),
            Message::Vetted(doomed, reason) => {
                let current = self.document.as_ref().map(|document| document.id);
                if let Some(reason) = reason {
                    self.fail("Not deleted", reason);
                } else if current != Some(doomed.document)
                    || self.busy.is_some()
                    || self.doomed.is_some()
                {
                    // Overtaken by something else.
                } else if doomed.permanent || self.settings.confirm_recycle {
                    self.doomed = Some(*doomed);
                } else {
                    self.dispose(*doomed, context);
                }
            }
            Message::ConfirmClosed(result) => {
                if let Some(doomed) = self.doomed.take()
                    && result == ContentDialogResult::Primary
                {
                    self.dispose(doomed, context);
                }
                self.finish_update(context);
            }
            Message::Copy(path, owner) => {
                if let Err(error) = shell::copy_text(&path, owner) {
                    self.fail(&path, error);
                }
            }
            Message::Dispose(doomed, owner) => {
                context.spawn_background(move |_| {
                    let _work = work::begin();
                    let how = if doomed.permanent {
                        shell::Disposal::Permanent
                    } else {
                        shell::Disposal::Recycle
                    };
                    let disposed = shell::dispose(&doomed.path, how, owner);
                    Message::Disposed(doomed, disposed)
                });
            }
            Message::Disposed(doomed, disposed) => {
                self.disposed(*doomed, disposed, context);
                self.finish_update(context);
            }
            Message::DismissNotice => {
                self.notice = None;
                self.finish_update(context);
            }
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
                self.finish_update(context);
            }
            Message::ToggleSettings => self.show_settings = !self.show_settings,
            Message::Escape => {
                if self.show_settings {
                    self.show_settings = false;
                } else if self.replacing() {
                    self.update(Message::CancelScan, context);
                } else if !self.filter.is_empty() {
                    self.filter.clear();
                    self.filter_run += 1;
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
            Message::Resized(size) => self.width = size.width,
            Message::SaveSettings => {
                if let Err(error) = self.save_now() {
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
            Message::SetCheckUpdates(check) => {
                self.settings.check_updates = check;
                self.save_soon(context);
            }
            Message::CheckUpdates => self.check_updates(true, true, context),
            Message::UpdatesChecked(asked, result) => {
                // Until an update is installed, every start offers it again.
                if matches!(result, Ok(None)) {
                    self.settings.last_check = process::now();
                    self.save_soon(context);
                }
                self.update_dismissed = false;
                self.update = match result {
                    Ok(Some(release)) => Update::Available(release),
                    Ok(None) => Update::Current,
                    Err(error) if asked => Update::Failed(error),
                    // Being offline is no news.
                    Err(_) => Update::Unknown,
                };
            }
            Message::DismissUpdate => self.update_dismissed = true,
            Message::ShowLicenses => {
                let folder = std::env::current_exe()
                    .ok()
                    .and_then(|program| Some(program.parent()?.join("licenses")));
                if let Some(folder) = folder
                    && let Err(error) = shell::open(&folder.to_string_lossy())
                {
                    self.fail("The licences could not be shown", error);
                }
            }
            Message::InstallUpdate => self.install_update(context),
            Message::UpdateDownloaded(Ok(installer)) => {
                self.installer = Some(*installer);
                self.finish_update(context);
            }
            Message::UpdateDownloaded(Err(error)) => self.update_failed(error),
            Message::TogglePane => {
                self.settings.show_pane = !self.settings.show_pane;
                self.save_soon(context);
            }
            Message::PaneGrab(info) => {
                if info.is_left_button_pressed && info.capture_succeeded == Some(true) {
                    self.pane_grab = Some((info.window_x, self.shown_pane_width()));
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

    fn save_now(&mut self) -> std::io::Result<()> {
        self.save = None;
        store::save(&self.settings.rebase(&self.stored, &store::load()))?;
        self.stored = self.settings.clone();
        Ok(())
    }

    /// The pane leaves room for the treemap when the window is narrow.
    pub(crate) fn shown_pane_width(&self) -> f64 {
        let room = self.width - 276.0;
        self.settings
            .pane_width
            .min(room.max(Settings::PANE_RANGE.0))
    }

    /// Whether the scanning page is shown.
    pub(crate) fn replacing(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| matches!(job.target, Target::Replace { .. }))
    }

    fn list_drives(&self, context: &ComponentContext<Self>) {
        context.spawn_background(|_| Message::DrivesListed(drives::list()));
    }

    fn restyle(&self) {
        self.map.set_style(style(&self.settings, self.dark));
    }

    // ---- scanning ----------------------------------------------------------------------------

    fn scan_path(&mut self, path: String, context: &ComponentContext<Self>) {
        self.show_settings = false;
        self.probe += 1;
        if self.job.is_none() {
            return self.start(path, Target::Replace { restore: None }, context);
        }
        // A mistake must not cost a scan that may have taken long already.
        let probe = self.probe;
        context.spawn_background(move |_| {
            let full = drives::normalize(&path);
            Message::Probed(probe, path, full)
        });
    }

    /// Scans a folder again that has changed during another scan.
    fn scan_changed(&mut self, context: &ComponentContext<Self>) {
        // Starting a scan clears what the user has yet to read.
        let notice = self.notice.take();
        while self.job.is_none()
            && let Some(document) = &self.document
            && let Some(path) = self.recheck.pop()
        {
            let node = {
                let tree = read(&document.tree);
                tree.find(&path).filter(|&node| tree.is_dir(node))
            };
            if let Some(node) = node {
                self.rescan(node, context);
            }
        }
        self.notice = self.notice.take().or(notice);
    }

    /// Rescans at the user's request, which outdates a path that is still being checked.
    fn rescan_now(&mut self, node: NodeId, context: &ComponentContext<Self>) {
        if self.job.is_none() {
            self.probe += 1;
        }
        self.rescan(node, context);
    }

    fn rescan(&mut self, node: NodeId, context: &ComponentContext<Self>) {
        let Some(document) = self.document.as_ref().filter(|_| self.job.is_none()) else {
            return;
        };
        let id = document.id;
        if node == NodeId::ROOT {
            let path = document.path.clone();
            let restore = Some(read(&document.tree).path(self.history.current()));
            self.start(path, Target::Replace { restore }, context);
        } else if read(&document.tree).has_flag(node, flags::REPARSE) {
            // What a link leads to is counted in its own place.
        } else if let Some(path) = self.exact_path(node) {
            self.start(path, Target::Folder { document: id, node }, context);
        }
    }

    fn start(&mut self, path: String, target: Target, context: &ComponentContext<Self>) {
        self.cancel_job();
        self.notice = None;
        let id = self.id();
        let progress = Arc::new(Progress::default());
        let expected = Arc::new(AtomicU64::new(0));
        let root = match &target {
            Target::Replace { .. } => None,
            Target::Folder { .. } => self.document.as_ref().map(|d| d.path.clone()),
        };
        self.job = Some(Job {
            id,
            path: path.clone(),
            progress: Arc::clone(&progress),
            started: Instant::now(),
            expected: Arc::clone(&expected),
            target,
        });
        let fast = self.settings.fast_scan;
        // Even looking at a path can take long when it is on a server that does not answer.
        context.spawn_background(move |_| {
            let (path, result) = match root {
                Some(root) => {
                    let result = scan::scan(&path, fast, &progress);
                    (path, result.map_err(|error| doubt(error, &root)))
                }
                None => match drives::normalize(&path) {
                    Some(path) => {
                        if drives::is_volume_root(&path)
                            && let Some((total, free)) = drives::usage(&path)
                        {
                            expected.store(total.saturating_sub(free), Ordering::Relaxed);
                        }
                        let result = scan::scan(&path, fast, &progress);
                        (path, result)
                    }
                    None => {
                        let error = std::io::Error::other(NOT_A_FOLDER);
                        (path, Err(ScanError::Root(error)))
                    }
                },
            };
            Message::Scanned(Box::new(Scanned {
                job: id,
                path,
                result,
            }))
        });
        self.tick = Some(context.set_timeout(TICK, Message::Tick));
    }

    fn cancel_job(&mut self) {
        self.gone.clear();
        if let Some(job) = self.job.take() {
            job.progress.cancel();
        }
    }

    fn scanned(&mut self, scanned: Scanned, context: &ComponentContext<Self>) {
        self.take_in(scanned, context);
        self.scan_changed(context);
    }

    fn take_in(&mut self, scanned: Scanned, context: &ComponentContext<Self>) {
        let Some(job) = self.job.take_if(|job| job.id == scanned.job) else {
            return;
        };
        self.tick = None;
        let gone = std::mem::take(&mut self.gone);
        let forget = |tree: &mut Tree| {
            for path in &gone {
                if let Some(node) = tree.find(path) {
                    tree.remove(node);
                }
            }
        };
        let mut outcome = match (scanned.result, &job.target) {
            (Ok(outcome), _) => outcome,
            (Err(ScanError::Cancelled), _) => return,
            (Err(ScanError::Root(error)), &Target::Folder { document, node })
                if error.kind() == std::io::ErrorKind::NotFound =>
            {
                // The folder was deleted elsewhere since the last scan.
                if let Some(current) = self.document.as_ref().filter(|d| d.id == document) {
                    write(&current.tree).remove(node);
                    self.edited(context);
                }
                return;
            }
            (Err(error), _) => {
                let title = format!("{} could not be scanned", scanned.path);
                return self.fail(&title, error.to_string());
            }
        };
        match job.target {
            Target::Folder { document, node } => {
                let current = self.document.as_ref().filter(|d| d.id == document);
                let Some(tree) = current.map(|document| Arc::clone(&document.tree)) else {
                    return;
                };
                if read(&tree).is_removed(node) {
                    return;
                }
                self.graft(&mut write(&tree), node, &outcome.tree);
                forget(&mut write(&tree));
                self.edited(context);
            }
            Target::Replace { restore } => {
                self.settings.remember(&scanned.path);
                self.save_soon(context);
                outcome.tree.forget_ids();
                forget(&mut outcome.tree);
                let id = self.id();
                let document = Document::new(id, scanned.path, outcome);
                if document.denied > 0 {
                    // Rights on this PC change nothing about what a server permits.
                    let elevate = !self.elevated && !document.remote;
                    self.notice = Some(Notice {
                        severity: InfoBarSeverity::Informational,
                        title: plural(
                            document.denied,
                            "folder could not be read",
                            "folders could not be read",
                        ),
                        message: if elevate {
                            "Restart as administrator to include them."
                        } else {
                            "Windows does not allow access to them, so their size is missing."
                        }
                        .into(),
                        action: elevate.then_some(NoticeAction::Elevate),
                    });
                }
                self.map.set_tree(Some(Arc::clone(&document.tree)));
                self.numbering += 1;
                self.gist_of = None;
                self.history = History::default();
                self.selected = None;
                self.hover = None;
                self.matches = None;
                self.largest = Rc::default();
                self.types = Rc::default();
                if let Some(node) = restore.and_then(|path| read(&document.tree).find(&path)) {
                    self.history.go(node);
                }
                self.document = Some(document);
                self.show_view();
                self.analyze(context);
            }
        }
    }

    /// Replaces the contents of a folder, staying at the same places within.
    fn graft(&mut self, tree: &mut Tree, folder: NodeId, contents: &Tree) {
        let trail = self.history.trail(tree, folder, self.selected);
        tree.graft(folder, contents);
        self.history.follow(&trail, tree);
        self.selected = self.selected.and_then(|node| trail.find(tree, node));
    }

    fn close_document(&mut self) {
        self.document = None;
        self.numbering += 1;
        self.recheck.clear();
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
            MapEvent::Step(node) => {
                self.select(Some(node));
                self.announce(node);
            }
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

    /// Tells screen readers about a selection that moved without the focus moving.
    fn announce(&self, node: NodeId) {
        if let Some(document) = &self.document {
            let tree = read(&document.tree);
            let size = format::bytes(tree.size(node, self.settings.metric));
            let text = format!("{}, {size}", tree.name(node));
            let notification = AutomationNotification::new(text).activity_id("selection");
            // Any element with an automation peer will do; the treemap has none.
            _ = self.filter_box.request_notification(notification);
        }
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
        let known = self.gist_of;
        context.spawn_background(move |_| {
            let tree = read(&tree);
            let gist_of = (tree.revision(), metric);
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
                gist: (known != Some(gist_of)).then(|| Gist::compute(&tree, metric)),
                gist_of,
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
        if let Some(gist) = analysis.gist {
            self.gist_of = Some(analysis.gist_of);
            self.map.set_gist(gist);
        }
    }

    /// Refreshes everything derived from the tree after it changed in place.
    fn edited(&mut self, context: &ComponentContext<Self>) {
        let Some(document) = &self.document else {
            return;
        };
        if document.volume.is_some() {
            let (id, path) = (document.id, document.path.clone());
            context.spawn_background(move |_| Message::Usage(id, drives::usage(&path)));
        }
        let tree = Arc::clone(&document.tree);
        {
            // Finds the closest enclosing folder that is left, so it needs the old numbers.
            let tree = read(&tree);
            self.history.prune(&tree);
            if self.selected.is_some_and(|node| tree.is_removed(node)) {
                self.selected = None;
            }
        }
        let remap = write(&tree).compact();
        if let Some(remap) = remap {
            self.renumber(&remap);
        }
        self.hover = None;
        self.map.set_selected(self.selected);
        self.show_view();
        self.analyze(context);
    }

    /// Follows the tree after it has renumbered its nodes.
    fn renumber(&mut self, remap: &Remap) {
        let list = |nodes: &[NodeId]| nodes.iter().filter_map(|&node| remap.get(node)).collect();
        self.numbering += 1;
        self.history.remap(remap);
        self.selected = self.selected.and_then(|node| remap.get(node));
        self.hover = None;
        self.contents = Rc::new(list(&self.contents));
        self.largest = Rc::new(list(&self.largest));
        self.matches = None;
        self.lists_revision += 1;
        if let Some(job) = &mut self.job
            && let Target::Folder { node, .. } = &mut job.target
        {
            // Without a counterpart, its folder is gone, and so is the reason for the scan.
            match remap.get(*node) {
                Some(new) => *node = new,
                None => self.cancel_job(),
            }
        }
        self.map.renumbered(self.history.current());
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
            Action::CopyPath => {
                let path = path.clone();
                context
                    .run_window(move |window| Message::Copy(path, window.as_raw() as isize))
                    .then_some(())
                    .ok_or_else(|| "The window is not available.".into())
            }
            Action::Properties => shell::properties(&path),
            Action::Rescan => {
                self.rescan_now(node, context);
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
        let tree = read(&document.tree);
        let size = format::bytes(tree.size(node, self.settings.metric));
        let doomed = Box::new(Doomed {
            document: document.id,
            name: tree.name(node).to_owned(),
            summary: if tree.is_dir(node) {
                format!("{size} in {}", describe_kind(&tree, node))
            } else {
                size
            },
            path,
            permanent,
        });
        context.spawn_background(move |_| {
            let reason = shell::protection(&doomed.path);
            Message::Vetted(doomed, reason)
        });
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
        disposed: shell::Disposed,
        context: &ComponentContext<Self>,
    ) {
        self.busy = None;
        // The item may have a new number by now, or be in a newer scan of the same place.
        let node = self
            .document
            .as_ref()
            .and_then(|document| read(&document.tree).find(&doomed.path));
        // The button that had it is gone along with the selection.
        self.map.focus();
        let gone = disposed.left == shell::Left::Nothing;
        match disposed.left {
            shell::Left::Nothing => {
                if self.job.is_some() {
                    self.gone.push(doomed.path);
                }
                if let (Some(node), Some(document)) = (node, &self.document) {
                    let whole_drive = document.volume.is_some();
                    write(&document.tree).remove(node);
                    self.edited(context);
                    // Recycled files still occupy the drive, so show where they went.
                    if disposed.problem.is_none() && !doomed.permanent && whole_drive {
                        self.scan_bin(context);
                    }
                }
            }
            shell::Left::Unsure => {
                // A running scan may have listed what was deleted since.
                if self.job.is_some() || node.is_some() {
                    self.recheck.push(doomed.path);
                    self.scan_changed(context);
                }
            }
            shell::Left::Everything => {}
        }
        if let Some(problem) = disposed.problem {
            let title = if gone {
                format!("{} is gone", doomed.name)
            } else {
                format!("{} was not deleted", doomed.name)
            };
            self.fail(&title, problem);
        }
    }

    fn scan_bin(&mut self, context: &ComponentContext<Self>) {
        let Some(document) = &self.document else {
            return;
        };
        if self.bin != BinScan::Idle {
            self.bin = BinScan::Outdated;
            return;
        }
        self.bin = BinScan::Running;
        let (id, path) = (document.id, format!("{}{RECYCLE_BIN}", document.path));
        context.spawn_background(move |_| {
            let outcome = scan::scan(&path, false, &Progress::default()).ok();
            Message::BinScanned(id, outcome.map(Box::new))
        });
    }

    fn bin_scanned(
        &mut self,
        document: u64,
        outcome: Option<Box<scan::Outcome>>,
        context: &ComponentContext<Self>,
    ) {
        let outdated = std::mem::take(&mut self.bin) == BinScan::Outdated;
        if outdated {
            return self.scan_bin(context);
        }
        let current = self.document.as_ref().filter(|d| d.id == document);
        let (Some(current), Some(outcome)) = (current, outcome) else {
            return;
        };
        let tree = Arc::clone(&current.tree);
        let path = format!("{}{RECYCLE_BIN}", current.path);
        let known = read(&tree).find(&path);
        if known.is_none() {
            // Windows creates the folder when it is first needed.
            let attributes = flags::DIR | flags::HIDDEN | flags::SYSTEM;
            let remap = write(&tree).insert_folder(NodeId::ROOT, RECYCLE_BIN, attributes);
            self.renumber(&remap);
        }
        let Some(bin) = read(&tree).find(&path) else {
            return;
        };
        self.graft(&mut write(&tree), bin, &outcome.tree);
        self.edited(context);
    }

    /// Clears away earlier updates and, if `due`, looks for a new one.
    fn check_updates(&mut self, asked: bool, due: bool, context: &ComponentContext<Self>) {
        if matches!(self.update, Update::Checking | Update::Downloading(_)) {
            return;
        }
        if due {
            self.update = Update::Checking;
        }
        context.spawn_background(move |_| {
            update::clean();
            if due {
                Message::UpdatesChecked(asked, update::check())
            } else {
                Message::Tick
            }
        });
    }

    fn install_update(&mut self, context: &ComponentContext<Self>) {
        let Update::Available(release) = &self.update else {
            return;
        };
        let Some(setup) = release.setup.clone() else {
            if let Err(error) = shell::browse(&release.page) {
                self.fail("The download page could not be opened", error);
            }
            return;
        };
        self.update = Update::Downloading(release.clone());
        self.notice = None;
        context.spawn_background(move |_| {
            Message::UpdateDownloaded(update::download(&setup).map(Box::new))
        });
    }

    fn update_failed(&mut self, error: String) {
        if let Update::Downloading(release) = &self.update {
            self.update = Update::Available(release.clone());
        }
        self.fail("The update could not be installed", error);
    }

    /// Closes the window to install a downloaded update, but not while something runs in it, and
    /// not before the user has seen what went wrong.
    fn finish_update(&mut self, context: &ComponentContext<Self>) {
        let failed = self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.severity == InfoBarSeverity::Error);
        if self.busy.is_some() || self.doomed.is_some() || failed {
            return;
        }
        let Some(installer) = self.installer.take() else {
            return;
        };
        if let Err(error) = self.save_now() {
            return self.update_failed(error.to_string());
        }
        update::install_at_exit(installer);
        _ = context.close_window();
    }

    fn elevate(&mut self, context: &ComponentContext<Self>) {
        if self.busy.is_some() {
            return;
        }
        if matches!(self.update, Update::Downloading(_)) {
            return self.inform(
                "SpaceViewer is being updated",
                "It opens again by itself. You can restart it as administrator after that.",
            );
        }
        // Drive letters of network shares do not exist for the administrator.
        let document = self.document.as_ref().filter(|document| !document.remote);
        let path = document.map(|document| document.path.clone());
        if let Err(error) = self.save_now() {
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
            let _work = work::begin();
            // A copy, so that a slow disk does not keep the tree locked.
            let tree = read(&tree).clone();
            Message::Exported(
                write_csv(&tree, view, &path)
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
        let expected = job.expected.load(Ordering::Relaxed);
        if expected == 0 {
            return None;
        }
        let found = job.progress.bytes.load(Ordering::Relaxed);
        Some((found as f64 / expected as f64).min(0.99))
    }
}

impl Drop for SpaceViewer {
    fn drop(&mut self) {
        if self.save.take().is_some() {
            _ = self.save_now();
        }
    }
}

/// A folder that cannot be found because its whole drive or server is gone was not deleted.
fn doubt(error: ScanError, root: &str) -> ScanError {
    match error {
        ScanError::Root(error)
            if error.kind() == std::io::ErrorKind::NotFound && std::fs::metadata(root).is_err() =>
        {
            ScanError::Root(std::io::Error::other(error.to_string()))
        }
        other => other,
    }
}

/// Leaves either the complete file or what was there before.
fn write_csv(tree: &Tree, view: NodeId, path: &Path) -> std::io::Result<()> {
    // A name that is free, so that no other file is overwritten.
    let mut attempt = 0;
    let (temporary, file) = loop {
        let temporary = path.with_added_extension(format!("{}-{attempt}.tmp", std::process::id()));
        match std::fs::File::create_new(&temporary) {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && attempt < 100 => {
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    };
    let write = || {
        let mut file = std::io::BufWriter::new(file);
        export::csv(tree, view, &mut file)?;
        file.into_inner()?.sync_all()?;
        std::fs::rename(&temporary, path)
    };
    let result = write();
    if result.is_err() {
        _ = std::fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_leaves_other_files_alone() {
        let folder = std::env::temp_dir().join(format!("spaceviewer-csv-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let target = folder.join("report.csv");
        let others = [
            folder.join("report.csv.tmp"),
            folder.join(format!("report.csv.{}-0.tmp", std::process::id())),
        ];
        for other in &others {
            std::fs::write(other, "not ours").unwrap();
        }
        std::fs::write(&target, "old").unwrap();
        let tree = Tree::from_batches(r"C:\Folder", flags::DIR, Vec::new());
        write_csv(&tree, NodeId::ROOT, &target).unwrap();

        assert!(
            std::fs::read_to_string(&target)
                .unwrap()
                .contains(r"C:\Folder")
        );
        for other in &others {
            assert_eq!(std::fs::read_to_string(other).unwrap(), "not ours");
        }
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 3);
        // A folder cannot be replaced by the file, and nothing may be left behind.
        let blocked = folder.join("blocked.csv");
        std::fs::create_dir(&blocked).unwrap();
        assert!(write_csv(&tree, NodeId::ROOT, &blocked).is_err());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 4);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}

//! GPUI 0.2.2 desktop frontend. All filesystem-affecting actions are requests
//! to the shared backend; the UI never opens/creates/extracts archive files.
use crate::commands::{Command, CommandState, MenuGroup};
use crate::layout::{
    browser_navigation, preview_lines, preview_width, BrowserLayout, BrowserNavigation,
    PreviewPlacement, PreviewPreference,
};
use crate::search::SearchEditor;
use crate::system_appearance::{StudioPalette, SystemAppearance};
#[cfg(any(target_os = "macos", target_os = "windows"))]
#[path = "archive_picker.rs"]
mod archive_picker;
#[cfg(target_os = "macos")]
#[path = "mac_native_chrome.rs"]
mod mac_native_chrome;
#[path = "marquee.rs"]
mod marquee;
#[path = "marquee_integration.rs"]
mod marquee_integration;
#[path = "studio_pages.rs"]
mod studio_pages;
#[path = "studio_shell.rs"]
mod studio_shell;
use crate::*;
use gpui::{
    canvas, div, fill, point, prelude::*, px, relative, rgb, size, uniform_list, App, Application,
    Bounds, ClickEvent, ContentMask, Context, Div, ElementInputHandler, EntityInputHandler,
    ExternalPaths, FocusHandle, KeyBinding, KeyDownEvent, Menu, MenuItem, MouseButton,
    MouseDownEvent, OsAction, PathPromptOptions, Pixels, Point, ScrollHandle, ScrollStrategy,
    ShapedLine, SharedString, Stateful, TextRun, UTF16Selection, UnderlineStyle,
    UniformListScrollHandle, Window, WindowBounds, WindowOptions,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};
use studio_pages::StudioPagesState;
use studio_shell::{StudioPage, StudioSheet, StudioState, StudioView};

gpui::actions!(
    quark,
    [
        OpenArchive,
        CreateArchive,
        CreateArchiveFolder,
        CreateArchiveFast,
        CreateArchiveFolderFast,
        CreateArchiveExperimentalFast,
        CreateArchiveFolderExperimentalFast,
        CreateArchiveStore,
        CreateArchiveFolderStore,
        CreateArchiveMixed,
        FindArchive,
        CutSearch,
        CopySearch,
        PasteSearch,
        SelectSearch,
        CancelOperation,
        CloseArchive,
        CloseWindow,
        QuitQuark,
        MinimizeWindow,
        ZoomWindow
    ]
);

fn menu_item(command: Command) -> MenuItem {
    let label = command.label();
    match command {
        Command::Open => MenuItem::action(label, OpenArchive),
        Command::Create => MenuItem::action(label, CreateArchive),
        Command::CreateFolder => MenuItem::action(label, CreateArchiveFolder),
        Command::CreateFast => MenuItem::action(label, CreateArchiveFast),
        Command::CreateFolderFast => MenuItem::action(label, CreateArchiveFolderFast),
        Command::CreateExperimentalFast => MenuItem::action(label, CreateArchiveExperimentalFast),
        Command::CreateFolderExperimentalFast => {
            MenuItem::action(label, CreateArchiveFolderExperimentalFast)
        }
        Command::CreateStore => MenuItem::action(label, CreateArchiveStore),
        Command::CreateFolderStore => MenuItem::action(label, CreateArchiveFolderStore),
        Command::CreateMixed => MenuItem::action(label, CreateArchiveMixed),
        Command::Find => MenuItem::action(label, FindArchive),
        Command::Cut => MenuItem::os_action(label, CutSearch, OsAction::Cut),
        Command::Copy => MenuItem::os_action(label, CopySearch, OsAction::Copy),
        Command::Paste => MenuItem::os_action(label, PasteSearch, OsAction::Paste),
        Command::SelectAll => MenuItem::os_action(label, SelectSearch, OsAction::SelectAll),
        Command::Cancel => MenuItem::action(label, CancelOperation),
        Command::CloseArchive => MenuItem::action(label, CloseArchive),
        Command::Close => MenuItem::action(label, CloseWindow),
        Command::Quit => MenuItem::action(label, QuitQuark),
        Command::Minimize => MenuItem::action(label, MinimizeWindow),
        Command::Zoom => MenuItem::action(label, ZoomWindow),
    }
}

fn register_menus(cx: &mut App) {
    let primary = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    cx.bind_keys([
        KeyBinding::new(&format!("{primary}-o"), OpenArchive, None),
        KeyBinding::new(&format!("{primary}-n"), CreateArchive, None),
        KeyBinding::new(&format!("{primary}-f"), FindArchive, None),
        KeyBinding::new(&format!("{primary}-x"), CutSearch, None),
        KeyBinding::new(&format!("{primary}-c"), CopySearch, None),
        KeyBinding::new(&format!("{primary}-v"), PasteSearch, None),
        KeyBinding::new(&format!("{primary}-a"), SelectSearch, None),
        KeyBinding::new(&format!("{primary}-w"), CloseWindow, None),
    ]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-q", QuitQuark, None),
            KeyBinding::new("cmd-m", MinimizeWindow, None),
        ]);
    }
    cx.set_menus(
        MenuGroup::ALL
            .into_iter()
            .map(|group| Menu {
                name: group.label().into(),
                items: group.commands().iter().copied().map(menu_item).collect(),
            })
            .collect(),
    );
}

type OpenQueue = Rc<RefCell<VecDeque<Result<PathBuf, UiError>>>>;

/// Run the real desktop shell with the application's actual backend.
pub fn run(backend: Arc<dyn Backend>) -> Result<(), UiError> {
    run_inner(backend, false)
}

/// Standalone development probe is clearly labelled and deliberately cannot
/// simulate archive operations. Do not package it as the product.
pub fn run_probe(backend: Arc<dyn Backend>) -> Result<(), UiError> {
    run_inner(backend, true)
}

fn local_file_url(value: &str) -> Result<PathBuf, UiError> {
    let invalid = || {
        UiError::new(
            ErrorKind::Invalid,
            crate::i18n::source(crate::i18n::Key::K001),
        )
    };
    let url = url::Url::parse(value).map_err(|_| invalid())?;
    if url.scheme() != "file"
        || url.username() != ""
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.host_str(), None | Some("localhost"))
    {
        return Err(invalid());
    }
    let path = url.to_file_path().map_err(|_| invalid())?;
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(invalid());
    }
    Ok(path)
}

fn run_inner(backend: Arc<dyn Backend>, probe: bool) -> Result<(), UiError> {
    crate::i18n::init_from_os();
    let args: Vec<_> = std::env::args_os()
        .skip(1)
        .take(INPUT_SIZE_PATH_LIMIT + 3)
        .collect();
    // Preserve the established literal --open compatibility route; new shell
    // verbs require the reviewed absolute input/size limits.
    let initial = if args.first().is_none_or(|arg| arg == "--open") {
        startup_path(args)?.map(StartupAction::Open)
    } else {
        startup_action(args)?
    };
    let queue: OpenQueue = Rc::new(RefCell::new(VecDeque::new()));
    let shell = match initial {
        Some(StartupAction::Open(path)) => {
            queue.borrow_mut().push_back(Ok(path));
            None
        }
        action => action,
    };
    if probe && shell.is_some() {
        return Err(UiError::new(
            ErrorKind::Unsupported,
            crate::i18n::source(crate::i18n::Key::K002),
        ));
    }
    let compact = shell.is_some();

    let app = Application::new().with_assets(crate::studio_icons::StudioIcons);
    {
        let queue = queue.clone();
        app.on_open_urls(move |urls| {
            // One open transition at a time. Never silently discard additional files.
            let event = if urls.len() == 1 {
                local_file_url(&urls[0])
            } else {
                Err(UiError::new(
                    ErrorKind::Invalid,
                    crate::i18n::source(crate::i18n::Key::K003),
                ))
            };
            queue.borrow_mut().push_back(event);
        });
    }
    let startup_error = Rc::new(RefCell::new(None));
    let startup_result = startup_error.clone();
    app.run(move |cx: &mut App| {
        register_menus(cx);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let (display_width, display_height) = cx
            .primary_display()
            .map(|display| {
                let bounds = display.bounds();
                (f32::from(bounds.size.width), f32::from(bounds.size.height))
            })
            .unwrap_or((1920., 1243.));
        let (width, height, min_width, min_height) = if compact {
            (
                520f32.min((display_width - 48.).max(1.)),
                400f32.min((display_height - 48.).max(1.)),
                420f32.min((display_width - 48.).max(1.)),
                320f32.min((display_height - 48.).max(1.)),
            )
        } else {
            studio_shell::window_geometry(display_width, display_height)
        };
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(min_width), px(min_height))),
                titlebar: if cfg!(target_os = "macos") {
                    Some(gpui::TitlebarOptions {
                        title: Some("Quark".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(
                            px(studio_shell::TRAFFIC_LIGHT_ORIGIN),
                            px(studio_shell::TRAFFIC_LIGHT_ORIGIN),
                        )),
                    })
                } else {
                    // Windows retains native caption controls.
                    WindowOptions::default().titlebar
                },
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title(if probe {
                    crate::i18n::tr(crate::i18n::Key::K004)
                } else {
                    "Quark"
                });
                cx.new(|cx| Desktop::new(backend, queue, probe, shell, window, cx))
            },
        );
        if let Err(error) = result {
            let message = format!("Quark window could not be opened: {error}");
            eprintln!("{message}");
            *startup_result.borrow_mut() = Some(UiError::new(ErrorKind::Internal, message));
            cx.quit();
            return;
        }
        cx.activate(true);
    });
    let error = startup_error.borrow_mut().take();
    error.map_or(Ok(()), Err)
}

struct SearchLayout {
    line: ShapedLine,
    bounds: Bounds<Pixels>,
    origin: Point<Pixels>,
    placeholder: bool,
}

impl SearchLayout {
    fn index_for_point(&self, position: Point<Pixels>) -> usize {
        if self.placeholder {
            0
        } else {
            self.line.closest_index_for_x(position.x - self.origin.x)
        }
    }

    fn x_for_index(&self, index: usize) -> Pixels {
        let x = if self.placeholder {
            self.origin.x
        } else {
            self.origin.x + self.line.x_for_index(index)
        };
        x.max(self.bounds.left()).min(self.bounds.right())
    }
}

// Pure bounded CPU preparation, executed with the backend on the background
// executor. Native GPU registration/render remains on the UI thread.
enum PreparedPreview {
    Text {
        session: SessionId,
        entry: EntryId,
        auto: Vec<String>,
        hex: Vec<String>,
        auto_width: f32,
        hex_width: f32,
    },
    Image {
        session: SessionId,
        entry: EntryId,
        frame: Arc<gpui::RenderImage>,
    },
}

impl PreparedPreview {
    fn from_response(response: &Response) -> Option<Self> {
        match response {
            Response::Preview(p) | Response::AdditionalPreview { preview: p, .. }
                if p.bytes.len() <= PREVIEW_LIMIT =>
            {
                let auto = preview_lines(&render_preview(&p.bytes));
                let hex = preview_lines(&crate::render_hex_preview(&p.bytes));
                let auto_width = preview_width(&auto, 0.);
                let hex_width = preview_width(&hex, 0.);
                Some(Self::Text {
                    session: p.session,
                    entry: p.entry,
                    auto,
                    hex,
                    auto_width,
                    hex_width,
                })
            }
            Response::ImagePreview(image) => {
                let length = u64::from(image.width)
                    .checked_mul(u64::from(image.height))?
                    .checked_mul(4)
                    .and_then(|n| usize::try_from(n).ok())?;
                if length > IMAGE_RGBA_LIMIT
                    || image.pixels_rgba.len() != length
                    || image.width == 0
                    || image.height == 0
                    || image.width > IMAGE_DIMENSION_LIMIT
                    || image.height > IMAGE_DIMENSION_LIMIT
                {
                    return None;
                }
                let mut bgra = image.pixels_rgba.to_vec();
                for pixel in bgra.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                let buffer = image::RgbaImage::from_raw(image.width, image.height, bgra)?;
                let frame = Arc::new(gpui::RenderImage::new(vec![image::Frame::new(buffer)]));
                Some(Self::Image {
                    session: image.session,
                    entry: image.entry,
                    frame,
                })
            }
            _ => None,
        }
    }
}

struct Desktop {
    backend: Arc<dyn Backend>,
    model: UiModel,
    queue: OpenQueue,
    query: SearchEditor,
    search_layout: Option<SearchLayout>,
    search_scroll: Pixels,
    search_focus: FocusHandle,
    browser_focus: FocusHandle,
    breadcrumb_focus: Vec<(FolderId, FocusHandle)>,
    breadcrumb_session: Option<SessionId>,
    breadcrumb_scroll: ScrollHandle,
    last_focused_crumb: Option<usize>,
    cursor: usize,
    row_scroll: UniformListScrollHandle,
    grid_scroll: ScrollHandle,
    grid_layout: ScrollHandle,
    grid_scroll_pending: Rc<std::cell::Cell<Option<usize>>>,
    marquee: Option<marquee_integration::MarqueeGesture>,
    marquee_epoch: u64,
    marquee_layout: [u32; 2],
    search_visible: bool,
    dialog: bool,
    extraction_preset: ExtractionPreset,
    close_blocked: bool,
    menu_group: Option<MenuGroup>,
    probe: bool,
    preview_lines: Vec<String>,
    preview_alt_lines: Vec<String>,
    preview_line_width: f32,
    preview_alt_width: f32,
    preview_hex: bool,
    preview_horizontal: ScrollHandle,
    preview_vertical: UniformListScrollHandle,
    last_progress: Option<(JobId, Progress)>,
    progress_tracker: crate::operation_progress::Tracker,
    compact_progress: bool,
    compact_title: String,
    shell_startup: Option<StartupAction>,
    shell_extract: Option<(JobId, PathBuf)>,
    appearance: SystemAppearance,
    #[cfg(target_os = "macos")]
    native_chrome: Rc<RefCell<mac_native_chrome::MacChrome>>,
    studio: StudioState,
    pages: StudioPagesState,
    render_image: Option<(SessionId, EntryId, Arc<gpui::RenderImage>)>,
    sheet_focus: FocusHandle,
    sheet_return_focus: Option<FocusHandle>,
}

impl Desktop {
    fn new(
        backend: Arc<dyn Backend>,
        queue: OpenQueue,
        probe: bool,
        shell_startup: Option<StartupAction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Weak entity polling refreshes progress at 10 Hz, not on each output
        // chunk; it also receives platform Open With events on the UI thread.
        let entity = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            entity
                .update(cx, |view, cx| {
                    if view.command_state(false).allows(Command::Close) {
                        true
                    } else {
                        // A request to close is not permission to cancel a write.
                        // Explicit Cancel remains available, and close can be retried.
                        view.close_blocked = true;
                        cx.notify();
                        false
                    }
                })
                .unwrap_or(true)
        });
        let timer = cx.background_executor().clone();
        cx.spawn(async move |this, cx| loop {
            timer.timer(Duration::from_millis(100)).await;
            if this.update(cx, |view, cx| view.tick(cx)).is_err() {
                break;
            }
        })
        .detach();
        let appearance = SystemAppearance::from_window(window);
        crate::system_appearance::observe(window, cx, |view, window, cx| {
            if view.appearance.refresh(window) {
                cx.notify();
            }
        })
        .detach();
        let browser_focus = cx.focus_handle().tab_index(0).tab_stop(true);
        window.focus(&browser_focus);
        cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.cancel_marquee(cx);
            }
        })
        .detach();
        cx.on_focus_out(&browser_focus, window, |view, _, _, cx| {
            view.cancel_marquee(cx)
        })
        .detach();
        let catalog = backend.format_catalog();
        Self {
            backend,
            model: UiModel::with_catalog(catalog),
            queue,
            query: SearchEditor::default(),
            search_layout: None,
            search_scroll: px(0.),
            search_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            browser_focus,
            breadcrumb_focus: Vec::new(),
            breadcrumb_session: None,
            breadcrumb_scroll: ScrollHandle::new(),
            last_focused_crumb: None,
            cursor: 0,
            row_scroll: UniformListScrollHandle::new(),
            grid_scroll: ScrollHandle::new(),
            grid_layout: ScrollHandle::new(),
            grid_scroll_pending: Rc::new(std::cell::Cell::new(None)),
            marquee: None,
            marquee_epoch: 0,
            marquee_layout: [0; 2],
            search_visible: false,
            dialog: false,
            extraction_preset: ExtractionPreset::default(),
            close_blocked: false,
            menu_group: None,
            probe,
            preview_lines: Vec::new(),
            preview_alt_lines: Vec::new(),
            preview_line_width: 0.,
            preview_alt_width: 0.,
            preview_hex: false,
            preview_horizontal: ScrollHandle::new(),
            preview_vertical: UniformListScrollHandle::new(),
            last_progress: None,
            progress_tracker: crate::operation_progress::Tracker::default(),
            compact_progress: shell_startup.is_some(),
            compact_title: String::new(),
            shell_startup,
            shell_extract: None,
            appearance,
            #[cfg(target_os = "macos")]
            native_chrome: Rc::new(RefCell::new(mac_native_chrome::MacChrome::default())),
            studio: StudioState::default(),
            pages: StudioPagesState::default(),
            render_image: None,
            sheet_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            sheet_return_focus: None,
        }
    }

    fn command_state(&self, search_focused: bool) -> CommandState {
        CommandState {
            probe: self.probe,
            dialog: self.dialog || self.studio.sheet.is_some(),
            writing: self.model.is_busy(JobClass::Write),
            opening: self.model.is_opening(),
            archive: self.model.session().is_some(),
            archive_visible: self.studio.page == StudioPage::Archive,
            pending_write: !self.model.pending_operations().is_empty(),
            search_visible: self.search_visible
                && matches!(
                    self.studio.page,
                    StudioPage::Archive
                        | StudioPage::Open
                        | StudioPage::Recent
                        | StudioPage::History
                ),
            search_focused,
            search_has_text: !self.query.text().is_empty(),
            search_has_selection: !self.query.selection().is_empty(),
            cancellable: [JobClass::Write, JobClass::Browse, JobClass::Preview]
                .into_iter()
                .any(|class| self.model.is_busy(class)),
        }
    }

    fn run_command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        // Recheck on dispatch, even if a previously rendered menu item was enabled.
        if !self
            .command_state(self.search_focus.is_focused(window))
            .allows(command)
        {
            if matches!(command, Command::Close | Command::Quit) {
                self.close_blocked = true;
                cx.notify();
            }
            return;
        }
        match command {
            Command::Open => self.open_dialog(cx),
            Command::Create
            | Command::CreateFast
            | Command::CreateExperimentalFast
            | Command::CreateStore => self.create_dialog(command, cx),
            Command::CreateFolder
            | Command::CreateFolderFast
            | Command::CreateFolderExperimentalFast
            | Command::CreateFolderStore => self.create_folder_dialog(command, cx),
            Command::CreateMixed => self.create_mixed_dialog(cx),
            Command::Find => {
                self.studio.search_expanded = true;
                window.focus(&self.search_focus);
                cx.notify();
            }
            Command::Cut | Command::Copy => {
                let selected = self.query.selected_text().to_owned();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(selected));
                if command == Command::Cut {
                    self.query.insert("");
                }
            }
            Command::Paste => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.query.insert(&text);
                }
            }
            Command::SelectAll => self.query.select_all(),
            Command::Cancel => {
                if let Some(job) = self.model.job(JobClass::Write) {
                    self.pages.capture_cancel(job.id);
                    self.studio.sheet = Some(StudioSheet::Cancel);
                } else {
                    for class in [JobClass::Browse, JobClass::Preview] {
                        self.model.cancel(class);
                    }
                }
            }
            Command::CloseArchive => {
                if let Some(session) = self.model.session() {
                    self.start(Request::Close { session }, cx);
                }
            }
            Command::Close | Command::Quit => {
                window.remove_window();
                return;
            }
            Command::Minimize => window.minimize_window(),
            Command::Zoom => window.zoom_window(),
        }
        cx.notify();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if let Some(action) = self.shell_startup.take() {
            match action {
                StartupAction::ExtractToFolder(path) => {
                    if let Some(parent) = path
                        .parent()
                        .filter(|p| p.is_absolute())
                        .map(Path::to_path_buf)
                    {
                        match self.model.start(Request::Open { path }) {
                            Ok(job) => {
                                self.shell_extract = Some((job.id, parent));
                                self.dispatch_job(job, cx);
                            }
                            Err(error) => self.error(error, cx),
                        }
                    } else {
                        self.error(
                            UiError::new(
                                ErrorKind::Invalid,
                                crate::i18n::source(crate::i18n::Key::K006),
                            ),
                            cx,
                        );
                    }
                }
                StartupAction::Compress(inputs) => {
                    // The invoked shell action authorizes a save dialog, not
                    // guessing a file or replacing an existing destination.
                    self.dialog = true;
                    self.create_output_dialog(inputs, CreatePreset::Standard, cx);
                }
                StartupAction::Open(path) => self.start(Request::Open { path }, cx),
            }
        }
        if self.close_blocked && self.command_state(false).allows(Command::Close) {
            self.close_blocked = false;
            cx.notify();
        }
        if let Some(job) = self.model.job(JobClass::Write).or_else(|| {
            self.compact_progress
                .then(|| self.model.job(JobClass::Browse))
                .flatten()
        }) {
            self.progress_tracker.observe(
                job.id,
                job.started_instant(),
                std::time::Instant::now(),
                &job.control.progress(),
                job.control.pause_requested(),
                job.control.is_cancelled(),
            );
            if self.compact_progress || self.studio.page == StudioPage::Operations {
                cx.notify();
            }
        } else {
            self.progress_tracker.clear();
        }
        let progress = self
            .model
            .job(JobClass::Write)
            .or_else(|| self.model.job(JobClass::Browse))
            .map(|job| (job.id, job.control.progress()));
        if progress != self.last_progress {
            self.last_progress = progress;
            cx.notify();
        }

        let event = self.queue.borrow_mut().pop_front();
        if let Some(event) = event {
            match event {
                Ok(path) if self.command_state(false).allows(Command::Open) => {
                    self.start(Request::Open { path }, cx);
                }
                Ok(_) => self.error(
                    UiError::new(
                        ErrorKind::Invalid,
                        crate::i18n::source(crate::i18n::Key::K007),
                    ),
                    cx,
                ),
                Err(error) => self.error(error, cx),
            }
        }
    }

    fn error(&mut self, error: UiError, cx: &mut Context<Self>) {
        self.model.notice = Some(Notice::Error(error));
        self.show_read_error();
        cx.notify();
    }

    fn show_read_error(&mut self) {
        if matches!(self.model.notice, Some(Notice::Error(_)))
            && self.studio.sheet.is_none()
            && !self.model.is_busy(JobClass::Write)
            && !self.dialog
        {
            self.pages.reset_context();
            self.studio.sheet = Some(StudioSheet::Result);
        }
    }

    fn start(&mut self, request: Request, cx: &mut Context<Self>) {
        self.cancel_marquee(cx);
        if self.probe {
            self.error(
                UiError::new(
                    ErrorKind::Unsupported,
                    crate::i18n::source(crate::i18n::Key::K008),
                ),
                cx,
            );
            return;
        }
        match self.model.start(request) {
            Err(error) => self.error(error, cx),
            Ok(job) => self.dispatch_job(job, cx),
        }
    }

    fn dispatch_job(&mut self, job: Job, cx: &mut Context<Self>) {
        let request = job.request.clone();
        if matches!(
            &request,
            Request::Open { .. }
                | Request::Activate { .. }
                | Request::Close { .. }
                | Request::Browse { .. }
                | Request::Search { .. }
        ) {
            self.cursor = 0;
            self.row_scroll = UniformListScrollHandle::new();
            self.grid_scroll = ScrollHandle::new();
            self.grid_layout = ScrollHandle::new();
            self.grid_scroll_pending.set(None);
            self.studio.cancel_column();
        }
        if self.model.preview.is_none() {
            self.clear_prepared_text();
            self.preview_horizontal = ScrollHandle::new();
            self.preview_vertical = UniformListScrollHandle::new();
        }
        if self.model.image_preview.is_none() {
            self.render_image = None;
        }
        let is_operation = matches!(
            &request,
            Request::Create { .. }
                | Request::CreateMixed { .. }
                | Request::CreateAdditional { .. }
                | Request::Extract { .. }
                | Request::ExtractFile { .. }
                | Request::Verify { .. }
        );
        let created = matches!(
            &request,
            Request::Create { .. } | Request::CreateMixed { .. } | Request::CreateAdditional { .. }
        );
        let backend = self.backend.clone();
        let executor = cx.background_executor().clone();
        let id = job.id;
        let accepted_control = job.control.clone();
        let work = executor.spawn(async move {
            let result = backend.execute(job.request, &job.control);
            let prepared = match &result {
                Ok(
                    response @ (Response::Preview(_)
                    | Response::AdditionalPreview { .. }
                    | Response::ImagePreview(_)),
                ) => {
                    if let Err(error) = job.control.checkpoint() {
                        return (Err(error), None);
                    }
                    let prepared = PreparedPreview::from_response(response);
                    if let Err(error) = job.control.checkpoint() {
                        return (Err(error), None);
                    }
                    prepared
                }
                _ => None,
            };
            (result, prepared)
        });
        cx.spawn(async move |this, cx| {
            let (result, prepared) = work.await;
            let returned_page = matches!(
                &result,
                Ok(Response::Page(_) | Response::AdditionalPage { .. })
            );
            let opened = match &result {
                Ok(Response::Opened(a) | Response::AdditionalOpened { archive: a, .. }) => {
                    Some(a.session)
                }
                _ => None,
            };
            let closed = match &result {
                Ok(Response::Closed { session }) => Some(*session),
                _ => None,
            };
            let output = if created {
                match &result {
                    Ok(
                        Response::Completed(done)
                        | Response::AdditionalCreated {
                            completed: done, ..
                        },
                    ) => Some(done.output.clone()),
                    _ => None,
                }
            } else {
                None
            };
            let _ = this.update(cx, |view, cx| {
                if !view.model.finish(id, result) {
                    return;
                }
                let shell_parent = if view.shell_extract.as_ref().is_some_and(|(expected, _)| *expected == id) {
                    view.shell_extract.take().map(|(_, parent)| parent)
                } else { None };
                if let Some(parent) = shell_parent {
                    // Only an accepted, successful and non-cancelled ordinary
                    // Open can authorize the exact shell action continuation.
                    if let Some(session) = opened.filter(|session| view.model.session() == Some(*session)) {
                        if !accepted_control.is_cancelled() && !matches!(view.model.notice, Some(Notice::Error(_) | Notice::Cancelled)) {
                            let preset = match view.model.active_format() {
                                Some(format) if format.capabilities.output == crate::format_contract::OutputMode::NewFile => {
                                    view.error(UiError::new(ErrorKind::Unsupported,
                                        crate::i18n::source(crate::i18n::Key::K009)), cx);
                                    return;
                                }
                                Some(format) if format.capabilities.strict_only => ExtractionPreset::SyncEachFile,
                                _ => ExtractionPreset::OsBuffered,
                            };
                            view.studio.page = StudioPage::Operations;
                            view.start(Request::Extract { session, selection: Selection::All, destination: parent, preset }, cx);
                            return;
                        }
                    }
                }
                if opened.is_some() && view.model.session() == opened && !matches!(view.model.notice, Some(Notice::Error(_) | Notice::Cancelled)) {
                    view.studio.page = StudioPage::Archive;
                    view.query.clear();
                    view.search_scroll = px(0.);
                    view.search_layout = None;
                    view.studio.forward.clear();
                }
                if closed.is_some()
                    && view.model.session().is_none()
                    && !view
                        .model
                        .open_archives()
                        .iter()
                        .any(|tab| Some(tab.session) == closed)
                {
                    view.query.clear();
                    view.search_scroll = px(0.);
                    view.search_layout = None;
                    view.studio.forward.clear();
                    view.studio.cancel_column();
                    if view.studio.page == StudioPage::Archive {
                        view.studio.page = StudioPage::Recent;
                        view.studio.sheet = None;
                        view.pages.reset_context();
                    }
                }
                view.accept_prepared_preview(prepared);
                if view
                    .studio
                    .column_intent
                    .is_some_and(|intent| intent.job == id)
                {
                    let intent = view
                        .studio
                        .column_intent
                        .take()
                        .expect("matching child intent");
                    if returned_page
                        && !matches!(
                            view.model.notice,
                            Some(Notice::Error(_) | Notice::Cancelled)
                        )
                        && view.studio.page == StudioPage::Archive
                        && view.studio.sheet.is_none()
                        && view.studio.view == StudioView::Columns
                    {
                        let index =
                            view.model.page.as_ref().and_then(|page| {
                                intent.index(id, view.studio.column_generation, page)
                            });
                        if let Some(index) = index {
                            view.studio_select(index, false, false, cx);
                        }
                    }
                }
                if matches!(&request, Request::Close { .. }) {
                    if let Some(path) = view.model.take_reopen_after_close(id, closed) {
                        view.studio.sheet = None;
                        view.pages.reset_context();
                        view.start(Request::Open { path }, cx);
                    }
                }
                if !is_operation {
                    view.show_read_error();
                }
                if is_operation {
                    view.pages.reset_context();
                    view.studio.sheet = Some(StudioSheet::Result);
                    if let Some(next) = view.model.take_next_write() {
                        view.studio.page = StudioPage::Operations;
                        view.studio.sheet = None;
                        view.dispatch_job(next, cx);
                    } else if let Some(path) = output {
                        let accepted = matches!(&view.model.notice, Some(Notice::Completed(done) | Notice::AdditionalCreated { completed: done, .. }) if done.output == path);
                        if view.pages.open_after_create && accepted {
                            view.studio.sheet = None;
                            view.start(Request::Open { path }, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn clear_prepared_text(&mut self) {
        self.preview_lines.clear();
        self.preview_alt_lines.clear();
        self.preview_line_width = 0.;
        self.preview_alt_width = 0.;
    }

    fn set_preview_hex(&mut self, hex: bool) {
        if self.preview_hex != hex {
            self.preview_hex = hex;
            std::mem::swap(&mut self.preview_lines, &mut self.preview_alt_lines);
            std::mem::swap(&mut self.preview_line_width, &mut self.preview_alt_width);
        }
    }

    fn accept_prepared_preview(&mut self, prepared: Option<PreparedPreview>) {
        if self.model.preview.is_none() {
            self.clear_prepared_text();
        }
        if self.model.image_preview.is_none() {
            self.render_image = None;
        }
        // The model has already accepted this exact JobId and validated its
        // response. Never attach prepared data to a cancelled/stale selection.
        // The current preview slot, not a possibly unrelated write notice,
        // is authoritative; start cleared the old preview before dispatch.
        match prepared {
            Some(PreparedPreview::Text {
                session,
                entry,
                auto,
                hex,
                auto_width,
                hex_width,
            }) if self
                .model
                .preview
                .as_ref()
                .is_some_and(|p| p.session == session && p.entry == entry) =>
            {
                self.preview_hex = false;
                self.preview_lines = auto;
                self.preview_alt_lines = hex;
                self.preview_line_width = auto_width;
                self.preview_alt_width = hex_width;
            }
            Some(PreparedPreview::Image {
                session,
                entry,
                frame,
            }) if self
                .model
                .image_preview
                .as_ref()
                .is_some_and(|p| p.session == session && p.entry == entry) =>
            {
                self.render_image = Some((session, entry, frame));
            }
            _ => {}
        }
    }

    fn native_preview_image(&self) -> Option<Arc<gpui::RenderImage>> {
        self.render_image
            .as_ref()
            .filter(|(session, entry, _)| {
                self.model.session() == Some(*session) && self.model.preview_entry == Some(*entry)
            })
            .map(|(_, _, image)| image.clone())
    }

    fn prompt_options(
        files: bool,
        directories: bool,
        multiple: bool,
        prompt: &'static str,
    ) -> PathPromptOptions {
        PathPromptOptions {
            files,
            directories,
            multiple,
            prompt: Some(prompt.into()),
        }
    }

    fn open_dialog(&mut self, cx: &mut Context<Self>) {
        if !self.command_state(false).allows(Command::Open) {
            return;
        }
        self.dialog = true;
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let pick = archive_picker::prompt(self.model.format_catalog());
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let pick = cx.prompt_for_paths(Self::prompt_options(
            true,
            false,
            false,
            crate::i18n::tr(crate::i18n::Key::K010),
        ));
        cx.spawn(async move |this, cx| {
            let result = pick.await;
            let _ = this.update(cx, |view, cx| {
                view.dialog = false;
                match result {
                    #[cfg(any(target_os = "macos", target_os = "windows"))]
                    Ok(Ok(Some(path))) => view.start(Request::Open { path }, cx),
                    #[cfg(any(target_os = "macos", target_os = "windows"))]
                    Ok(Err(error)) => view.error(error, cx),
                    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
                    Ok(Ok(Some(paths)))
                        if paths.len() == 1
                            && view.model.format_catalog().picker_accepts(&paths[0]) =>
                    {
                        view.start(
                            Request::Open {
                                path: paths[0].clone(),
                            },
                            cx,
                        )
                    }
                    Ok(Ok(None)) => cx.notify(),
                    _ => view.error(
                        UiError::new(ErrorKind::Io, crate::i18n::source(crate::i18n::Key::K011)),
                        cx,
                    ),
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn create_dialog(&mut self, command: Command, cx: &mut Context<Self>) {
        let Some(preset) = command.create_preset() else {
            return;
        };
        if !self.command_state(false).allows(command) {
            return;
        }
        self.dialog = true;
        // File selection is portable. Directory selection is a separate sibling action.
        let mixed = cx.can_select_mixed_files_and_dirs();
        let pick = cx.prompt_for_paths(Self::prompt_options(
            true,
            mixed,
            true,
            match preset {
                CreatePreset::Standard => crate::i18n::tr(crate::i18n::Key::K012),
                CreatePreset::Parallel => crate::i18n::tr(crate::i18n::Key::K013),
                CreatePreset::Fast => crate::i18n::tr(crate::i18n::Key::K014),
                CreatePreset::ExperimentalFast => crate::i18n::tr(crate::i18n::Key::K015),
                CreatePreset::Store => crate::i18n::tr(crate::i18n::Key::K016),
            },
        ));
        cx.spawn(async move |this, cx| {
            let result = pick.await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(Ok(Some(paths))) if !paths.is_empty() => {
                    view.create_output_dialog(paths, preset, cx)
                }
                Ok(Ok(None)) => {
                    view.dialog = false;
                    cx.notify();
                }
                _ => {
                    view.dialog = false;
                    view.error(
                        UiError::new(ErrorKind::Io, crate::i18n::source(crate::i18n::Key::K017)),
                        cx,
                    );
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn create_folder_dialog(&mut self, command: Command, cx: &mut Context<Self>) {
        let Some(preset) = command.create_preset() else {
            return;
        };
        if !self.command_state(false).allows(command) {
            return;
        }
        self.dialog = true;
        let pick = cx.prompt_for_paths(Self::prompt_options(
            false,
            true,
            true,
            match preset {
                CreatePreset::Standard => crate::i18n::tr(crate::i18n::Key::K018),
                CreatePreset::Parallel => crate::i18n::tr(crate::i18n::Key::K019),
                CreatePreset::Fast => crate::i18n::tr(crate::i18n::Key::K020),
                CreatePreset::ExperimentalFast => crate::i18n::tr(crate::i18n::Key::K021),
                CreatePreset::Store => crate::i18n::tr(crate::i18n::Key::K022),
            },
        ));
        cx.spawn(async move |this, cx| {
            let result = pick.await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(Ok(Some(paths))) if !paths.is_empty() => {
                    view.create_output_dialog(paths, preset, cx)
                }
                Ok(Ok(None)) => {
                    view.dialog = false;
                    cx.notify();
                }
                _ => {
                    view.dialog = false;
                    view.error(
                        UiError::new(ErrorKind::Io, crate::i18n::source(crate::i18n::Key::K023)),
                        cx,
                    );
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn create_output_dialog(
        &mut self,
        inputs: Vec<PathBuf>,
        preset: CreatePreset,
        cx: &mut Context<Self>,
    ) {
        let directory = inputs
            .first()
            .and_then(|p| p.parent())
            .unwrap_or_else(|| Path::new("."));
        let save = cx.prompt_for_new_path(directory, Some("Archive.zip"));
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |view, cx| {
                view.dialog = false;
                match result {
                    Ok(Ok(Some(output))) => view.start(
                        Request::Create {
                            inputs,
                            output,
                            preset,
                        },
                        cx,
                    ),
                    Ok(Ok(None)) => cx.notify(),
                    _ => view.error(
                        UiError::new(ErrorKind::Io, crate::i18n::source(crate::i18n::Key::K024)),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    fn create_mixed_dialog(&mut self, cx: &mut Context<Self>) {
        if !self.command_state(false).allows(Command::CreateMixed) {
            return;
        }
        self.dialog = true;
        // Both platforms can select multiple files. The separate pickers
        // make each compression group explicit and avoid guessing a type.
        let pick = cx.prompt_for_paths(Self::prompt_options(
            true,
            false,
            true,
            crate::i18n::tr(crate::i18n::Key::K025),
        ));
        cx.spawn(async move |this, cx| {
            let result = pick.await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(Ok(Some(balanced))) if !balanced.is_empty() => {
                    view.create_mixed_store_dialog(balanced, cx);
                }
                Ok(Ok(None)) => {
                    view.dialog = false;
                    cx.notify();
                }
                _ => {
                    view.dialog = false;
                    view.error(
                        UiError::new(ErrorKind::Io, crate::i18n::source(crate::i18n::Key::K026)),
                        cx,
                    );
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn create_mixed_store_dialog(&mut self, balanced: Vec<PathBuf>, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(Self::prompt_options(
            true,
            false,
            true,
            crate::i18n::tr(crate::i18n::Key::K027),
        ));
        cx.spawn(async move |this, cx| {
            let result = pick.await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(Ok(Some(stored))) if !stored.is_empty() => {
                    view.create_mixed_output_dialog(balanced, stored, cx);
                }
                Ok(Ok(None)) => {
                    view.dialog = false;
                    cx.notify();
                }
                _ => {
                    view.dialog = false;
                    view.error(
                        UiError::new(ErrorKind::Io, crate::i18n::source(crate::i18n::Key::K028)),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn create_mixed_output_dialog(
        &mut self,
        balanced: Vec<PathBuf>,
        stored: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let directory = balanced
            .first()
            .and_then(|p| p.parent())
            .unwrap_or_else(|| Path::new("."));
        let save = cx.prompt_for_new_path(directory, Some("Archive.zip"));
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |view, cx| {
                view.dialog = false;
                match result {
                    Ok(Ok(Some(output))) => view.start(
                        Request::CreateMixed {
                            balanced,
                            stored,
                            output,
                        },
                        cx,
                    ),
                    Ok(Ok(None)) => cx.notify(),
                    _ => view.error(
                        UiError::new(ErrorKind::Io, crate::i18n::source(crate::i18n::Key::K024)),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    fn toggle_extraction_durability(&mut self, cx: &mut Context<Self>) {
        if self.dialog
            || self.probe
            || self.model.is_busy(JobClass::Write)
            || self.model.is_opening()
            || self.model.session().is_none()
        {
            return;
        }
        self.extraction_preset = match self.extraction_preset {
            ExtractionPreset::OsBuffered => ExtractionPreset::SyncEachFile,
            ExtractionPreset::SyncEachFile => ExtractionPreset::OsBuffered,
        };
        cx.notify();
    }

    fn browse(&mut self, folder: FolderId, offset: usize, cx: &mut Context<Self>) {
        if self.dialog || self.model.is_opening() {
            return;
        }
        if let Some(session) = self.model.session() {
            self.query.clear();
            self.start(
                Request::Browse {
                    session,
                    folder,
                    offset,
                    limit: PAGE_LIMIT,
                },
                cx,
            );
        }
    }

    fn search(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.studio.page != StudioPage::Archive {
            cx.notify();
            return;
        }
        if self.dialog || self.studio.sheet.is_some() || self.model.is_opening() {
            return;
        }
        let Some(session) = self.model.session() else {
            return;
        };
        let query = self.query.text().trim().to_owned();
        if query.is_empty() {
            if let Some(archive) = &self.model.archive {
                self.browse(archive.root, 0, cx);
            }
            return;
        }
        self.start(
            Request::Search {
                session,
                query,
                offset,
                limit: PAGE_LIMIT,
            },
            cx,
        );
    }

    fn advance(&mut self, next: bool, cx: &mut Context<Self>) {
        if self.dialog || self.model.is_busy(JobClass::Browse) {
            return;
        }
        let Some(page) = &self.model.page else {
            return;
        };
        let offset = if next {
            page.next_offset()
        } else {
            page.previous_offset()
        };
        if let Some(offset) = offset {
            match page.location.clone() {
                Location::Folder(folder) => self.browse(folder, offset, cx),
                Location::Search(query) => {
                    self.query.set(&query);
                    self.search(offset, cx);
                }
            }
        }
    }

    fn toggle_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.dialog || self.model.is_busy(JobClass::Browse) {
            return;
        }
        if let Some(target) = self
            .model
            .page
            .as_ref()
            .and_then(|p| p.rows.get(index))
            .map(|r| r.target)
        {
            self.cursor = index;
            self.model.select_target(target, true);
            cx.notify();
        }
    }

    fn activate_row(&mut self, index: usize, extend: bool, cx: &mut Context<Self>) {
        if self.dialog || self.model.is_busy(JobClass::Browse) {
            return;
        }
        if extend {
            self.toggle_row(index, cx);
            return;
        }
        let target = self
            .model
            .page
            .as_ref()
            .and_then(|p| p.rows.get(index))
            .map(|r| (r.target, r.supported));
        let Some((target, supported)) = target else {
            return;
        };
        self.cursor = index;
        match target {
            RowTarget::Folder(folder) => self.browse(folder, 0, cx),
            RowTarget::Entry(entry) if supported && self.model.focus_preview(entry) => {
                self.clear_prepared_text();
                if let Some(session) = self.model.session() {
                    let image = self.model.active_format().is_none()
                        && self
                            .model
                            .page
                            .as_ref()
                            .and_then(|page| page.rows.get(index))
                            .is_some_and(|row| {
                                row.size.is_some_and(|size| {
                                    size > 0 && size <= IMAGE_INPUT_LIMIT as u64
                                }) && row.name.rsplit_once('.').is_some_and(|(_, extension)| {
                                    matches!(
                                        extension.to_ascii_lowercase().as_str(),
                                        "png" | "jpg" | "jpeg"
                                    )
                                })
                            });
                    self.start(
                        if image {
                            Request::ImagePreview { session, entry }
                        } else {
                            Request::Preview {
                                session,
                                entry,
                                limit: PREVIEW_LIMIT,
                            }
                        },
                        cx,
                    );
                }
            }
            _ => cx.notify(),
        }
    }

    fn browse_keys(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        if self.marquee.is_some() {
            if key == "escape" {
                self.cancel_marquee(cx);
            }
            cx.stop_propagation();
            return;
        }
        if modifiers.control || modifiers.platform {
            // Standard shortcuts are registered as GPUI actions.
            return;
        }
        if key == "escape" && self.studio.sheet.is_some() && !self.dialog {
            let dismissed = self.studio.sheet.take();
            if dismissed == Some(StudioSheet::Result)
                && matches!(
                    self.model.notice,
                    Some(Notice::Error(_) | Notice::Cancelled)
                )
            {
                self.model.notice = None;
            }
            self.pages.reset_context();
            if let Some(focus) = self.sheet_return_focus.take() {
                window.focus(&focus)
            } else {
                window.focus(&self.browser_focus)
            };
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if key == "escape"
            && self.studio.sheet.is_none()
            && !self.dialog
            && self.pages.dismiss_format_picker(window)
        {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if key == "escape" && self.menu_group.take().is_some() {
            window.focus(&self.browser_focus);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.studio.sheet.is_some() {
            if key == "tab" {
                // Cycle within the real modal focus subtree; never dispatch
                // underlying archive navigation while a sheet is active.
                for _ in 0..512 {
                    if modifiers.shift {
                        window.focus_prev();
                    } else {
                        window.focus_next();
                    }
                    if self.sheet_focus.contains_focused(window, cx) {
                        break;
                    }
                }
                if !self.sheet_focus.contains_focused(window, cx) {
                    window.focus(&self.sheet_focus);
                }
                cx.stop_propagation();
            }
            return;
        }
        // Ordinary printable keys are handled by the platform input handler
        // while the search field owns focus, never by browser navigation.
        if key == "tab" {
            // Preserve real keyboard focus feedback without the Mac mouse-click ring.
            self.studio.toolbar_keyboard_focus = true;
            cx.notify();
            if modifiers.shift {
                window.focus_prev();
            } else {
                window.focus_next();
            }
            cx.stop_propagation();
            return;
        }
        if !self.browser_focus.is_focused(window) || self.studio.page != StudioPage::Archive {
            return;
        }
        let count = self.model.page.as_ref().map_or(0, |p| p.rows.len());
        let navigation = if self.studio.view == StudioView::Gallery {
            studio_shell::grid_navigation(key, self.cursor, count, 1)
        } else if self.studio.view == StudioView::Grid {
            let viewport = window.viewport_size();
            let layout =
                studio_shell::StudioLayout::new(viewport.width.into(), viewport.height.into());
            let (columns, _) = layout.grid_geometry(self.studio.inspector_visible);
            studio_shell::grid_navigation(key, self.cursor, count, columns)
        } else {
            browser_navigation(key, self.cursor, count)
        };
        if let Some(navigation) = navigation {
            match navigation {
                BrowserNavigation::Move(cursor) => {
                    let strategy = if cursor < self.cursor {
                        ScrollStrategy::Top
                    } else {
                        ScrollStrategy::Bottom
                    };
                    self.cursor = cursor;
                    self.studio.grid_keyboard_focus = true;
                    if self.studio.view == StudioView::Grid {
                        self.request_grid_focus_scroll(cursor);
                    } else if self.studio.view == StudioView::Gallery {
                        self.studio_select(cursor, false, false, cx);
                        self.grid_scroll.scroll_to_item(cursor);
                    } else if cfg!(target_os = "macos") {
                        self.grid_scroll.scroll_to_item(cursor);
                    } else {
                        self.row_scroll.scroll_to_item(cursor, strategy);
                    }
                }
                BrowserNavigation::PreviousPage => self.advance(false, cx),
                BrowserNavigation::NextPage => self.advance(true, cx),
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        match key {
            "enter" => self.studio_select(self.cursor, modifiers.shift, true, cx),
            "space" if modifiers.shift => self.toggle_row(self.cursor, cx),
            "space" => {
                if self
                    .model
                    .page
                    .as_ref()
                    .and_then(|p| p.rows.get(self.cursor))
                    .is_some_and(|row| row.supported && matches!(row.target, RowTarget::Entry(_)))
                {
                    self.studio_select(self.cursor, false, true, cx);
                }
            }
            "escape" => {
                if let Some(job) = self.model.job(JobClass::Write) {
                    self.pages.capture_cancel(job.id);
                    self.studio.sheet = Some(StudioSheet::Cancel);
                } else {
                    for class in [JobClass::Browse, JobClass::Preview] {
                        self.model.cancel(class);
                    }
                }
            }
            "backspace" => {
                if let Some(folder) = self.model.page.as_ref().and_then(|p| {
                    p.breadcrumbs
                        .len()
                        .checked_sub(2)
                        .and_then(|i| p.breadcrumbs.get(i))
                        .map(|c| c.folder)
                }) {
                    self.browse(folder, 0, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn search_keys(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        if self.query.mark().is_some()
            && matches!(
                key,
                "enter" | "escape" | "left" | "right" | "backspace" | "delete"
            )
        {
            // The operating system owns composition navigation and commit.
            return;
        }
        if key == "tab" {
            self.query.unmark();
            if keystroke.modifiers.shift {
                window.focus_prev();
            } else {
                window.focus_next();
            }
        } else if keystroke.modifiers.control || keystroke.modifiers.platform {
            // Clipboard and global shortcuts share the native action handlers.
            return;
        } else {
            let extend = keystroke.modifiers.shift;
            match key {
                "enter" => {
                    if self.studio.page == StudioPage::Archive {
                        self.search(0, cx);
                    }
                    window.focus(&self.browser_focus);
                }
                "escape" => {
                    self.query.clear();
                    if self.studio.page == StudioPage::Archive {
                        self.search(0, cx);
                    }
                    window.focus(&self.browser_focus);
                }
                "left" => self.query.left(extend),
                "right" => self.query.right(extend),
                "home" => self.query.home(extend),
                "end" => self.query.end(extend),
                "backspace" => self.query.backspace(),
                "delete" => self.query.delete(),
                // Printable input, including dead keys and composition, is
                // delivered exactly once by EntityInputHandler. Do not insert
                // the key-down character as well or consume its propagation.
                _ => return,
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn search_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.search_focus);
        if let Some(layout) = &self.search_layout {
            self.query.place_caret(
                layout.index_for_point(event.position),
                event.modifiers.shift,
            );
        }
        cx.notify();
    }

    fn search_text(&self, cx: &Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let paint_entity = entity.clone();
        let focus = self.search_focus.clone();
        let palette = self.appearance.palette();
        canvas(
            move |bounds, window, cx| {
                let view = entity.read(cx);
                let focused = view.search_focus.is_focused(window);
                let query = view.query.text();
                let placeholder = query.is_empty();
                let display = SharedString::from(if placeholder {
                    crate::i18n::tr(crate::i18n::Key::K029).to_owned()
                } else {
                    query.to_owned()
                });
                let style = window.text_style();
                let run = TextRun {
                    len: display.len(),
                    font: style.font(),
                    color: rgb(if placeholder {
                        palette.muted
                    } else {
                        palette.text
                    })
                    .into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let runs = if let Some(mark) = view.query.mark() {
                    vec![
                        TextRun {
                            len: mark.start,
                            ..run.clone()
                        },
                        TextRun {
                            len: mark.len(),
                            underline: Some(UnderlineStyle {
                                color: Some(rgb(palette.accent).into()),
                                thickness: px(1.),
                                wavy: false,
                            }),
                            ..run.clone()
                        },
                        TextRun {
                            len: display.len() - mark.end,
                            ..run
                        },
                    ]
                    .into_iter()
                    .filter(|run| run.len > 0)
                    .collect::<Vec<_>>()
                } else {
                    vec![run]
                };
                let line = window
                    .text_system()
                    .shape_line(display, px(14.), &runs, None);
                let caret_x = if placeholder {
                    px(0.)
                } else {
                    line.x_for_index(view.query.caret())
                };
                let width = (bounds.size.width - px(2.)).max(px(1.));
                let maximum = if placeholder {
                    px(0.)
                } else {
                    (line.width - width).max(px(0.))
                };
                let mut scroll = view.search_scroll.max(px(0.)).min(maximum);
                if caret_x < scroll {
                    scroll = caret_x;
                } else if caret_x > scroll + width {
                    scroll = caret_x - width;
                }
                let origin = point(bounds.left() - scroll, bounds.top());
                let layout = SearchLayout {
                    line,
                    bounds,
                    origin,
                    placeholder,
                };
                (
                    layout,
                    view.query.selection(),
                    view.query.caret(),
                    focused,
                    scroll,
                )
            },
            move |bounds, (layout, selection, caret, focused, scroll), window, cx| {
                window.handle_input(
                    &focus,
                    ElementInputHandler::new(bounds, paint_entity.clone()),
                    cx,
                );
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    if focused && !selection.is_empty() {
                        let a = layout.x_for_index(selection.start);
                        let b = layout.x_for_index(selection.end);
                        let highlight = Bounds::from_corners(
                            point(a.min(b), bounds.top()),
                            point(a.max(b), bounds.bottom()),
                        );
                        window.paint_quad(fill(highlight, rgb(palette.accent_bg)));
                    }
                    let _ = layout
                        .line
                        .paint(layout.origin, bounds.size.height, window, cx);
                    if focused {
                        let x = layout.x_for_index(caret);
                        window.paint_quad(fill(
                            Bounds::new(point(x, bounds.top()), size(px(1.), bounds.size.height)),
                            rgb(palette.accent),
                        ));
                    }
                });
                paint_entity.update(cx, |view, _cx| {
                    view.search_scroll = scroll;
                    view.search_layout = Some(layout);
                });
            },
        )
        .w_full()
        .h(px(20.))
    }

    fn windows_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        // GPUI 0.2.2 stores Windows app-menu metadata without displaying a
        // Win32 menu bar. This keyboard-focusable in-window bar uses the same
        // guarded commands. On macOS the system menu is used instead.
        let palette = self.appearance.palette();
        let state = self.command_state(self.menu_group == Some(MenuGroup::Edit));
        div()
            .w_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.panel))
            .border_b_1()
            .border_color(rgb(palette.line))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .px_3()
                    .py_1()
                    .children(MenuGroup::ALL.into_iter().map(|group| {
                        button(
                            palette,
                            group.label(),
                            group.label(),
                            self.menu_group == Some(group),
                            !self.dialog,
                            cx.listener(move |view, _, _, cx| {
                                view.menu_group = if view.menu_group == Some(group) {
                                    None
                                } else {
                                    Some(group)
                                };
                                cx.notify();
                            }),
                        )
                    })),
            )
            .children(self.menu_group.map(|group| {
                div().flex().flex_wrap().gap_2().px_3().py_1().children(
                    group.commands().iter().copied().map(|command| {
                        button(
                            palette,
                            command.id(),
                            command.label(),
                            false,
                            state.allows(command),
                            cx.listener(move |view, _, window, cx| {
                                if group == MenuGroup::Edit {
                                    // These explicitly labelled commands operate on
                                    // search text, not selected archive entries.
                                    window.focus(&view.search_focus);
                                }
                                view.menu_group = None;
                                view.run_command(command, window, cx);
                            }),
                        )
                    }),
                )
            }))
    }

    fn nav(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let session = self.model.session();
        let crumb_enabled = session.is_some() && !self.dialog && !self.model.is_opening();
        let path = self
            .model
            .page
            .as_ref()
            .map_or(&[][..], |page| page.breadcrumbs.as_slice());
        if self.breadcrumb_session != session
            || self.breadcrumb_focus.len() != path.len()
            || self
                .breadcrumb_focus
                .iter()
                .zip(path)
                .any(|((folder, _), crumb)| *folder != crumb.folder)
        {
            self.breadcrumb_session = session;
            self.breadcrumb_focus = path
                .iter()
                .map(|crumb| (crumb.folder, cx.focus_handle().tab_index(0).tab_stop(true)))
                .collect();
            self.breadcrumb_scroll = ScrollHandle::new();
            self.last_focused_crumb = None;
        }
        // GPUI reveals the direct child in the next prepaint. Only a new
        // keyboard focus target requests scrolling; ordinary wheel/trackpad
        // movement must not be reset on every render.
        let focused = self
            .breadcrumb_focus
            .iter()
            .position(|(_, handle)| handle.is_focused(window));
        if let Some(index) = newly_focused_crumb(self.last_focused_crumb, focused) {
            self.breadcrumb_scroll.scroll_to_item(index);
        }
        self.last_focused_crumb = focused;
        let mut crumbs = div()
            .id("archive-breadcrumbs")
            .flex()
            .flex_1()
            .items_center()
            .gap_1()
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&self.breadcrumb_scroll);
        if let Some(page) = &self.model.page {
            for (index, crumb) in page.breadcrumbs.iter().enumerate() {
                let folder = crumb.folder;
                let label = if crumb.label.is_empty() {
                    crate::i18n::tr(crate::i18n::Key::K030).into()
                } else {
                    crumb.label.clone()
                };
                let caption = if index == 0 {
                    label
                } else {
                    format!(" / {label}")
                };
                crumbs = crumbs.child(
                    div()
                        .id(SharedString::from(format!("crumb-{index}-{folder}")))
                        .track_focus(
                            &self.breadcrumb_focus[index]
                                .1
                                .clone()
                                .tab_stop(crumb_enabled),
                        )
                        .flex_shrink_0()
                        .px_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(palette.bg))
                        .focus(move |style| {
                            style
                                .border_color(rgb(palette.focus_border))
                                .bg(rgb(palette.focus_bg))
                        })
                        .text_sm()
                        .text_color(rgb(palette.accent))
                        .cursor_pointer()
                        .on_click(cx.listener(move |v, _, window, cx| {
                            if crumb_enabled {
                                // Navigating can remove the focused breadcrumb.
                                window.focus(&v.browser_focus);
                                v.studio.forward.clear();
                                v.browse(folder, 0, cx);
                            }
                        }))
                        .child(SharedString::from(caption)),
                );
            }
        } else {
            crumbs = crumbs.child(
                div()
                    .text_sm()
                    .text_color(rgb(palette.muted))
                    .child(crate::i18n::tr(crate::i18n::Key::K031)),
            );
        }
        crumbs
    }

    fn preview_panel(&self, layout: BrowserLayout, cx: &Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let label = self
            .model
            .preview
            .as_ref()
            .map(|p| {
                crate::ui_fmt!(
                    K427,
                    crate::i18n::num(p.bytes.len() as u64),
                    if let Some(integrity) = self.model.additional_preview_integrity {
                        crate::format_contract::preview_status_ru(integrity)
                    } else if p.truncated {
                        crate::i18n::tr(crate::i18n::Key::K032)
                    } else if p.crc_verified {
                        crate::i18n::tr(crate::i18n::Key::K428)
                    } else {
                        crate::i18n::tr(crate::i18n::Key::K429)
                    }
                )
            })
            .unwrap_or_else(|| {
                if self.model.is_busy(JobClass::Preview) {
                    crate::i18n::tr(crate::i18n::Key::K033).into()
                } else {
                    crate::i18n::tr(crate::i18n::Key::K034).into()
                }
            });
        let preview_count = self.preview_lines.len();
        let panel_width = match layout.preview {
            PreviewPlacement::Side { width } => width,
            _ => layout.list_width,
        };
        let content_width = panel_width.max(self.preview_line_width);
        let horizontal = content_width > panel_width;
        let panel = div()
            .min_h_0()
            .min_w_0()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(rgb(palette.panel))
            .border_color(rgb(palette.line));
        let panel = match layout.preview {
            PreviewPlacement::Side { width } => panel.w(px(width)).h_full().border_l_1(),
            PreviewPlacement::Below { height } => panel.w_full().h(px(height)).border_t_1(),
            PreviewPlacement::Hidden => panel,
        };
        panel
            .child(
                div()
                    .h(px(42.))
                    .flex()
                    .items_center()
                    .px_3()
                    .border_b_1()
                    .border_color(rgb(palette.line))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(crate::i18n::tr(crate::i18n::Key::K035)),
                    )
                    .child(div().flex_1())
                    .children(horizontal.then(|| {
                        div()
                            .flex()
                            .gap_1()
                            .child(button(
                                palette,
                                "preview-left",
                                crate::i18n::tr(crate::i18n::Key::K036),
                                false,
                                true,
                                cx.listener(|view, _, _, cx| {
                                    view.scroll_preview_horizontal(false, cx);
                                }),
                            ))
                            .child(button(
                                palette,
                                "preview-right",
                                crate::i18n::tr(crate::i18n::Key::K037),
                                false,
                                true,
                                cx.listener(|view, _, _, cx| {
                                    view.scroll_preview_horizontal(true, cx);
                                }),
                            ))
                    })),
            )
            .child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(rgb(palette.muted))
                    .child(label),
            )
            .child(if preview_count == 0 {
                div()
                    .flex_1()
                    .p_3()
                    .text_xs()
                    .text_color(rgb(palette.muted))
                    .child(crate::i18n::tr(crate::i18n::Key::K038))
                    .into_any_element()
            } else {
                div()
                    .id("preview-horizontal")
                    .track_scroll(&self.preview_horizontal)
                    .overflow_x_scroll()
                    .min_w_0()
                    .min_h_0()
                    .flex_1()
                    .child(
                        uniform_list(
                            "preview-lines",
                            preview_count,
                            cx.processor(|view, range: std::ops::Range<usize>, _window, _cx| {
                                range
                                    .map(|index| {
                                        div()
                                            .h(px(18.))
                                            .w_full()
                                            .px_3()
                                            .text_xs()
                                            .font_family(if cfg!(target_os = "macos") {
                                                "Menlo"
                                            } else {
                                                "Consolas"
                                            })
                                            .text_color(rgb(view.appearance.palette().text))
                                            .child(SharedString::from(
                                                view.preview_lines[index].clone(),
                                            ))
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(self.preview_vertical.clone())
                        .w(px(content_width))
                        .h_full(),
                    )
                    .into_any_element()
            })
    }

    fn scroll_preview_horizontal(&mut self, right: bool, cx: &mut Context<Self>) {
        let current = self.preview_horizontal.offset();
        let delta = if right { px(-160.) } else { px(160.) };
        let maximum = self.preview_horizontal.max_offset().width;
        self.preview_horizontal
            .set_offset(point((current.x + delta).max(-maximum).min(px(0.)), px(0.)));
        cx.notify();
    }
}

impl EntityInputHandler for Desktop {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.query.range_from_utf16(range);
        *adjusted = Some(self.query.range_to_utf16(bytes.clone()));
        Some(self.query.text()[bytes].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let bytes = self.query.selection();
        let reversed = self.query.caret() == bytes.start && !bytes.is_empty();
        Some(UTF16Selection {
            range: self.query.range_to_utf16(bytes),
            reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.query
            .mark()
            .map(|range| self.query.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.query.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.query.replace(range, text, None, false);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.query.replace(range, text, selected, true);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.search_layout.as_ref()?;
        let bytes = self.query.range_from_utf16(range);
        let a = layout.x_for_index(bytes.start);
        let b = layout.x_for_index(bytes.end);
        Some(Bounds::from_corners(
            point(a.min(b), bounds.top()),
            point(a.max(b), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.search_layout.as_ref()?;
        Some(self.query.byte_to_utf16(layout.index_for_point(position)))
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.compact_progress {
            return self.compact_operation_window(window, cx);
        }
        let viewport = window.viewport_size();
        self.search_visible =
            studio_shell::StudioLayout::new(f32::from(viewport.width), f32::from(viewport.height))
                .can_show_search();
        let state = self.command_state(self.search_focus.is_focused(window));
        let palette = self.appearance.palette();
        let width: f32 = viewport.width.into();
        let height: f32 = viewport.height.into();
        let next_layout = [width.to_bits(), height.to_bits()];
        if self.marquee_layout != next_layout {
            self.cancel_marquee(cx);
            self.marquee_layout = next_layout;
        }
        if self.studio.sheet.is_some() || self.dialog || !window.is_window_active() {
            self.cancel_marquee(cx);
        }
        let chrome = studio_shell::StudioLayout::new(width, height);
        #[cfg(target_os = "macos")]
        {
            use crate::system_appearance::{DisplayPreference, TransparencyPreference};
            let prefs = self.appearance.preferences();
            let allow = matches!(prefs.transparency, TransparencyPreference::Standard)
                && matches!(prefs.contrast, DisplayPreference::Standard);
            let groups = self.studio_toolbar_groups(chrome);
            self.native_chrome.borrow_mut().begin(
                window,
                allow,
                &groups,
                (
                    chrome.sidebar,
                    chrome.content,
                    chrome.chrome,
                    palette.surface,
                ),
            );
        }
        if self.studio.last_page != Some(self.studio.page) {
            if self.studio.last_page.is_some() {
                self.studio.nav_serial = self.studio.nav_serial.wrapping_add(1);
            }
            self.studio.last_page = Some(self.studio.page);
            self.appearance.refresh(window);
        }
        if self.studio.last_sheet != self.studio.sheet {
            let was_open = self.studio.last_sheet.is_some();
            if !was_open && self.studio.sheet.is_some() {
                self.sheet_return_focus = window.focused(cx);
                window.focus(&self.sheet_focus);
            } else if was_open && self.studio.sheet.is_none() {
                if let Some(focus) = self.sheet_return_focus.take() {
                    window.focus(&focus);
                } else {
                    window.focus(&self.browser_focus);
                }
            }
            self.studio.last_sheet = self.studio.sheet;
            self.studio.sheet_serial = self.studio.sheet_serial.wrapping_add(1);
            self.appearance.refresh(window);
        }
        let body = self.studio_content(chrome, self.browser_focus.is_focused(window), cx);
        let body = studio_shell::studio_fade(
            body,
            "studio-page-transition",
            self.studio.nav_serial,
            self.appearance
                .preferences()
                .motion
                .duration(crate::system_appearance::MotionRole::Navigation),
            0.97,
        );
        let body = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .bg(rgb(palette.surface))
            .child(body);
        let show_footer = !cfg!(target_os = "macos")
            || self.studio.page == StudioPage::Archive
            || self.model.is_busy(JobClass::Write)
            || self.model.notice.is_some()
            || self.close_blocked;
        let sheet = self.studio_sheet(chrome, cx).map(|sheet| {
            studio_shell::studio_fade(
                sheet,
                "studio-sheet-transition",
                self.studio.sheet_serial,
                self.appearance
                    .preferences()
                    .motion
                    .duration(crate::system_appearance::MotionRole::Sheet),
                0.96,
            )
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(!self.native_translucent(), |e| e.bg(rgb(palette.bg)))
            .text_color(rgb(palette.text))
            .text_size(px(13.))
            .id("quark-window")
            .track_focus(&self.browser_focus)
            .tab_index(0)
            .tab_stop(true)
            .on_key_down(cx.listener(Self::browse_keys))
            .when(state.allows(Command::Open), |el| {
                el.on_action(cx.listener(|view, _: &OpenArchive, window, cx| {
                    view.run_command(Command::Open, window, cx)
                }))
            })
            .when(state.allows(Command::Create), |el| {
                el.on_action(cx.listener(|view, _: &CreateArchive, window, cx| {
                    view.run_command(Command::Create, window, cx)
                }))
            })
            .when(state.allows(Command::CreateFolder), |el| {
                el.on_action(cx.listener(|view, _: &CreateArchiveFolder, window, cx| {
                    view.run_command(Command::CreateFolder, window, cx)
                }))
            })
            .when(state.allows(Command::CreateFast), |el| {
                el.on_action(cx.listener(|view, _: &CreateArchiveFast, window, cx| {
                    view.run_command(Command::CreateFast, window, cx)
                }))
            })
            .when(state.allows(Command::CreateFolderFast), |el| {
                el.on_action(
                    cx.listener(|view, _: &CreateArchiveFolderFast, window, cx| {
                        view.run_command(Command::CreateFolderFast, window, cx)
                    }),
                )
            })
            .when(state.allows(Command::CreateExperimentalFast), |el| {
                el.on_action(
                    cx.listener(|view, _: &CreateArchiveExperimentalFast, window, cx| {
                        view.run_command(Command::CreateExperimentalFast, window, cx)
                    }),
                )
            })
            .when(state.allows(Command::CreateFolderExperimentalFast), |el| {
                el.on_action(cx.listener(
                    |view, _: &CreateArchiveFolderExperimentalFast, window, cx| {
                        view.run_command(Command::CreateFolderExperimentalFast, window, cx)
                    },
                ))
            })
            .when(state.allows(Command::CreateStore), |el| {
                el.on_action(cx.listener(|view, _: &CreateArchiveStore, window, cx| {
                    view.run_command(Command::CreateStore, window, cx)
                }))
            })
            .when(state.allows(Command::CreateFolderStore), |el| {
                el.on_action(
                    cx.listener(|view, _: &CreateArchiveFolderStore, window, cx| {
                        view.run_command(Command::CreateFolderStore, window, cx)
                    }),
                )
            })
            .when(state.allows(Command::CreateMixed), |el| {
                el.on_action(cx.listener(|view, _: &CreateArchiveMixed, window, cx| {
                    view.run_command(Command::CreateMixed, window, cx)
                }))
            })
            .when(state.allows(Command::Find), |el| {
                el.on_action(cx.listener(|view, _: &FindArchive, window, cx| {
                    view.run_command(Command::Find, window, cx)
                }))
            })
            .when(state.allows(Command::Cut), |el| {
                el.on_action(cx.listener(|view, _: &CutSearch, window, cx| {
                    view.run_command(Command::Cut, window, cx)
                }))
            })
            .when(state.allows(Command::Copy), |el| {
                el.on_action(cx.listener(|view, _: &CopySearch, window, cx| {
                    view.run_command(Command::Copy, window, cx)
                }))
            })
            .when(state.allows(Command::Paste), |el| {
                el.on_action(cx.listener(|view, _: &PasteSearch, window, cx| {
                    view.run_command(Command::Paste, window, cx)
                }))
            })
            .when(state.allows(Command::SelectAll), |el| {
                el.on_action(cx.listener(|view, _: &SelectSearch, window, cx| {
                    view.run_command(Command::SelectAll, window, cx)
                }))
            })
            .when(state.allows(Command::Cancel), |el| {
                el.on_action(cx.listener(|view, _: &CancelOperation, window, cx| {
                    view.run_command(Command::Cancel, window, cx)
                }))
            })
            .when(state.allows(Command::CloseArchive), |el| {
                el.on_action(cx.listener(|view, _: &CloseArchive, window, cx| {
                    view.run_command(Command::CloseArchive, window, cx)
                }))
            })
            .when(state.allows(Command::Close), |el| {
                el.on_action(cx.listener(|view, _: &CloseWindow, window, cx| {
                    view.run_command(Command::Close, window, cx)
                }))
            })
            .when(state.allows(Command::Quit), |el| {
                el.on_action(cx.listener(|view, _: &QuitQuark, window, cx| {
                    view.run_command(Command::Quit, window, cx)
                }))
            })
            .when(state.allows(Command::Minimize), |el| {
                el.on_action(cx.listener(|view, _: &MinimizeWindow, window, cx| {
                    view.run_command(Command::Minimize, window, cx)
                }))
            })
            .when(state.allows(Command::Zoom), |el| {
                el.on_action(cx.listener(|view, _: &ZoomWindow, window, cx| {
                    view.run_command(Command::Zoom, window, cx)
                }))
            })
            .on_drop(cx.listener(|view, paths: &ExternalPaths, window, cx| {
                if let Err(error) = crate::validate_input_size_paths(paths.paths()) {
                    view.error(error, cx);
                    return;
                }
                view.studio_accept_drop(paths.paths().to_vec(), window, cx);
            }))
            .relative()
            .children(cfg!(target_os = "windows").then(|| self.windows_menu(cx)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(self.studio_sidebar(chrome, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(self.studio_toolbar(chrome, cx))
                            .child(body)
                            .children(show_footer.then(|| self.studio_footer(chrome, window, cx))),
                    ),
            )
            .children(sheet.map(|sheet| {
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .size_full()
                    .child(sheet)
            }))
            .into_any_element()
    }
}

fn newly_focused_crumb(previous: Option<usize>, current: Option<usize>) -> Option<usize> {
    current.filter(|index| Some(*index) != previous)
}

fn row_cursor_border(active: bool, list_focused: bool, palette: StudioPalette) -> u32 {
    if active && list_focused {
        palette.focus_border
    } else {
        palette.line
    }
}

fn button(
    palette: StudioPalette,
    id: &'static str,
    label: &'static str,
    primary: bool,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let bg = if primary && enabled {
        palette.accent_bg
    } else {
        palette.surface
    };
    div()
        .id(id)
        .focusable()
        .tab_index(0)
        .tab_stop(enabled)
        .focus(move |style| {
            style
                .border_color(rgb(palette.focus_border))
                .bg(rgb(palette.focus_bg))
        })
        .h(px(34.))
        .px_3()
        .rounded_md()
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(if primary && enabled {
            palette.accent
        } else {
            palette.control_border
        }))
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(rgb(if enabled { palette.text } else { palette.muted }))
        .when(enabled, |style| style.cursor_pointer())
        .hover(move |style| {
            if enabled {
                style.bg(rgb(palette.accent_bg))
            } else {
                style
            }
        })
        .on_click(move |event, window, cx| {
            if enabled {
                handler(event, window, cx);
            }
        })
        .child(label)
}

/// An escaped presentation name can only suggest a save-dialog basename.
/// It never chooses the destination; the user must explicitly confirm it.
fn suggested_filename(display_name: &str) -> String {
    let mut safe = String::new();
    for ch in display_name.chars() {
        let next = if ch.is_control()
            || ch == char::from(92)
            || matches!(ch, '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        {
            '_'
        } else {
            ch
        };
        if safe.len() + next.len_utf8() > 160 {
            break;
        }
        safe.push(next);
    }
    let safe = safe.trim_matches([' ', '.']);
    let stem = safe.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if safe.is_empty() || reserved {
        "Extracted-file".into()
    } else {
        safe.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: u32) -> f64 {
        let linear = |shift: u32| {
            let c = ((color >> shift) & 0xffu32) as f64 / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let a = luminance(a);
        let b = luminance(b);
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn unchecked_controls_and_focus_markers_have_visible_contrast() {
        for palette in [StudioPalette::light(), StudioPalette::dark()] {
            for surface in [
                palette.bg,
                palette.panel,
                palette.paper,
                palette.accent_bg,
                palette.focus_bg,
            ] {
                assert!(contrast(palette.focus_border, surface) >= 3.0);
                assert!(contrast(palette.control_border, surface) >= 3.0);
            }
        }
    }

    #[test]
    fn breadcrumb_reveal_runs_only_for_a_new_focus_target() {
        assert_eq!(newly_focused_crumb(None, Some(5)), Some(5));
        assert_eq!(newly_focused_crumb(Some(5), Some(4)), Some(4));
        assert_eq!(newly_focused_crumb(Some(4), Some(4)), None);
        assert_eq!(newly_focused_crumb(Some(4), None), None);
        assert_eq!(newly_focused_crumb(None, Some(4)), Some(4));
    }

    #[test]
    fn cursor_marker_depends_on_row_focus_not_selection() {
        for p in [StudioPalette::light(), StudioPalette::dark()] {
            assert_eq!(row_cursor_border(true, true, p), p.focus_border);
            assert_eq!(row_cursor_border(true, false, p), p.line);
            assert_eq!(row_cursor_border(false, true, p), p.line);
            assert_eq!(row_cursor_border(false, false, p), p.line);
        }
    }
    #[test]
    fn menu_actions_match_the_command_model() {
        for group in MenuGroup::ALL {
            for &command in group.commands() {
                let MenuItem::Action {
                    name,
                    action,
                    os_action,
                } = menu_item(command)
                else {
                    panic!("Expected an actionable menu item");
                };
                assert_eq!(name.as_ref(), command.label());
                let valid = match command {
                    Command::Open => action.as_any().is::<OpenArchive>(),
                    Command::Create => action.as_any().is::<CreateArchive>(),
                    Command::CreateFolder => action.as_any().is::<CreateArchiveFolder>(),
                    Command::CreateFast => action.as_any().is::<CreateArchiveFast>(),
                    Command::CreateFolderFast => action.as_any().is::<CreateArchiveFolderFast>(),
                    Command::CreateExperimentalFast => {
                        action.as_any().is::<CreateArchiveExperimentalFast>()
                    }
                    Command::CreateFolderExperimentalFast => {
                        action.as_any().is::<CreateArchiveFolderExperimentalFast>()
                    }
                    Command::CreateStore => action.as_any().is::<CreateArchiveStore>(),
                    Command::CreateFolderStore => action.as_any().is::<CreateArchiveFolderStore>(),
                    Command::CreateMixed => action.as_any().is::<CreateArchiveMixed>(),
                    Command::Find => action.as_any().is::<FindArchive>(),
                    Command::Cut => {
                        action.as_any().is::<CutSearch>() && os_action == Some(OsAction::Cut)
                    }
                    Command::Copy => {
                        action.as_any().is::<CopySearch>() && os_action == Some(OsAction::Copy)
                    }
                    Command::Paste => {
                        action.as_any().is::<PasteSearch>() && os_action == Some(OsAction::Paste)
                    }
                    Command::SelectAll => {
                        action.as_any().is::<SelectSearch>()
                            && os_action == Some(OsAction::SelectAll)
                    }
                    Command::Cancel => action.as_any().is::<CancelOperation>(),
                    Command::CloseArchive => action.as_any().is::<CloseArchive>(),
                    Command::Close => action.as_any().is::<CloseWindow>(),
                    Command::Quit => action.as_any().is::<QuitQuark>(),
                    Command::Minimize => action.as_any().is::<MinimizeWindow>(),
                    Command::Zoom => action.as_any().is::<ZoomWindow>(),
                };
                assert!(valid, "{}", command.label());
            }
        }
    }

    #[test]
    fn save_dialog_suggestion_is_a_plain_bounded_name() {
        assert_eq!(suggested_filename("readme.txt"), "readme.txt");
        assert_eq!(suggested_filename("CON.txt"), "Extracted-file");
        assert_eq!(suggested_filename("..."), "Extracted-file");
        assert!(!suggested_filename("folder/name.txt").contains('/'));
        assert!(suggested_filename(&"é".repeat(200)).len() <= 160);
    }

    #[test]
    fn file_urls_are_local_and_decoded_once() {
        assert!(local_file_url("https://example.com/a.zip").is_err());
        assert!(local_file_url("file://example.com/a.zip").is_err());
        assert!(local_file_url("file:///a.zip?q=1").is_err());
        #[cfg(windows)]
        let url = "file:///C:/test/a%2520b.zip";
        #[cfg(not(windows))]
        let url = "file:///test/a%2520b.zip";
        assert_eq!(
            local_file_url(url).unwrap().file_name().unwrap(),
            "a%20b.zip"
        );
    }
}

#[cfg(test)]
mod file_url_tests {
    use super::local_file_url;

    #[test]
    fn rejects_nonlocal_or_ambiguous_urls() {
        for value in [
            "https://example.com/archive.zip",
            "file://server/share/archive.zip",
            "file://user:pass@localhost/archive.zip",
            "file:///archive.zip?query=1",
            "file:///archive.zip#fragment",
            "file:///C:/temp/bad%00archive.zip",
        ] {
            assert!(local_file_url(value).is_err(), "{value}");
        }
    }

    #[test]
    fn decodes_literal_percent_and_spaces_once() {
        #[cfg(windows)]
        let url = "file:///C:/test/archive%252e%20file.zip";
        #[cfg(not(windows))]
        let url = "file:///test/archive%252e%20file.zip";
        let path = local_file_url(url).unwrap();
        assert!(path.is_absolute());
        assert_eq!(path.file_name().unwrap(), "archive%2e file.zip");
    }
}

//! GPUI 0.2.2 desktop frontend. All filesystem-affecting actions are requests
//! to the shared backend; the UI never opens/creates/extracts archive files.
use crate::commands::{Command, CommandState, MenuGroup};
use crate::layout::{
    browser_navigation, preview_lines, preview_width, BrowserLayout, BrowserNavigation,
    PreviewPlacement, PreviewPreference,
};
use crate::search::SearchEditor;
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

const BG: u32 = 0x111418;
const PANEL: u32 = 0x181c21;
const SURFACE: u32 = 0x20252c;
const LINE: u32 = 0x303640;
const CONTROL_BORDER: u32 = 0x8392a5;
const FOCUS_BORDER: u32 = 0xe9edf3;
const FOCUS_BG: u32 = 0x31445d;
const TEXT: u32 = 0xe9edf3;
const MUTED: u32 = 0x9aa8bb;
const ACCENT: u32 = 0x70a9fa;
const ACCENT_BG: u32 = 0x203754;
const ERROR: u32 = 0xff9b9b;
const SUCCESS: u32 = 0x85d5a3;
const WARNING: u32 = 0xf4c477;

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
    let invalid = || UiError::new(ErrorKind::Invalid, "Only local file URLs are accepted");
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
    let initial = startup_path(std::env::args_os().skip(1))?;
    let queue: OpenQueue = Rc::new(RefCell::new(VecDeque::new()));
    if let Some(path) = initial {
        queue.borrow_mut().push_back(Ok(path));
    }

    let app = Application::new();
    {
        let queue = queue.clone();
        app.on_open_urls(move |urls| {
            // One window / one archive. Never silently discard additional files.
            let event = if urls.len() == 1 {
                local_file_url(&urls[0])
            } else {
                Err(UiError::new(
                    ErrorKind::Invalid,
                    "Open one archive at a time",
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
        let bounds = Bounds::centered(None, size(px(1080.), px(720.)), cx);
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(500.))),
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title(if probe {
                    "Quark · development shell"
                } else {
                    "Quark"
                });
                cx.new(|cx| Desktop::new(backend, queue, probe, window, cx))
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
    dialog: bool,
    extraction_preset: ExtractionPreset,
    close_blocked: bool,
    menu_group: Option<MenuGroup>,
    probe: bool,
    preview_lines: Vec<String>,
    preview_preference: PreviewPreference,
    preview_horizontal: ScrollHandle,
    preview_vertical: UniformListScrollHandle,
    last_progress: Option<(JobId, Progress)>,
}

impl Desktop {
    fn new(
        backend: Arc<dyn Backend>,
        queue: OpenQueue,
        probe: bool,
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
        let browser_focus = cx.focus_handle().tab_index(0).tab_stop(true);
        window.focus(&browser_focus);
        Self {
            backend,
            model: UiModel::default(),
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
            dialog: false,
            extraction_preset: ExtractionPreset::default(),
            close_blocked: false,
            menu_group: None,
            probe,
            preview_lines: Vec::new(),
            preview_preference: PreviewPreference::Auto,
            preview_horizontal: ScrollHandle::new(),
            preview_vertical: UniformListScrollHandle::new(),
            last_progress: None,
        }
    }

    fn command_state(&self, search_focused: bool) -> CommandState {
        CommandState {
            probe: self.probe,
            dialog: self.dialog,
            writing: self.model.is_busy(JobClass::Write),
            opening: self.model.is_opening(),
            archive: self.model.session().is_some(),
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
            Command::Find => window.focus(&self.search_focus),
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
                for class in [JobClass::Write, JobClass::Browse, JobClass::Preview] {
                    self.model.cancel(class);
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
        if self.close_blocked && self.command_state(false).allows(Command::Close) {
            self.close_blocked = false;
            cx.notify();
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
                        "Finish the current operation before opening another archive",
                    ),
                    cx,
                ),
                Err(error) => self.error(error, cx),
            }
        }
    }

    fn error(&mut self, error: UiError, cx: &mut Context<Self>) {
        self.model.notice = Some(Notice::Error(error));
        cx.notify();
    }

    fn start(&mut self, request: Request, cx: &mut Context<Self>) {
        if self.probe {
            self.error(
                UiError::new(
                    ErrorKind::Unsupported,
                    "Development shell: archive engine is not connected",
                ),
                cx,
            );
            return;
        }
        match self.model.start(request) {
            Err(error) => self.error(error, cx),
            Ok(job) => {
                if matches!(
                    &job.request,
                    Request::Open { .. } | Request::Browse { .. } | Request::Search { .. }
                ) {
                    self.cursor = 0;
                    self.row_scroll = UniformListScrollHandle::new();
                }
                if self.model.preview.is_none() {
                    self.preview_lines.clear();
                    self.preview_horizontal = ScrollHandle::new();
                    self.preview_vertical = UniformListScrollHandle::new();
                }
                let backend = self.backend.clone();
                let executor = cx.background_executor().clone();
                let id = job.id;
                let work =
                    executor.spawn(async move { backend.execute(job.request, &job.control) });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let opened = match &result {
                        Ok(Response::Opened(archive)) => Some(archive.session),
                        _ => None,
                    };
                    let _ = this.update(cx, |view, cx| {
                        if view.model.finish(id, result) {
                            if opened.is_some() && view.model.session() == opened {
                                // A new archive starts with a clear search field,
                                // not the previous archive's unrelated filter.
                                view.query.clear();
                                view.search_scroll = px(0.);
                                view.search_layout = None;
                            }
                            view.preview_lines = view
                                .model
                                .preview
                                .as_ref()
                                .map(|p| preview_lines(&render_preview(&p.bytes)))
                                .unwrap_or_default();
                            cx.notify();
                        }
                    });
                })
                .detach();
                cx.notify();
            }
        }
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
        let pick = cx.prompt_for_paths(Self::prompt_options(
            true,
            false,
            false,
            "Choose a ZIP archive",
        ));
        cx.spawn(async move |this, cx| {
            let result = pick.await;
            let _ = this.update(cx, |view, cx| {
                view.dialog = false;
                match result {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => view.start(
                        Request::Open {
                            path: paths[0].clone(),
                        },
                        cx,
                    ),
                    Ok(Ok(None)) => cx.notify(),
                    _ => view.error(
                        UiError::new(ErrorKind::Io, "Could not select one archive"),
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
                CreatePreset::Standard => "Choose files for a new ZIP",
                CreatePreset::Fast => "Choose files for a fast ZIP (larger archive possible)",
                CreatePreset::ExperimentalFast => {
                    "Choose files for Experimental Fast (may be slower or larger than Fast)"
                }
                CreatePreset::Store => {
                    "Choose files for a ZIP without compression (much larger archive possible)"
                }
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
                        UiError::new(ErrorKind::Io, "Could not select input files"),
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
                CreatePreset::Standard => "Choose folders for a new ZIP",
                CreatePreset::Fast => "Choose folders for a fast ZIP (larger archive possible)",
                CreatePreset::ExperimentalFast => {
                    "Choose folders for Experimental Fast (may be slower or larger than Fast)"
                }
                CreatePreset::Store => {
                    "Choose folders for a ZIP without compression (much larger archive possible)"
                }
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
                        UiError::new(ErrorKind::Io, "Could not select input folders"),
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
                        UiError::new(ErrorKind::Io, "Could not choose an output path"),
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
            "Mixed ZIP 1/2: choose files for balanced compression",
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
                        UiError::new(ErrorKind::Io, "Could not select balanced inputs"),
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
            "Mixed ZIP 2/2: choose already-compressed files to store (archive may be much larger)",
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
                        UiError::new(ErrorKind::Io, "Could not select stored inputs"),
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
                        UiError::new(ErrorKind::Io, "Could not choose an output path"),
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

    fn extract_dialog(&mut self, all: bool, cx: &mut Context<Self>) {
        let Some(session) = self.model.session() else {
            return;
        };
        if self.dialog
            || self.probe
            || self.model.is_busy(JobClass::Write)
            || self.model.is_opening()
        {
            return;
        }
        let selection = if all {
            Selection::All
        } else {
            if let Some(row) = self.model.single_file_selection() {
                if let RowTarget::Entry(entry) = row.target {
                    let suggestion = suggested_filename(&row.name);
                    self.extract_file_dialog(session, entry, suggestion, cx);
                    return;
                }
            }
            let targets = self.model.selected.iter().copied().collect::<Vec<_>>();
            if targets.is_empty() {
                return;
            }
            Selection::Targets(targets)
        };
        let preset = self.extraction_preset;
        self.dialog = true;
        let pick = cx.prompt_for_paths(Self::prompt_options(
            false,
            true,
            false,
            "Choose parent folder for extraction (a new folder will be created)",
        ));
        cx.spawn(async move |this, cx| {
            let result = pick.await;
            let _ = this.update(cx, |view, cx| {
                view.dialog = false;
                match result {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => view.start(
                        Request::Extract {
                            session,
                            selection,
                            destination: paths[0].clone(),
                            preset,
                        },
                        cx,
                    ),
                    Ok(Ok(None)) => cx.notify(),
                    _ => view.error(
                        UiError::new(ErrorKind::Io, "Could not choose extraction destination"),
                        cx,
                    ),
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn extract_file_dialog(
        &mut self,
        session: SessionId,
        entry: EntryId,
        suggestion: String,
        cx: &mut Context<Self>,
    ) {
        self.dialog = true;
        let directory = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let save = cx.prompt_for_new_path(&directory, Some(&suggestion));
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |view, cx| {
                view.dialog = false;
                match result {
                    Ok(Ok(Some(output))) => view.start(
                        Request::ExtractFile {
                            session,
                            entry,
                            output,
                        },
                        cx,
                    ),
                    Ok(Ok(None)) => cx.notify(),
                    _ => view.error(
                        UiError::new(ErrorKind::Io, "Could not choose a file output path"),
                        cx,
                    ),
                }
            });
        })
        .detach();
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
        if self.dialog || self.model.is_opening() {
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
                self.preview_lines.clear();
                self.preview_preference = PreviewPreference::Shown;
                if let Some(session) = self.model.session() {
                    self.start(
                        Request::Preview {
                            session,
                            entry,
                            limit: PREVIEW_LIMIT,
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
        if modifiers.control || modifiers.platform {
            // Standard shortcuts are registered as GPUI actions.
            return;
        }
        if key == "escape" && self.menu_group.take().is_some() {
            window.focus(&self.browser_focus);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // Ordinary printable keys are handled by the platform input handler
        // while the search field owns focus, never by browser navigation.
        if key == "tab" {
            if modifiers.shift {
                window.focus_prev();
            } else {
                window.focus_next();
            }
            cx.stop_propagation();
            return;
        }
        if !self.browser_focus.is_focused(window) {
            return;
        }
        let count = self.model.page.as_ref().map_or(0, |p| p.rows.len());
        if let Some(navigation) = browser_navigation(key, self.cursor, count) {
            match navigation {
                BrowserNavigation::Move(cursor) => {
                    let strategy = if cursor < self.cursor {
                        ScrollStrategy::Top
                    } else {
                        ScrollStrategy::Bottom
                    };
                    self.cursor = cursor;
                    self.row_scroll.scroll_to_item(cursor, strategy);
                }
                BrowserNavigation::PreviousPage => self.advance(false, cx),
                BrowserNavigation::NextPage => self.advance(true, cx),
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        match key {
            "enter" => self.activate_row(self.cursor, modifiers.shift, cx),
            "space" if modifiers.shift => self.toggle_row(self.cursor, cx),
            "space" => {
                if self
                    .model
                    .page
                    .as_ref()
                    .and_then(|p| p.rows.get(self.cursor))
                    .is_some_and(|row| row.supported && matches!(row.target, RowTarget::Entry(_)))
                {
                    self.activate_row(self.cursor, false, cx);
                }
            }
            "escape" => {
                for class in [JobClass::Write, JobClass::Browse, JobClass::Preview] {
                    self.model.cancel(class);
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
                    self.search(0, cx);
                    window.focus(&self.browser_focus);
                }
                "escape" => {
                    self.query.clear();
                    self.search(0, cx);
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
        canvas(
            move |bounds, window, cx| {
                let view = entity.read(cx);
                let focused = view.search_focus.is_focused(window);
                let query = view.query.text();
                let placeholder = query.is_empty();
                let display = SharedString::from(if placeholder {
                    "Search archive".to_owned()
                } else {
                    query.to_owned()
                });
                let style = window.text_style();
                let run = TextRun {
                    len: display.len(),
                    font: style.font(),
                    color: rgb(if placeholder { MUTED } else { TEXT }).into(),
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
                                color: Some(rgb(ACCENT).into()),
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
                        window.paint_quad(fill(highlight, rgb(ACCENT_BG)));
                    }
                    let _ = layout
                        .line
                        .paint(layout.origin, bounds.size.height, window, cx);
                    if focused {
                        let x = layout.x_for_index(caret);
                        window.paint_quad(fill(
                            Bounds::new(point(x, bounds.top()), size(px(1.), bounds.size.height)),
                            rgb(ACCENT),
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

    fn row_element(
        &self,
        index: usize,
        show_method: bool,
        list_focused: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let row = &self.model.page.as_ref().expect("list page").rows[index];
        let selected = self.model.selected.contains(&row.target);
        let support = row.supported;
        let active = index == self.cursor;
        let indicator = row_cursor_border(active, list_focused);
        let folder = matches!(row.target, RowTarget::Folder(_));
        let label = if folder { "DIR" } else { "FILE" };
        let key = match row.target {
            RowTarget::Folder(id) => format!("folder-{id}"),
            RowTarget::Entry(id) => format!("entry-{id}"),
        };
        let color = if selected {
            ACCENT_BG
        } else if active {
            SURFACE
        } else {
            BG
        };
        div()
            .id(SharedString::from(key))
            .w_full()
            .h(px(50.))
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .bg(rgb(color))
            .border_l_2()
            .border_b_1()
            .border_color(rgb(indicator))
            .hover(|s| s.bg(rgb(0x29313c)))
            .cursor_pointer()
            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                if !event.standard_click() {
                    return;
                }
                window.focus(&view.browser_focus);
                let modifiers = event.modifiers();
                view.activate_row(
                    index,
                    modifiers.control || modifiers.platform || modifiers.shift,
                    cx,
                );
            }))
            .child(
                div()
                    .id("row-selection")
                    .w(px(22.))
                    .h(px(22.))
                    .flex_shrink_0()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(if selected { ACCENT } else { CONTROL_BORDER }))
                    .bg(rgb(if selected { ACCENT_BG } else { SURFACE }))
                    .text_color(rgb(if support { ACCENT } else { MUTED }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if selected { "✓" } else { " " })
                    .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                        if event.standard_click() {
                            window.focus(&view.browser_focus);
                            if support {
                                view.toggle_row(index, cx);
                            }
                            cx.stop_propagation();
                        }
                    })),
            )
            .child(
                div()
                    .w(px(46.))
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .text_xs()
                    .text_color(rgb(if folder { ACCENT } else { MUTED }))
                    .bg(rgb(SURFACE))
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .child(SharedString::from(row.name.clone())),
                    )
                    .child(div().truncate().text_xs().text_color(rgb(MUTED)).child(
                        SharedString::from(if !support && !show_method {
                            if row.detail.is_empty() {
                                "Unsupported".to_owned()
                            } else {
                                format!("Unsupported · {}", row.detail)
                            }
                        } else {
                            row.detail.clone()
                        }),
                    )),
            )
            .child(
                div()
                    .w(px(90.))
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(row.size.map(format_size).unwrap_or_else(|| "—".into())),
            )
            .children(show_method.then(|| {
                div()
                    .w(px(76.))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(rgb(if row.supported { MUTED } else { ERROR }))
                    .child(if row.supported {
                        row.method.clone().unwrap_or_default()
                    } else {
                        "Unsupported".into()
                    })
            }))
            .child(if folder {
                "›"
            } else if selected {
                "●"
            } else {
                " "
            })
    }

    fn windows_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        // GPUI 0.2.2 stores Windows app-menu metadata without displaying a
        // Win32 menu bar. This keyboard-focusable in-window bar uses the same
        // guarded commands. On macOS the system menu is used instead.
        let state = self.command_state(self.menu_group == Some(MenuGroup::Edit));
        div()
            .w_full()
            .flex()
            .flex_col()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .px_3()
                    .py_1()
                    .children(MenuGroup::ALL.into_iter().map(|group| {
                        button(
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

    fn toolbar(&self, layout: BrowserLayout, cx: &Context<Self>) -> impl IntoElement {
        let write = self.model.is_busy(JobClass::Write);
        let enabled = !self.probe && !self.dialog && !write;
        let has_archive = self.model.session().is_some() && !self.model.is_opening();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child("Quark"),
                            )
                            .child(div().text_xs().text_color(rgb(MUTED)).child("ZIP / ZIP64")),
                    )
                    .child(button(
                        "preview-toggle",
                        if layout.preview == PreviewPlacement::Hidden {
                            "Show preview"
                        } else {
                            "Hide preview"
                        },
                        false,
                        true,
                        cx.listener(move |view, _, _, cx| {
                            view.preview_preference = layout.toggle();
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if self.probe { ERROR } else { MUTED }))
                            .child(if self.probe {
                                "Development shell · backend disconnected"
                            } else {
                                "Local archive browser"
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(button(
                        "open",
                        "Open",
                        true,
                        self.command_state(false).allows(Command::Open),
                        cx.listener(|v, _, window, cx| v.run_command(Command::Open, window, cx)),
                    ))
                    .child(button(
                        "create",
                        "New ZIP",
                        false,
                        self.command_state(false).allows(Command::Create),
                        cx.listener(|v, _, window, cx| v.run_command(Command::Create, window, cx)),
                    ))
                    .child(button(
                        "create-folder",
                        "ZIP folder",
                        false,
                        self.command_state(false).allows(Command::CreateFolder),
                        cx.listener(|v, _, window, cx| {
                            v.run_command(Command::CreateFolder, window, cx)
                        }),
                    ))
                    .child(button(
                        "extract-selected",
                        "Extract selected",
                        false,
                        enabled && has_archive && !self.model.selected.is_empty(),
                        cx.listener(|v, _, _, cx| v.extract_dialog(false, cx)),
                    ))
                    .child(button(
                        "extract-all",
                        "Extract all",
                        false,
                        enabled && has_archive,
                        cx.listener(|v, _, _, cx| v.extract_dialog(true, cx)),
                    ))
                    .child(div().flex_1())
                    .child(button(
                        "cancel",
                        "Cancel",
                        false,
                        self.command_state(false).allows(Command::Cancel),
                        cx.listener(|v, _, window, cx| v.run_command(Command::Cancel, window, cx)),
                    )),
            )
            .when(has_archive, |toolbar| toolbar.child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(button(
                        "extraction-durability",
                        if self.extraction_preset == ExtractionPreset::SyncEachFile { "Sync each file: On" } else { "Sync each file: Off" },
                        self.extraction_preset == ExtractionPreset::SyncEachFile,
                        enabled,
                        cx.listener(|v, _, _, cx| v.toggle_extraction_durability(cx)),
                    ).on_key_down(cx.listener(|v, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            v.toggle_extraction_durability(cx);
                            cx.stop_propagation();
                        }
                    })))
                    .child(div().flex_1().min_w(px(220.)).text_xs().text_color(rgb(MUTED)).child(
                        "Multi-file extraction: OS-buffered is faster, but power loss may lose data and delayed writeback errors may not be reported. Marked extractions or those with fewer than two files always synchronize; no mode guarantees crash recovery.",
                    )),
            ))
    }

    fn nav(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                    "Archive".into()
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
                        .border_color(rgb(BG))
                        .focus(|style| style.border_color(rgb(FOCUS_BORDER)).bg(rgb(FOCUS_BG)))
                        .text_sm()
                        .text_color(rgb(ACCENT))
                        .cursor_pointer()
                        .on_click(cx.listener(move |v, _, window, cx| {
                            if crumb_enabled {
                                // Navigating can remove the focused breadcrumb.
                                window.focus(&v.browser_focus);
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
                    .text_color(rgb(MUTED))
                    .child("No archive selected"),
            );
        }
        let search_enabled =
            self.model.session().is_some() && !self.dialog && !self.model.is_opening();
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .p_3()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(crumbs)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("search-input")
                            .track_focus(&self.search_focus)
                            .tab_index(0)
                            .tab_stop(true)
                            .h(px(34.))
                            .w(px(230.))
                            .flex()
                            .items_center()
                            .px_3()
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(LINE))
                            .bg(rgb(SURFACE))
                            .focus(|s| s.border_color(rgb(ACCENT)))
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::search_mouse_down))
                            .on_key_down(cx.listener(Self::search_keys))
                            .child(self.search_text(cx)),
                    )
                    .child(button(
                        "search",
                        "Search",
                        false,
                        search_enabled,
                        cx.listener(|v, _, _, cx| v.search(0, cx)),
                    )),
            )
    }

    fn file_panel(&self, layout: BrowserLayout, cx: &Context<Self>) -> impl IntoElement {
        let count = self.model.page.as_ref().map_or(0, |p| p.rows.len());
        let page = self.model.page.as_ref();
        let info = page
            .map(|p| {
                let start = if p.rows.is_empty() { 0 } else { p.offset + 1 };
                format!(
                    "{}–{} of {} · {} selected",
                    start,
                    p.offset + p.rows.len(),
                    p.total,
                    self.model.selected.len()
                )
            })
            .unwrap_or_else(|| "No files".into());
        let enabled = !self.model.is_busy(JobClass::Browse);
        let show_method = layout.show_method_column();
        let mut panel = div().flex_1().min_w_0().min_h_0().flex().flex_col().child(
            div()
                .h(px(32.))
                .flex()
                .items_center()
                .px_3()
                .gap_3()
                .bg(rgb(PANEL))
                .text_xs()
                .text_color(rgb(MUTED))
                .child(div().w(px(22.)).child("SEL"))
                .child(div().w(px(46.)).child("TYPE"))
                .child(div().flex_1().child("NAME"))
                .child(div().w(px(90.)).child("SIZE"))
                .children(show_method.then(|| div().w(px(76.)).child("METHOD"))),
        );

        if count == 0 {
            let title = if self.model.is_busy(JobClass::Browse) {
                "Opening archive…"
            } else if self.model.archive.is_some() {
                "No entries here"
            } else if self.probe {
                "Quark development shell"
            } else {
                "Open a ZIP archive"
            };
            let subtitle = if self.probe {
                "Archive operations disabled; real engine integration pending."
            } else if self.model.archive.is_some() {
                "Try a different folder or search."
            } else {
                "Choose Open or drop one archive into the window."
            };
            panel = panel.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(div().text_xl().text_color(rgb(TEXT)).child(title))
                    .child(div().text_sm().text_color(rgb(MUTED)).child(subtitle)),
            );
        } else {
            panel = panel.child(
                uniform_list(
                    "archive-list",
                    count,
                    cx.processor(move |view, range: std::ops::Range<usize>, window, cx| {
                        let list_focused = view.browser_focus.is_focused(window);
                        range
                            .map(|index| view.row_element(index, show_method, list_focused, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(self.row_scroll.clone())
                .flex_1()
                .h_full(),
            );
        }
        panel.child(
            div()
                .h(px(44.))
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .px_3()
                .border_t_1()
                .border_color(rgb(LINE))
                .child(div().text_xs().text_color(rgb(MUTED)).child(info))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button(
                            "previous",
                            "Previous",
                            false,
                            enabled && page.and_then(BrowserPage::previous_offset).is_some(),
                            cx.listener(|v, _, _, cx| v.advance(false, cx)),
                        ))
                        .child(button(
                            "next",
                            "Next",
                            false,
                            enabled && page.and_then(BrowserPage::next_offset).is_some(),
                            cx.listener(|v, _, _, cx| v.advance(true, cx)),
                        )),
                ),
        )
    }

    fn preview_panel(&self, layout: BrowserLayout, cx: &Context<Self>) -> impl IntoElement {
        let label = self
            .model
            .preview
            .as_ref()
            .map(|p| {
                format!(
                    "{} bytes · {}",
                    p.bytes.len(),
                    if p.truncated {
                        "Partial preview · CRC not verified"
                    } else if p.crc_verified {
                        "CRC verified"
                    } else {
                        "CRC not verified"
                    }
                )
            })
            .unwrap_or_else(|| {
                if self.model.is_busy(JobClass::Preview) {
                    "Reading prefix…".into()
                } else {
                    "Select a supported file".into()
                }
            });
        let preview_count = self.preview_lines.len();
        let panel_width = match layout.preview {
            PreviewPlacement::Side { width } => width,
            _ => layout.list_width,
        };
        let content_width = preview_width(&self.preview_lines, panel_width);
        let horizontal = content_width > panel_width;
        let panel = div()
            .min_h_0()
            .min_w_0()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(rgb(PANEL))
            .border_color(rgb(LINE));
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
                    .border_color(rgb(LINE))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Preview"),
                    )
                    .child(div().flex_1())
                    .children(horizontal.then(|| {
                        div()
                            .flex()
                            .gap_1()
                            .child(button(
                                "preview-left",
                                "Left",
                                false,
                                true,
                                cx.listener(|view, _, _, cx| {
                                    view.scroll_preview_horizontal(false, cx);
                                }),
                            ))
                            .child(button(
                                "preview-right",
                                "Right",
                                false,
                                true,
                                cx.listener(|view, _, _, cx| {
                                    view.scroll_preview_horizontal(true, cx);
                                }),
                            ))
                    })),
            )
            .child(div().p_3().text_xs().text_color(rgb(MUTED)).child(label))
            .child(if preview_count == 0 {
                div()
                    .flex_1()
                    .p_3()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Text and hex previews appear here.")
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
                                            .text_color(rgb(TEXT))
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

    fn status(&self) -> impl IntoElement {
        let (label, color) = if let Some(job) = self.model.job(JobClass::Write) {
            let p = job.control.progress();
            let cancel = job.control.is_cancelled();
            let label = if cancel {
                "Cancelling… waiting for operation to finish".into()
            } else {
                format!(
                    "{} · {}{}",
                    if p.phase.is_empty() {
                        "Working"
                    } else {
                        &p.phase
                    },
                    format_size(p.completed_bytes),
                    p.total_bytes
                        .map(|n| format!(" / {}", format_size(n)))
                        .unwrap_or_default()
                )
            };
            (label, ACCENT)
        } else if let Some(notice) = &self.model.notice {
            match notice {
                Notice::Error(e) => (e.message.clone(), ERROR),
                Notice::Cancelled => ("Operation cancelled".into(), MUTED),
                Notice::Completed(c) => (
                    format!("Completed · {} entries · {}", c.entries, c.output.display()),
                    SUCCESS,
                ),
            }
        } else if self.model.is_busy(JobClass::Browse) {
            ("Reading archive…".into(), ACCENT)
        } else if let Some(archive) = &self.model.archive {
            (
                format!("{} · {} entries", archive.name, archive.entry_count),
                MUTED,
            )
        } else {
            ("Ready".into(), MUTED)
        };
        let progress = self.model.job(JobClass::Write).and_then(|job| {
            let p = job.control.progress();
            p.total_bytes.filter(|&total| total > 0).map(|total| {
                let fraction = (p.completed_bytes as f64 / total as f64).clamp(0.0, 1.0);
                (fraction as f32, job.control.is_cancelled())
            })
        });
        let mut warnings = match &self.model.notice {
            Some(Notice::Completed(c)) if !self.model.is_busy(JobClass::Write) => {
                c.warnings.clone()
            }
            _ => Vec::new(),
        };
        if self.close_blocked {
            warnings.insert(
                0,
                if self.dialog {
                    "Close the file dialog before closing Quark.".to_owned()
                } else {
                    "An output operation is active. Finish it or use Cancel, then close Quark."
                        .to_owned()
                },
            );
        }
        if let Some(archive) = &self.model.archive {
            if archive.unsupported_entries > 0 {
                warnings.insert(
                    0,
                    format!(
                        "{} unsupported entries in this archive. Extracting them is not available.",
                        archive.unsupported_entries,
                    ),
                );
            }
        }
        div()
            .w_full()
            .min_h(px(34.))
            .max_h(px(144.))
            .flex_shrink_0()
            .id("operation-status")
            .overflow_y_scroll()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .child(
                div()
                    .min_w_0()
                    .text_xs()
                    .text_color(rgb(color))
                    .child(label),
            )
            .children(progress.map(|(fraction, cancelled)| {
                div()
                    .mt_1()
                    .h(px(4.))
                    .w_full()
                    .bg(rgb(SURFACE))
                    .rounded_md()
                    .overflow_hidden()
                    .child(div().h_full().w(relative(fraction)).bg(rgb(if cancelled {
                        WARNING
                    } else {
                        ACCENT
                    })))
            }))
            .children(warnings.into_iter().map(|warning| {
                div()
                    .min_w_0()
                    .text_xs()
                    .text_color(rgb(WARNING))
                    .child(format!("Warning: {warning}"))
            }))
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
        let state = self.command_state(self.search_focus.is_focused(window));
        let viewport = window.viewport_size();
        let layout = BrowserLayout::new(
            viewport.width.into(),
            viewport.height.into(),
            self.preview_preference,
        );
        let body = div().flex_1().min_h_0().min_w_0().flex();
        let body = if matches!(layout.preview, PreviewPlacement::Below { .. }) {
            body.flex_col()
        } else {
            body
        };
        let body = body.child(self.file_panel(layout, cx));
        let body = if layout.preview == PreviewPlacement::Hidden {
            body
        } else {
            body.child(self.preview_panel(layout, cx))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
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
            .on_drop(cx.listener(|view, paths: &ExternalPaths, _, cx| {
                if view.command_state(false).accepts_drop(paths.paths().len()) {
                    view.start(
                        Request::Open {
                            path: paths.paths()[0].clone(),
                        },
                        cx,
                    );
                } else {
                    view.error(
                        UiError::new(
                            ErrorKind::Invalid,
                            if paths.paths().len() != 1 {
                                "Drop exactly one archive at a time"
                            } else {
                                "Finish the current operation before opening another archive"
                            },
                        ),
                        cx,
                    );
                }
            }))
            .children(cfg!(target_os = "windows").then(|| self.windows_menu(cx)))
            .child(self.toolbar(layout, cx))
            .child(self.nav(window, cx))
            .child(body)
            .child(self.status())
    }
}

fn newly_focused_crumb(previous: Option<usize>, current: Option<usize>) -> Option<usize> {
    current.filter(|index| Some(*index) != previous)
}

fn row_cursor_border(active: bool, list_focused: bool) -> u32 {
    if active && list_focused {
        FOCUS_BORDER
    } else {
        LINE
    }
}

fn button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let bg = if primary && enabled {
        ACCENT_BG
    } else {
        SURFACE
    };
    div()
        .id(id)
        .focusable()
        .tab_index(0)
        .tab_stop(enabled)
        .focus(|style| style.border_color(rgb(FOCUS_BORDER)).bg(rgb(FOCUS_BG)))
        .h(px(34.))
        .px_3()
        .rounded_md()
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(if primary && enabled { ACCENT } else { LINE }))
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(rgb(if enabled { TEXT } else { MUTED }))
        .when(enabled, |style| style.cursor_pointer())
        .hover(move |style| {
            if enabled {
                style.bg(rgb(0x2d4056))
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

fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1024.;
    let mut unit = "KiB";
    for next in ["MiB", "GiB", "TiB"] {
        if size < 1024. {
            break;
        }
        size /= 1024.;
        unit = next;
    }
    format!("{size:.1} {unit}")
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
        for surface in [BG, PANEL, SURFACE, ACCENT_BG, 0x29313c, FOCUS_BG] {
            assert!(contrast(FOCUS_BORDER, surface) >= 3.0);
            assert!(contrast(CONTROL_BORDER, surface) >= 3.0);
        }
        assert_ne!(FOCUS_BORDER, ACCENT);
        assert_ne!(FOCUS_BG, ACCENT_BG);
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
        assert_eq!(row_cursor_border(true, true), FOCUS_BORDER);
        assert_eq!(row_cursor_border(true, false), LINE);
        assert_eq!(row_cursor_border(false, true), LINE);
        assert_eq!(row_cursor_border(false, false), LINE);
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

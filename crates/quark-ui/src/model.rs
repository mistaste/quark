use crate::format_contract::{
    self, AdditionalCreateIntent, ArchiveKind, CreateKind, FormatCatalog, FormatExtracted,
    FormatOpened, FormatVerified, OutputMode, PreviewIntegrity, VerifiedIntegrity,
};
use std::{
    collections::{BTreeSet, VecDeque},
    fmt,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Instant, SystemTime},
};

#[path = "workspace.rs"]
mod workspace;
use workspace::Workspace;
pub use workspace::*;
#[path = "workspace_persistence.rs"]
mod workspace_persistence;
pub use workspace_persistence::*;

pub type SessionId = u64;
pub type EntryId = u64;
pub type FolderId = u64;
pub type JobId = u64;

pub const PAGE_LIMIT: usize = 256;
pub const PREVIEW_LIMIT: usize = 64 * 1024;
pub const QUERY_LIMIT: usize = 1024;
pub const IMAGE_INPUT_LIMIT: usize = 4 * 1024 * 1024;
pub const IMAGE_DIMENSION_LIMIT: u32 = 2048;
pub const IMAGE_PIXEL_LIMIT: u64 = 4 * 1024 * 1024;
pub const IMAGE_RGBA_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ErrorKind {
    Cancelled,
    Unsupported,
    Invalid,
    Io,
    Security,
    Internal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UiError {
    pub kind: ErrorKind,
    pub message: String,
    source_changed: bool,
}

impl UiError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            source_changed: false,
        }
    }

    /// Typed transient hint from the original ZIP source guard; never inferred from prose.
    pub fn with_source_change(mut self, changed: bool) -> Self {
        self.source_changed = changed;
        self
    }
    pub fn presentation(&self) -> String {
        use crate::i18n::{known_label, tr, Key};
        if self.source_changed {
            return format!("{}\n{}: {}", tr(Key::K453), tr(Key::K449), self.message);
        }
        if let Some(label) = known_label(&self.message) {
            return label.to_owned();
        }
        let summary = match self.kind {
            ErrorKind::Cancelled => Key::K391,
            ErrorKind::Unsupported => Key::K444,
            ErrorKind::Invalid => Key::K445,
            ErrorKind::Io => Key::K446,
            ErrorKind::Security => Key::K447,
            ErrorKind::Internal => Key::K448,
        };
        format!("{}\n{}: {}", tr(summary), tr(Key::K449), self.message)
    }
    fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Invalid, message)
    }

    fn protocol(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Internal, message)
    }
}

impl fmt::Display for UiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UiError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum RowTarget {
    Folder(FolderId),
    Entry(EntryId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserRow {
    pub target: RowTarget,
    /// Decoded, escaped presentation string. Never use it as a filesystem path.
    pub name: String,
    /// Full decoded presentation path for search results, or empty if unnecessary.
    pub detail: String,
    pub size: Option<u64>,
    pub compressed_size: Option<u64>,
    pub method: Option<String>,
    /// Encrypted or unsupported entries cannot be previewed/extracted.
    pub supported: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Crumb {
    pub folder: FolderId,
    pub label: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Location {
    Folder(FolderId),
    Search(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserPage {
    pub session: SessionId,
    pub location: Location,
    pub breadcrumbs: Vec<Crumb>,
    pub rows: Vec<BrowserRow>,
    pub offset: usize,
    pub total: usize,
}

impl BrowserPage {
    pub fn next_offset(&self) -> Option<usize> {
        let next = self.offset.checked_add(self.rows.len())?;
        (next < self.total).then_some(next)
    }

    pub fn previous_offset(&self) -> Option<usize> {
        (self.offset > 0).then(|| self.offset.saturating_sub(PAGE_LIMIT))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenedArchive {
    pub session: SessionId,
    pub name: String,
    /// Actual stored length from accepted held source metadata, if observed.
    pub size: Option<u64>,
    pub entry_count: usize,
    pub unsupported_entries: usize,
    pub root: FolderId,
    pub page: BrowserPage,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArchiveInfo {
    /// Absent only for the established ZIP session route.
    pub format: Option<FormatOpened>,
    pub session: SessionId,
    pub name: String,
    pub entry_count: usize,
    pub unsupported_entries: usize,
    pub root: FolderId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Preview {
    pub session: SessionId,
    pub entry: EntryId,
    /// Original decompressed prefix; UI decides text/hex and escapes controls.
    pub bytes: Vec<u8>,
    pub truncated: bool,
    /// True only when the backend reached EOF and verified size and CRC.
    pub crc_verified: bool,
}

/// Complete ZIP entry bytes were verified before this static image was decoded.
/// Native RGBA pixels only; no EXIF, embedded data, encoded bytes, or remote URL.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedImage {
    pub session: SessionId,
    pub entry: EntryId,
    pub width: u32,
    pub height: u32,
    pub source_bytes: u64,
    pub pixels_rgba: Arc<[u8]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verification {
    pub session: SessionId,
    /// Number of fully verified regular file entries.
    pub files: usize,
    pub bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Selection {
    All,
    Entries(Vec<EntryId>),
    Targets(Vec<RowTarget>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Completed {
    /// Actual published output, supplied exclusively by the backend after success.
    pub output: PathBuf,
    pub entries: usize,
    pub bytes: u64,
    /// Non-fatal issues after publication, such as temporary file cleanup.
    pub warnings: Vec<String>,
}

/// An explicit archive creation choice. Ordinary creation remains Standard.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CreatePreset {
    Standard,
    Parallel,
    Fast,
    ExperimentalFast,
    Store,
}

/// The requested durability; the backend may require strict synchronization.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExtractionPreset {
    #[default]
    OsBuffered,
    SyncEachFile,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Request {
    Open {
        path: PathBuf,
    },
    Activate {
        session: SessionId,
    },
    Close {
        session: SessionId,
    },
    Browse {
        session: SessionId,
        folder: FolderId,
        offset: usize,
        limit: usize,
    },
    Search {
        session: SessionId,
        query: String,
        offset: usize,
        limit: usize,
    },
    Preview {
        session: SessionId,
        entry: EntryId,
        limit: usize,
    },
    ImagePreview {
        session: SessionId,
        entry: EntryId,
    },
    Verify {
        session: SessionId,
        selection: Selection,
    },
    /// destination is the selected existing parent directory; the backend must choose a fresh, non-overwriting output.
    Extract {
        session: SessionId,
        selection: Selection,
        destination: PathBuf,
        preset: ExtractionPreset,
    },
    /// Explicit file output selected by the user; never overwrite an existing file.
    ExtractFile {
        session: SessionId,
        entry: EntryId,
        output: PathBuf,
    },
    Create {
        inputs: Vec<PathBuf>,
        output: PathBuf,
        preset: CreatePreset,
    },
    /// The two selected groups are explicit; neither is inferred from a name.
    CreateMixed {
        balanced: Vec<PathBuf>,
        stored: Vec<PathBuf>,
        output: PathBuf,
    },
    CreateAdditional {
        intent: AdditionalCreateIntent,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Response {
    Opened(OpenedArchive),
    Closed {
        session: SessionId,
    },
    Page(BrowserPage),
    Preview(Preview),
    ImagePreview(VerifiedImage),
    Verified(Verification),
    Completed(Completed),
    AdditionalOpened {
        archive: OpenedArchive,
        format: FormatOpened,
    },
    AdditionalPage {
        kind: ArchiveKind,
        page: BrowserPage,
    },
    AdditionalPreview {
        kind: ArchiveKind,
        preview: Preview,
        integrity: PreviewIntegrity,
    },
    AdditionalVerified {
        kind: ArchiveKind,
        verified: FormatVerified,
    },
    AdditionalExtracted {
        kind: ArchiveKind,
        extracted: FormatExtracted,
        entries: usize,
        warnings: Vec<String>,
    },
    AdditionalCreated {
        kind: CreateKind,
        completed: Completed,
    },
}

/// Backend is shared with the application's native adapter. execute runs off the
/// UI thread. It must obey cancellation, close temporary data on failure, and
/// return Completed only after the safe filesystem publication succeeds.
pub trait Backend: Send + Sync + 'static {
    /// The real backend enables only formats it can actually serve. An
    /// unconnected/test backend defaults to the established ZIP route.
    fn format_catalog(&self) -> FormatCatalog {
        FormatCatalog::default()
    }
    fn execute(&self, request: Request, control: &OperationControl) -> Result<Response, UiError>;

    /// Informational bounded metadata for explicitly selected direct paths.
    /// Call only on a background worker. No recursive traversal or content reads.
    fn inspect_selected_inputs(
        &self,
        _paths: &[PathBuf],
        control: &OperationControl,
    ) -> Result<Vec<crate::SelectedInputSize>, UiError> {
        control.check()?;
        Err(UiError::new(
            ErrorKind::Unsupported,
            "Selected file sizes are unavailable",
        ))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemberProgress {
    pub name: String,
    pub completed_bytes: u64,
    pub total_bytes: Option<u64>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Progress {
    pub phase: String,
    pub completed_bytes: u64,
    pub total_bytes: Option<u64>,
    pub files_processed: u64,
    pub files_total: Option<u64>,
    pub active_members: Vec<MemberProgress>,
}

#[derive(Default)]
struct ControlInner {
    cancelled: Arc<AtomicBool>,
    pause: PauseSignal,
    progress: Mutex<Progress>,
}

/// Shared process-local pause request. The engine only waits at cooperative
/// background checkpoints; UI callbacks never wait for worker completion.
pub type PauseSignal = Arc<(AtomicBool, Mutex<()>, Condvar)>;

#[derive(Clone, Default)]
pub struct OperationControl(Arc<ControlInner>);

impl OperationControl {
    /// The backend and its workers observe the same cancellation flag.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.0.cancelled.clone()
    }

    pub fn pause_signal(&self) -> PauseSignal {
        self.0.pause.clone()
    }

    pub fn pause_requested(&self) -> bool {
        self.0.pause.0.load(Ordering::Acquire) && !self.is_cancelled()
    }

    pub fn request_pause(&self) -> bool {
        let (paused, lock, _) = &*self.0.pause;
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_cancelled() {
            return false;
        }
        !paused.swap(true, Ordering::AcqRel)
    }

    pub fn resume(&self) -> bool {
        let (paused, lock, wake) = &*self.0.pause;
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let was_paused = paused.swap(false, Ordering::AcqRel);
        wake.notify_all();
        was_paused && !self.is_cancelled()
    }

    pub fn cancel(&self) {
        let (paused, lock, wake) = &*self.0.pause;
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        self.0.cancelled.store(true, Ordering::Release);
        paused.store(false, Ordering::Release);
        wake.notify_all();
    }

    /// Background-only checkpoint; existing check() stays nonblocking for
    /// model validation and session-state locks.
    pub fn checkpoint(&self) -> Result<(), UiError> {
        self.check()?;
        let (paused, lock, wake) = &*self.0.pause;
        if paused.load(Ordering::Acquire) {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            while paused.load(Ordering::Acquire) && !self.is_cancelled() {
                let (next, _) = wake
                    .wait_timeout(guard, std::time::Duration::from_millis(50))
                    .unwrap_or_else(|e| e.into_inner());
                guard = next;
            }
        }
        self.check()
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    pub fn check(&self) -> Result<(), UiError> {
        if self.is_cancelled() {
            Err(UiError::new(ErrorKind::Cancelled, "Operation cancelled"))
        } else {
            Ok(())
        }
    }

    pub fn report(&self, progress: Progress) {
        *self.0.progress.lock().unwrap_or_else(|e| e.into_inner()) = progress;
    }

    pub fn progress(&self) -> Progress {
        self.0
            .progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobClass {
    Browse,
    Preview,
    Write,
}

impl Request {
    fn class(&self) -> JobClass {
        match self {
            Self::Open { .. }
            | Self::Activate { .. }
            | Self::Close { .. }
            | Self::Browse { .. }
            | Self::Search { .. } => JobClass::Browse,
            Self::Preview { .. } | Self::ImagePreview { .. } => JobClass::Preview,
            Self::Verify { .. }
            | Self::Extract { .. }
            | Self::ExtractFile { .. }
            | Self::Create { .. }
            | Self::CreateMixed { .. }
            | Self::CreateAdditional { .. } => JobClass::Write,
        }
    }

    fn session(&self) -> Option<SessionId> {
        match self {
            Self::Browse { session, .. }
            | Self::Search { session, .. }
            | Self::Preview { session, .. }
            | Self::ImagePreview { session, .. }
            | Self::Verify { session, .. }
            | Self::Extract { session, .. }
            | Self::ExtractFile { session, .. } => Some(*session),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct Job {
    pub id: JobId,
    pub request: Request,
    pub control: OperationControl,
    pub requested_at: SystemTime,
    pub started_at: SystemTime,
    started_instant: Instant,
    subject: Option<String>,
}

impl Job {
    pub fn started_instant(&self) -> Instant {
        self.started_instant
    }
    /// Display-only subject captured when this request was admitted.
    pub fn subject(&self) -> Option<&str> {
        self.subject.as_deref()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Notice {
    Error(UiError),
    Cancelled,
    Completed(Completed),
    Verified(Verification),
    AdditionalVerified {
        kind: ArchiveKind,
        verified: FormatVerified,
    },
    AdditionalExtracted {
        kind: ArchiveKind,
        extracted: FormatExtracted,
        entries: usize,
        warnings: Vec<String>,
    },
    AdditionalCreated {
        kind: CreateKind,
        completed: Completed,
    },
}

#[derive(Default)]
pub struct UiModel {
    pub archive: Option<ArchiveInfo>,
    pub page: Option<BrowserPage>,
    pub selected: BTreeSet<RowTarget>,
    pub preview_entry: Option<EntryId>,
    pub preview: Option<Preview>,
    pub additional_preview_integrity: Option<PreviewIntegrity>,
    pub image_preview: Option<VerifiedImage>,
    pub notice: Option<Notice>,
    catalog: FormatCatalog,
    next_id: JobId,
    browsing: Option<Job>,
    previewing: Option<Job>,
    writing: Option<Job>,
    workspace: Workspace,
    workspace_restored: bool,
    read_reopen: Option<(JobId, SessionId, PathBuf)>,
    reopen_after_close: Option<(JobId, SessionId, PathBuf)>,
}

impl UiModel {
    pub fn with_catalog(catalog: FormatCatalog) -> Self {
        Self {
            catalog,
            ..Self::default()
        }
    }
    pub fn format_catalog(&self) -> FormatCatalog {
        self.catalog
    }
    pub fn active_format(&self) -> Option<&FormatOpened> {
        self.archive.as_ref()?.format.as_ref()
    }
    pub fn archive_kind(&self) -> Option<ArchiveKind> {
        self.archive.as_ref().map(|archive| {
            archive
                .format
                .as_ref()
                .map_or(ArchiveKind::Zip, |format| format.kind)
        })
    }
    pub fn open_archives(&self) -> &[ArchiveTab] {
        &self.workspace.tabs
    }
    pub fn recent_archives(&self) -> &[RecentArchive] {
        &self.workspace.recent
    }
    pub fn history(&self) -> &VecDeque<OperationRecord> {
        &self.workspace.history
    }
    pub fn pending_operations(&self) -> &VecDeque<PendingOperation> {
        &self.workspace.pending
    }

    pub fn session(&self) -> Option<SessionId> {
        self.archive.as_ref().map(|a| a.session)
    }

    pub fn job(&self, class: JobClass) -> Option<&Job> {
        match class {
            JobClass::Browse => self.browsing.as_ref(),
            JobClass::Preview => self.previewing.as_ref(),
            JobClass::Write => self.writing.as_ref(),
        }
    }

    fn slot(&mut self, class: JobClass) -> &mut Option<Job> {
        match class {
            JobClass::Browse => &mut self.browsing,
            JobClass::Preview => &mut self.previewing,
            JobClass::Write => &mut self.writing,
        }
    }

    pub fn is_opening(&self) -> bool {
        self.browsing.as_ref().is_some_and(|j| {
            matches!(
                j.request,
                Request::Open { .. } | Request::Activate { .. } | Request::Close { .. }
            )
        })
    }

    pub fn is_busy(&self, class: JobClass) -> bool {
        self.job(class).is_some()
    }

    /// Toggle only the exact currently accepted job. A stale control cannot
    /// pause a different generation or a queued operation.
    pub fn toggle_pause(&self, class: JobClass, id: JobId) -> bool {
        if !matches!(class, JobClass::Write | JobClass::Preview) {
            return false;
        }
        let Some(job) = self.job(class).filter(|job| job.id == id) else {
            return false;
        };
        if job.control.pause_requested() {
            job.control.resume()
        } else {
            job.control.request_pause()
        }
    }

    pub fn cancel(&mut self, class: JobClass) -> bool {
        if let Some(job) = self.job(class) {
            job.control.cancel();
            true
        } else {
            false
        }
    }

    /// Superseded read tasks may complete later; their job IDs are discarded.
    fn discard(&mut self, class: JobClass) {
        if let Some(old) = self.slot(class).take() {
            old.control.cancel();
        }
    }

    /// Explicit selection is independent of the file being previewed.
    pub fn select_target(&mut self, target: RowTarget, extend: bool) -> bool {
        if self.is_busy(JobClass::Browse) || !self.target_supported(target) {
            return false;
        }
        if extend {
            if !self.selected.insert(target) {
                self.selected.remove(&target);
            }
        } else {
            self.selected.clear();
            self.selected.insert(target);
        }
        true
    }

    /// Atomic local selection from the current visible page. A marquee may
    /// never introduce a target not admitted by the existing row policy.
    pub fn replace_page_selection(&mut self, selected: BTreeSet<RowTarget>) -> bool {
        if self.is_busy(JobClass::Browse)
            || selected
                .iter()
                .any(|target| !self.target_supported(*target))
            || self.selected == selected
        {
            return false;
        }
        self.selected = selected;
        self.discard(JobClass::Preview);
        self.preview_entry = None;
        self.preview = None;
        self.additional_preview_integrity = None;
        self.image_preview = None;
        true
    }

    pub fn target_supported(&self, target: RowTarget) -> bool {
        self.page.as_ref().is_some_and(|page| {
            page.rows
                .iter()
                .any(|row| row.target == target && row.supported)
        })
    }

    pub fn focus_preview(&mut self, entry: EntryId) -> bool {
        if self
            .active_format()
            .is_some_and(|f| !f.capabilities.text_or_hex_preview)
            || self.is_busy(JobClass::Browse)
            || !self.target_supported(RowTarget::Entry(entry))
        {
            return false;
        }
        self.discard(JobClass::Preview);
        self.preview = None;
        self.additional_preview_integrity = None;
        self.image_preview = None;
        self.preview_entry = Some(entry);
        true
    }

    /// Convenience method for existing callers selecting and previewing a file.
    pub fn select(&mut self, id: EntryId, extend: bool) -> bool {
        if !self.select_target(RowTarget::Entry(id), extend) {
            return false;
        }
        self.focus_preview(id)
    }

    pub fn single_file_selection(&self) -> Option<&BrowserRow> {
        if self.selected.len() != 1 {
            return None;
        }
        let RowTarget::Entry(id) = *self.selected.first()? else {
            return None;
        };
        self.page
            .as_ref()?
            .rows
            .iter()
            .find(|row| row.target == RowTarget::Entry(id) && row.supported)
    }

    fn validate_request(&self, request: &Request, allow_busy_write: bool) -> Result<(), UiError> {
        let writing = self.writing.is_some() && !allow_busy_write;
        if let Some(session) = request.session() {
            if self.session() != Some(session) || self.is_opening() {
                return Err(UiError::invalid("No matching archive is open"));
            }
        }
        if let Some(format) = self.active_format() {
            if request.session() == Some(format.session) {
                match request {
                    Request::Preview { .. } if !format.capabilities.text_or_hex_preview => {
                        return Err(UiError::invalid("This format has no prefix preview"))
                    }
                    Request::ImagePreview { .. } => {
                        return Err(UiError::invalid(
                            "This format has no verified image preview",
                        ))
                    }
                    Request::Extract { preset, .. }
                        if format.capabilities.output != OutputMode::NewFolder
                            || *preset != ExtractionPreset::SyncEachFile =>
                    {
                        return Err(UiError::invalid(
                            "This format requires a new directory and strict extraction",
                        ))
                    }
                    Request::ExtractFile { entry, .. }
                        if format.capabilities.output != OutputMode::NewFile || *entry != 0 =>
                    {
                        return Err(UiError::invalid(
                            "This format has no direct selected-member save",
                        ))
                    }
                    Request::Verify { selection, .. }
                        if !format.capabilities.multi_member_selection
                            && !stream_selection(selection) =>
                    {
                        return Err(UiError::invalid("Select the single stream"))
                    }
                    _ => {}
                }
            }
        }
        match request {
            Request::Open { path } => {
                if self.catalog.open_kind(path).is_none() {
                    return Err(UiError::new(
                        ErrorKind::Unsupported,
                        "The requested archive format is unavailable",
                    ));
                }
                if self.is_opening() {
                    return Err(UiError::invalid("Wait for the current archive transition"));
                }
                if self.workspace.tabs.len() >= OPEN_ARCHIVE_LIMIT {
                    return Err(UiError::invalid("Close an archive before opening another"));
                }
                if path.as_os_str().is_empty()
                    || self.writing.is_some()
                    || !self.workspace.pending.is_empty()
                {
                    return Err(UiError::invalid(
                        "Cannot open while an output operation is active",
                    ));
                }
            }
            Request::Activate { session } | Request::Close { session } => {
                if self.is_opening()
                    || self.writing.is_some()
                    || !self.workspace.pending.is_empty()
                    || !self
                        .workspace
                        .tabs
                        .iter()
                        .any(|tab| tab.session == *session)
                {
                    return Err(UiError::invalid("Cannot switch or close this archive"));
                }
            }
            Request::Browse { limit, .. } | Request::Search { limit, .. } => {
                if *limit == 0 || *limit > PAGE_LIMIT {
                    return Err(UiError::invalid("Invalid page limit"));
                }
            }
            Request::Preview { entry, limit, .. } => {
                if *limit == 0
                    || *limit > PREVIEW_LIMIT
                    || self.preview_entry != Some(*entry)
                    || !self.page.as_ref().is_some_and(|page| {
                        page.rows
                            .iter()
                            .any(|row| row.target == RowTarget::Entry(*entry) && row.supported)
                    })
                {
                    return Err(UiError::invalid("This entry cannot be previewed"));
                }
            }
            Request::ImagePreview { entry, .. } => {
                if self.preview_entry != Some(*entry)
                    || !self.target_supported(RowTarget::Entry(*entry))
                {
                    return Err(UiError::invalid(
                        "This entry cannot be previewed as an image",
                    ));
                }
            }
            Request::Verify { selection, .. } => {
                if writing {
                    return Err(UiError::invalid("Cannot start verification"));
                }
                self.validate_selection(selection)?;
            }
            Request::Extract {
                selection,
                destination,
                ..
            } => {
                if writing
                    || destination.as_os_str().is_empty()
                    || (self.active_format().is_some() && !destination.is_absolute())
                {
                    return Err(UiError::invalid("Cannot start extraction"));
                }
                self.validate_selection(selection)?;
            }
            Request::ExtractFile { entry, output, .. } => {
                if writing
                    || self.is_busy(JobClass::Browse)
                    || output.as_os_str().is_empty()
                    || (self.active_format().is_some() && !output.is_absolute())
                    || (!self.active_format().is_some_and(|format| {
                        format.capabilities.output == OutputMode::NewFile && *entry == 0
                    }) && self.single_file_selection().map(|r| r.target)
                        != Some(RowTarget::Entry(*entry)))
                {
                    return Err(UiError::invalid("Select exactly one available file"));
                }
            }
            Request::Create { inputs, output, .. } => {
                if writing
                    || self.is_opening()
                    || inputs.is_empty()
                    || output.as_os_str().is_empty()
                    || inputs.iter().any(|p| p == output)
                {
                    return Err(UiError::invalid("Invalid archive creation request"));
                }
            }
            Request::CreateAdditional { intent } => {
                if writing || self.is_opening() || !intent.valid_for(self.catalog) {
                    return Err(UiError::invalid(
                        "Invalid additional-format creation request",
                    ));
                }
            }
            Request::CreateMixed {
                balanced,
                stored,
                output,
            } => {
                if writing
                    || self.is_opening()
                    || balanced.is_empty()
                    || stored.is_empty()
                    || output.as_os_str().is_empty()
                    || balanced.iter().chain(stored).any(|p| p == output)
                {
                    return Err(UiError::invalid(
                        "Mixed ZIP creation requires both input groups and a new output",
                    ));
                }
            }
        }
        if matches!(request, Request::Search { query, .. } if query.trim().is_empty() || query.len() > QUERY_LIMIT)
        {
            return Err(UiError::invalid(
                "Enter a search term within the query limit",
            ));
        }

        Ok(())
    }

    fn validate_selection(&self, selection: &Selection) -> Result<(), UiError> {
        if matches!(selection, Selection::All) {
            return Ok(());
        }
        let check =
            |target: RowTarget| self.selected.contains(&target) && self.target_supported(target);
        let valid = !self.is_busy(JobClass::Browse)
            && match selection {
                Selection::All => true,
                Selection::Entries(ids) => {
                    !ids.is_empty()
                        && ids.len() <= PAGE_LIMIT
                        && ids.iter().copied().all(|id| check(RowTarget::Entry(id)))
                }
                Selection::Targets(targets) => {
                    !targets.is_empty()
                        && targets.len() <= PAGE_LIMIT
                        && targets.iter().copied().all(check)
                }
            };
        if !valid {
            return Err(UiError::invalid("Selection contains unavailable entries"));
        }
        Ok(())
    }

    pub fn can_reopen_source(&self) -> bool {
        self.read_reopen.as_ref().is_some_and(|(_, session, path)| {
            self.session() == Some(*session)
                && self
                    .workspace
                    .tabs
                    .iter()
                    .any(|tab| tab.session == *session && tab.path == *path)
                && matches!(&self.notice, Some(Notice::Error(error)) if error.source_changed)
                && !self.is_busy(JobClass::Browse)
                && !self.is_busy(JobClass::Preview)
                && !self.is_busy(JobClass::Write)
                && self.workspace.pending.is_empty()
        })
    }
    pub fn reopen_source_token(&self) -> Option<JobId> {
        self.can_reopen_source().then(|| {
            self.read_reopen
                .as_ref()
                .expect("validated source recovery")
                .0
        })
    }
    pub fn begin_reopen_source(&mut self, token: JobId) -> Result<Job, UiError> {
        if self.reopen_source_token() != Some(token) {
            return Err(UiError::invalid("Archive recovery is no longer current"));
        }
        let (_, session, path) = self.read_reopen.take().expect("validated source recovery");
        let job = self.start(Request::Close { session })?;
        self.reopen_after_close = Some((job.id, session, path));
        Ok(job)
    }
    /// Only the matching actual successful close can initiate a fresh open.
    pub fn take_reopen_after_close(
        &mut self,
        job: JobId,
        closed: Option<SessionId>,
    ) -> Option<PathBuf> {
        let (expected, session, path) = self.reopen_after_close.take()?;
        (expected == job
            && closed == Some(session)
            && self.session().is_none()
            && !self.is_busy(JobClass::Write)
            && self.workspace.pending.is_empty()
            && !self.is_busy(JobClass::Browse)
            && !self.is_busy(JobClass::Preview))
        .then_some(path)
    }

    pub fn start(&mut self, request: Request) -> Result<Job, UiError> {
        let class = request.class();
        if class == JobClass::Write && !self.workspace.pending.is_empty() {
            return Err(UiError::invalid("Pending operations must start in order"));
        }
        self.validate_request(&request, false)?;
        self.read_reopen = None;
        self.reopen_after_close = None;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| UiError::protocol("Job ID space exhausted"))?;
        if class != JobClass::Write {
            self.discard(class);
        }
        if class == JobClass::Browse {
            self.discard(JobClass::Preview);
            self.selected.clear();
            self.preview_entry = None;
            self.preview = None;
            self.additional_preview_integrity = None;
            self.image_preview = None;
        } else if class == JobClass::Preview {
            self.preview = None;
            self.additional_preview_integrity = None;
            self.image_preview = None;
        }
        // A background read must not erase a previous confirmed write result.
        if class == JobClass::Write
            || !matches!(
                self.notice,
                Some(
                    Notice::Completed(_)
                        | Notice::Verified(_)
                        | Notice::AdditionalVerified { .. }
                        | Notice::AdditionalExtracted { .. }
                        | Notice::AdditionalCreated { .. }
                )
            )
        {
            self.notice = None;
        }
        let now = SystemTime::now();
        let subject = self.workspace.subject(&request);
        let job = Job {
            id: self.next_id,
            request,
            subject,
            control: OperationControl::default(),
            requested_at: now,
            started_at: now,
            started_instant: Instant::now(),
        };
        *self.slot(class) = Some(job.clone());
        Ok(job)
    }

    /// Capture a real user-requested operation while a writer is active. Never
    /// dispatch concurrently or re-read a different later UI selection.
    pub fn enqueue_write(&mut self, request: Request) -> Result<JobId, UiError> {
        if request.class() != JobClass::Write || self.writing.is_none() {
            return Err(UiError::invalid("No active operation to queue behind"));
        }
        self.validate_request(&request, true)?;
        self.workspace.check_pending(&request)?;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| UiError::protocol("Job ID space exhausted"))?;
        let subject = self.workspace.subject(&request);
        self.workspace.pending.push_back(PendingOperation {
            id: self.next_id,
            request,
            queued_at: SystemTime::now(),
            subject,
        });
        Ok(self.next_id)
    }

    /// Called only after the active write finished; the original request and
    /// ID are retained. Backend checks source/selection again as usual.
    pub fn take_next_write(&mut self) -> Option<Job> {
        if self.writing.is_some() || self.is_opening() {
            return None;
        }
        while let Some(pending) = self.workspace.pending.pop_front() {
            if pending
                .request
                .session()
                .is_some_and(|s| self.session() != Some(s))
            {
                if let Some(kind) = OperationKind::of(&pending.request) {
                    self.workspace.record(OperationRecord {
                        id: pending.id,
                        kind,
                        subject: pending.subject,
                        requested_at: pending.queued_at,
                        started_at: None,
                        finished_at: SystemTime::now(),
                        elapsed: None,
                        outcome: OperationOutcome::Failed(UiError::invalid(
                            "Queued archive is no longer open",
                        )),
                    });
                }
                continue;
            }
            let job = Job {
                id: pending.id,
                request: pending.request,
                subject: pending.subject,
                control: OperationControl::default(),
                requested_at: pending.queued_at,
                started_at: SystemTime::now(),
                started_instant: Instant::now(),
            };
            self.notice = None;
            self.writing = Some(job.clone());
            return Some(job);
        }
        None
    }

    pub fn cancel_queued(&mut self, id: JobId) -> bool {
        let Some(index) = self.workspace.pending.iter().position(|op| op.id == id) else {
            return false;
        };
        let pending = self
            .workspace
            .pending
            .remove(index)
            .expect("matched pending operation");
        if let Some(kind) = OperationKind::of(&pending.request) {
            self.workspace.record(OperationRecord {
                id,
                kind,
                subject: pending.subject,
                requested_at: pending.queued_at,
                started_at: None,
                finished_at: SystemTime::now(),
                elapsed: None,
                outcome: OperationOutcome::Cancelled,
            });
        }
        true
    }

    /// Accept only the current generation and the response matching that request.
    /// Cancellation of a write is advisory: if publication completed before the
    /// cancellation was observed, preserve and report the returned real output.
    pub fn finish(&mut self, id: JobId, result: Result<Response, UiError>) -> bool {
        let class = [JobClass::Browse, JobClass::Preview, JobClass::Write]
            .into_iter()
            .find(|class| self.job(*class).is_some_and(|job| job.id == id));
        let Some(class) = class else {
            return false;
        };
        let job = self.slot(class).take().expect("matched active job");
        // A committed Close must still be accepted, but cancellation stops its
        // optional follow-up Open even if Close completed before observation.
        if job.control.is_cancelled()
            && self
                .reopen_after_close
                .as_ref()
                .is_some_and(|(expected, _, _)| *expected == id)
        {
            self.reopen_after_close = None;
        }
        let committed_transition = matches!(
            (&job.request, &result),
            (
                Request::Open { .. } | Request::Activate { .. },
                Ok(Response::Opened(_) | Response::AdditionalOpened { .. })
            ) | (Request::Close { .. }, Ok(Response::Closed { .. }))
        );
        if job.control.is_cancelled() && class != JobClass::Write && !committed_transition {
            self.notice = Some(Notice::Cancelled);
            return true;
        }
        let result = result.and_then(|result| {
            self.validate_dispatch_response(&job.request, &result)?;
            let opened = match (&job.request, &result) {
                (
                    Request::Open { .. },
                    Response::Opened(archive) | Response::AdditionalOpened { archive, .. },
                ) => Some(archive),
                _ => None,
            };
            if opened.is_some_and(|archive| {
                self.workspace
                    .tabs
                    .iter()
                    .any(|tab| tab.session == archive.session)
                    || self.workspace.tabs.len() >= OPEN_ARCHIVE_LIMIT
            }) {
                return Err(UiError::protocol(
                    "Backend returned a duplicate or excess archive session",
                ));
            }
            if let Response::Verified(verified) = &result {
                if self.archive.as_ref().is_none_or(|archive| {
                    archive.session != verified.session || verified.files > archive.entry_count
                }) {
                    return Err(UiError::protocol(
                        "Backend returned an invalid verification count",
                    ));
                }
            }
            Ok(result)
        });
        if let Some(kind) = OperationKind::of(&job.request) {
            let outcome = match &result {
                Ok(Response::Completed(completed)) => {
                    OperationOutcome::Completed(completed.clone())
                }
                Ok(Response::Verified(verified)) => OperationOutcome::Verified(verified.clone()),
                Ok(Response::AdditionalVerified { kind, verified }) => {
                    OperationOutcome::AdditionalVerified {
                        kind: *kind,
                        verified: *verified,
                    }
                }
                Ok(Response::AdditionalExtracted {
                    kind,
                    extracted,
                    entries,
                    warnings,
                }) => OperationOutcome::AdditionalExtracted {
                    kind: *kind,
                    extracted: extracted.clone(),
                    entries: *entries,
                    warnings: warnings.clone(),
                },
                Ok(Response::AdditionalCreated { kind, completed }) => {
                    OperationOutcome::AdditionalCreated {
                        kind: *kind,
                        completed: completed.clone(),
                    }
                }
                Err(error) if error.kind == ErrorKind::Cancelled => OperationOutcome::Cancelled,
                Err(error) => OperationOutcome::Failed(error.clone().with_source_change(false)),
                _ => OperationOutcome::Failed(UiError::protocol("Unexpected operation result")),
            };
            let subject = if matches!(
                kind,
                OperationKind::Create | OperationKind::CreateParallel | OperationKind::CreateMixed
            ) {
                match &outcome {
                    OperationOutcome::Completed(completed)
                    | OperationOutcome::AdditionalCreated { completed, .. } => {
                        workspace::display_basename(&completed.output).or(job.subject)
                    }
                    _ => job.subject,
                }
            } else {
                job.subject
            };
            self.workspace.record(OperationRecord {
                id: job.id,
                kind,
                subject,
                requested_at: job.requested_at,
                started_at: Some(job.started_at),
                finished_at: SystemTime::now(),
                elapsed: Some(job.started_instant.elapsed()),
                outcome,
            });
        }
        self.read_reopen = None;
        if let Err(error) = &result {
            if error.source_changed
                && error.kind != ErrorKind::Cancelled
                && matches!(
                    &job.request,
                    Request::Browse { .. }
                        | Request::Search { .. }
                        | Request::Preview { .. }
                        | Request::ImagePreview { .. }
                )
            {
                if let Some(session) = job.request.session().filter(|s| self.session() == Some(*s))
                {
                    if let Some(tab) = self
                        .workspace
                        .tabs
                        .iter()
                        .find(|tab| tab.session == session)
                    {
                        self.read_reopen = Some((id, session, tab.path.clone()));
                    }
                }
            }
        }
        match result {
            Err(error) => {
                self.notice = Some(if error.kind == ErrorKind::Cancelled {
                    Notice::Cancelled
                } else {
                    Notice::Error(error)
                });
            }
            Ok(Response::Opened(archive)) => self.accept_opened(&job.request, archive, None),
            Ok(Response::AdditionalOpened { archive, format }) => {
                self.accept_opened(&job.request, archive, Some(format))
            }
            Ok(Response::Closed { session }) => {
                self.workspace.tabs.retain(|tab| tab.session != session);
                if self.session() == Some(session) {
                    self.archive = None;
                    self.page = None;
                    self.selected.clear();
                    self.preview_entry = None;
                    self.preview = None;
                    self.additional_preview_integrity = None;
                    self.image_preview = None;
                }
            }
            Ok(Response::Page(page) | Response::AdditionalPage { page, .. }) => {
                self.page = Some(page);
                self.selected.clear();
                self.preview_entry = None;
                self.preview = None;
                self.additional_preview_integrity = None;
                self.image_preview = None;
            }
            Ok(Response::Preview(preview)) => {
                self.preview = Some(preview);
                self.additional_preview_integrity = None;
                self.image_preview = None;
            }
            Ok(Response::AdditionalPreview {
                preview, integrity, ..
            }) => {
                self.preview = Some(preview);
                self.additional_preview_integrity = Some(integrity);
                self.image_preview = None;
            }
            Ok(Response::ImagePreview(image)) => {
                self.image_preview = Some(image);
                self.preview = None;
                self.additional_preview_integrity = None;
            }
            Ok(Response::Verified(verified)) => self.notice = Some(Notice::Verified(verified)),
            Ok(Response::Completed(completed)) => self.notice = Some(Notice::Completed(completed)),
            Ok(Response::AdditionalVerified { kind, verified }) => {
                self.notice = Some(Notice::AdditionalVerified { kind, verified })
            }
            Ok(Response::AdditionalExtracted {
                kind,
                extracted,
                entries,
                warnings,
            }) => {
                self.notice = Some(Notice::AdditionalExtracted {
                    kind,
                    extracted,
                    entries,
                    warnings,
                })
            }
            Ok(Response::AdditionalCreated { kind, completed }) => {
                self.notice = Some(Notice::AdditionalCreated { kind, completed })
            }
        }
        true
    }

    fn accept_opened(
        &mut self,
        request: &Request,
        archive: OpenedArchive,
        format: Option<FormatOpened>,
    ) {
        if let Request::Open { path } = request {
            self.workspace
                .opened(&archive, path.clone(), format.clone());
        }
        self.notice = None;
        self.page = Some(archive.page);
        self.archive = Some(ArchiveInfo {
            format,
            session: archive.session,
            name: archive.name,
            entry_count: archive.entry_count,
            unsupported_entries: archive.unsupported_entries,
            root: archive.root,
        });
        self.selected.clear();
        self.preview_entry = None;
        self.preview = None;
        self.additional_preview_integrity = None;
        self.image_preview = None;
    }

    #[cfg(any(feature = "desktop", test))]
    pub(crate) fn accepts_column_page(
        &self,
        session: SessionId,
        folder: FolderId,
        response: &Response,
    ) -> bool {
        self.session() == Some(session)
            && self
                .validate_dispatch_response(
                    &Request::Browse {
                        session,
                        folder,
                        offset: 0,
                        limit: PAGE_LIMIT,
                    },
                    response,
                )
                .is_ok()
    }

    fn validate_dispatch_response(
        &self,
        request: &Request,
        response: &Response,
    ) -> Result<(), UiError> {
        let active = self.active_format();
        let bad = || UiError::protocol("Backend returned an unexpected format response");
        match (request, response) {
            (Request::Open { path }, Response::AdditionalOpened { archive, format }) => {
                if self.catalog.open_kind(path) != Some(format.kind) {
                    return Err(bad());
                }
                validate_additional_opened(archive, format, self.catalog)
            }
            (Request::Activate { session }, Response::AdditionalOpened { archive, format }) => {
                let tab = self
                    .workspace
                    .tabs
                    .iter()
                    .find(|tab| tab.session == *session)
                    .ok_or_else(bad)?;
                if tab.format.as_ref() != Some(format)
                    || tab.root != archive.root
                    || archive.session != *session
                    || tab.entry_count != archive.entry_count
                {
                    return Err(bad());
                }
                validate_additional_opened(archive, format, self.catalog)
            }
            (
                Request::Browse {
                    session,
                    folder,
                    offset,
                    limit,
                },
                Response::AdditionalPage { kind, page },
            ) => {
                if !active.is_some_and(|f| {
                    f.session == *session && f.kind == *kind && additional_page_shape(page, f)
                }) {
                    return Err(bad());
                }
                validate_page(page, *session, &Location::Folder(*folder), *offset, *limit)
            }
            (
                Request::Search {
                    session,
                    query,
                    offset,
                    limit,
                },
                Response::AdditionalPage { kind, page },
            ) => {
                if !active.is_some_and(|f| {
                    f.session == *session && f.kind == *kind && additional_page_shape(page, f)
                }) {
                    return Err(bad());
                }
                validate_page(
                    page,
                    *session,
                    &Location::Search(query.clone()),
                    *offset,
                    *limit,
                )
            }
            (
                Request::Preview {
                    session,
                    entry,
                    limit,
                },
                Response::AdditionalPreview {
                    kind,
                    preview,
                    integrity,
                },
            ) => {
                if !active.is_some_and(|format| {
                    format.session == *session
                        && format.kind == *kind
                        && format.capabilities.text_or_hex_preview
                }) || preview.session != *session
                    || preview.entry != *entry
                    || preview.bytes.len() > *limit
                    || !match integrity {
                        PreviewIntegrity::TarStructureOnly { outer } => {
                            !preview.crc_verified
                                && format_contract::integrity_matches(
                                    *kind,
                                    VerifiedIntegrity::TarStructureOnly { outer: *outer },
                                )
                        }
                        PreviewIntegrity::Rar5CrcAndSize => {
                            *kind == ArchiveKind::Rar5 && preview.crc_verified
                        }
                        _ => false,
                    }
                {
                    return Err(bad());
                }
                Ok(())
            }
            (
                Request::Verify { session, selection },
                Response::AdditionalVerified { kind, verified },
            ) => {
                if !active.is_some_and(|format| {
                    format.session == *session && format.kind == *kind && verified.valid_for(format)
                }) || selected_entry_count(selection)
                    .is_some_and(|count| count != verified.files)
                {
                    return Err(bad());
                }
                Ok(())
            }
            (
                Request::Extract {
                    session,
                    destination,
                    preset,
                    ..
                },
                Response::AdditionalExtracted {
                    kind, extracted, ..
                },
            ) => {
                if *preset != ExtractionPreset::SyncEachFile
                    || !active.is_some_and(|format| {
                        format.session == *session
                            && format.kind == *kind
                            && extracted.valid_for(format)
                    })
                    || extracted.mode != OutputMode::NewFolder
                    || !destination.is_absolute()
                    || extracted.output.parent() != Some(destination.as_path())
                {
                    return Err(bad());
                }
                Ok(())
            }
            (
                Request::ExtractFile {
                    session,
                    entry,
                    output,
                },
                Response::AdditionalExtracted {
                    kind,
                    extracted,
                    entries,
                    ..
                },
            ) => {
                if *entry != 0
                    || *entries != 1
                    || !active.is_some_and(|format| {
                        format.session == *session
                            && format.kind == *kind
                            && extracted.valid_for(format)
                    })
                    || extracted.mode != OutputMode::NewFile
                    || &extracted.output != output
                {
                    return Err(bad());
                }
                Ok(())
            }
            (
                Request::CreateAdditional { intent },
                Response::AdditionalCreated { kind, completed },
            ) => {
                if *kind != intent.kind
                    || completed.output != intent.output
                    || !intent.valid_for(self.catalog)
                {
                    return Err(bad());
                }
                Ok(())
            }
            (Request::Open { path }, Response::Opened(_))
                if self.catalog.open_kind(path) == Some(ArchiveKind::Zip) =>
            {
                validate_response(request, response)
            }
            (Request::Activate { session }, Response::Opened(_))
                if self
                    .workspace
                    .tabs
                    .iter()
                    .any(|tab| tab.session == *session && tab.format.is_none()) =>
            {
                validate_response(request, response)
            }
            (Request::Close { .. }, Response::Closed { .. }) => {
                validate_response(request, response)
            }
            (Request::Create { .. } | Request::CreateMixed { .. }, Response::Completed(_)) => {
                validate_response(request, response)
            }
            (
                _,
                Response::Page(_)
                | Response::Preview(_)
                | Response::ImagePreview(_)
                | Response::Verified(_)
                | Response::Completed(_),
            ) if active.is_none() => validate_response(request, response),
            _ => Err(bad()),
        }
    }
}

fn stream_selection(selection: &Selection) -> bool {
    match selection {
        Selection::All => true,
        Selection::Entries(ids) => ids.as_slice() == [0],
        Selection::Targets(targets) => targets.as_slice() == [RowTarget::Entry(0)],
    }
}
fn selected_entry_count(selection: &Selection) -> Option<usize> {
    match selection {
        Selection::All => None,
        Selection::Entries(ids) => Some(ids.iter().copied().collect::<BTreeSet<_>>().len()),
        Selection::Targets(targets) => {
            let entries: Option<BTreeSet<_>> = targets
                .iter()
                .map(|target| match target {
                    RowTarget::Entry(id) => Some(*id),
                    RowTarget::Folder(_) => None,
                })
                .collect();
            entries.map(|ids| ids.len())
        }
    }
}
fn additional_page_shape(page: &BrowserPage, format: &FormatOpened) -> bool {
    if page.session != format.session
        || (!format.capabilities.multi_member_selection && page.total > 1)
    {
        return false;
    }
    page.rows.iter().all(|row| {
        row.supported
            && if format.kind == ArchiveKind::Rar5 {
                match row.target {
                    RowTarget::Folder(_) => {
                        row.size.is_none() && row.compressed_size.is_none() && row.method.is_none()
                    }
                    RowTarget::Entry(_) => {
                        row.size.is_some()
                            && row.compressed_size.is_some()
                            && matches!(
                                row.method.as_deref(),
                                Some(
                                    "RAR5 Store"
                                        | "RAR5 m1"
                                        | "RAR5 m2"
                                        | "RAR5 m3"
                                        | "RAR5 m4"
                                        | "RAR5 m5"
                                )
                            )
                    }
                }
            } else if row.compressed_size.is_some() {
                false
            } else if !format.capabilities.multi_member_selection {
                row.target == RowTarget::Entry(0)
                    && row.size.is_none()
                    && row.method.as_deref()
                        == Some(match format.kind {
                            ArchiveKind::Gzip => "GZIP",
                            ArchiveKind::Zstd => "Zstandard",
                            _ => return false,
                        })
            } else {
                row.method.is_none()
                    && matches!(row.target, RowTarget::Folder(_)) == row.size.is_none()
            }
    })
}
fn validate_additional_opened(
    archive: &OpenedArchive,
    format: &FormatOpened,
    catalog: FormatCatalog,
) -> Result<(), UiError> {
    if format.kind == ArchiveKind::Zip
        || !format.valid_for(catalog)
        || archive.session != format.session
        || archive.size != format.source_bytes
        || archive.entry_count != format.entry_count
        || archive.unsupported_entries != 0
        || !additional_page_shape(&archive.page, format)
        || (!format.capabilities.multi_member_selection
            && (archive.page.total != 1 || archive.page.rows.len() != 1))
    {
        return Err(UiError::protocol(
            "Backend returned unexpected archive format metadata",
        ));
    }
    validate_page(
        &archive.page,
        archive.session,
        &Location::Folder(archive.root),
        0,
        PAGE_LIMIT,
    )
}

fn validate_page(
    page: &BrowserPage,
    session: SessionId,
    location: &Location,
    offset: usize,
    limit: usize,
) -> Result<(), UiError> {
    let valid = page.session == session
        && &page.location == location
        && page.offset == offset
        && page.rows.len() <= limit
        && page
            .offset
            .checked_add(page.rows.len())
            .is_some_and(|end| end <= page.total)
        && (page.offset == page.total || !page.rows.is_empty());
    if !valid {
        return Err(UiError::protocol(
            "Backend returned a mismatched or invalid page",
        ));
    }
    let mut seen = BTreeSet::new();
    if page.rows.iter().any(|row| !seen.insert(row.target)) {
        return Err(UiError::protocol(
            "Backend returned a repeated row identity",
        ));
    }
    Ok(())
}

fn validate_response(request: &Request, response: &Response) -> Result<(), UiError> {
    match (request, response) {
        (Request::Open { .. }, Response::Opened(archive))
            if archive.unsupported_entries <= archive.entry_count =>
        {
            validate_page(
                &archive.page,
                archive.session,
                &Location::Folder(archive.root),
                0,
                PAGE_LIMIT,
            )
        }
        (Request::Activate { session }, Response::Opened(archive))
            if archive.session == *session
                && archive.unsupported_entries <= archive.entry_count =>
        {
            validate_page(
                &archive.page,
                *session,
                &Location::Folder(archive.root),
                0,
                PAGE_LIMIT,
            )
        }
        (Request::Close { session }, Response::Closed { session: closed }) if session == closed => {
            Ok(())
        }
        (Request::Verify { session, .. }, Response::Verified(v)) if v.session == *session => Ok(()),
        (Request::ImagePreview { session, entry }, Response::ImagePreview(image))
            if image.session == *session
                && image.entry == *entry
                && image.source_bytes > 0
                && image.source_bytes <= IMAGE_INPUT_LIMIT as u64
                && image.width > 0
                && image.height > 0
                && image.width <= IMAGE_DIMENSION_LIMIT
                && image.height <= IMAGE_DIMENSION_LIMIT
                && u64::from(image.width) * u64::from(image.height) <= IMAGE_PIXEL_LIMIT
                && u64::from(image.width) * u64::from(image.height) * 4
                    == image.pixels_rgba.len() as u64
                && image.pixels_rgba.len() <= IMAGE_RGBA_LIMIT =>
        {
            Ok(())
        }
        (
            Request::Browse {
                session,
                folder,
                offset,
                limit,
            },
            Response::Page(page),
        ) => validate_page(page, *session, &Location::Folder(*folder), *offset, *limit),
        (
            Request::Search {
                session,
                query,
                offset,
                limit,
            },
            Response::Page(page),
        ) => validate_page(
            page,
            *session,
            &Location::Search(query.clone()),
            *offset,
            *limit,
        ),
        (
            Request::Preview {
                session,
                entry,
                limit,
            },
            Response::Preview(preview),
        ) if preview.session == *session
            && preview.entry == *entry
            && preview.bytes.len() <= *limit
            && !(preview.truncated && preview.crc_verified) =>
        {
            Ok(())
        }
        (
            Request::Extract { .. }
            | Request::ExtractFile { .. }
            | Request::Create { .. }
            | Request::CreateMixed { .. },
            Response::Completed(completed),
        ) if !completed.output.as_os_str().is_empty() => Ok(()),
        _ => Err(UiError::protocol("Backend returned an unexpected response")),
    }
}

/// Text vs binary is decided on the bounded sample only. Escape control
/// characters, including terminal escapes, rather than interpreting them.
pub fn render_preview(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        if !text.contains('\0')
            && text
                .chars()
                .all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        {
            return text
                .replace("\r\n", "\n")
                .replace('\r', "\\r")
                .replace('\t', "    ");
        }
    }
    render_hex_preview(bytes)
}

/// Explicit hex for the same bounded prefix, including valid UTF-8 source files.
pub fn render_hex_preview(bytes: &[u8]) -> String {
    use fmt::Write as _;
    let mut out = String::new();
    for (row, chunk) in bytes.chunks(16).enumerate() {
        let _ = write!(out, "{:08x}  ", row * 16);
        for b in chunk {
            let _ = write!(out, "{b:02x} ");
        }
        for _ in chunk.len()..16 {
            out.push_str("   ");
        }
        out.push_str(" |");
        for b in chunk {
            out.push(if b.is_ascii_graphic() || *b == b' ' {
                char::from(*b)
            } else {
                '.'
            });
        }
        out.push_str("|\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, name: &str) -> BrowserRow {
        BrowserRow {
            target: RowTarget::Entry(id),
            name: name.into(),
            detail: "".into(),
            size: Some(3),
            compressed_size: Some(2),
            method: Some("Deflate".into()),
            supported: true,
        }
    }
    fn page(session: u64, folder: u64, rows: Vec<BrowserRow>) -> BrowserPage {
        BrowserPage {
            session,
            location: Location::Folder(folder),
            breadcrumbs: vec![Crumb {
                folder,
                label: "Archive".into(),
            }],
            offset: 0,
            total: rows.len(),
            rows,
        }
    }
    fn opened(model: &mut UiModel) {
        let job = model
            .start(Request::Open {
                path: "sample.zip".into(),
            })
            .unwrap();
        let page = page(12, 7, vec![row(10, "same.txt"), row(11, "same.txt")]);
        assert!(model.finish(
            job.id,
            Ok(Response::Opened(OpenedArchive {
                session: 12,
                name: "sample.zip".into(),
                size: Some(123),
                entry_count: 2,
                unsupported_entries: 0,
                root: 7,
                page,
            }))
        ));
    }

    #[test]
    fn typed_current_read_source_failure_has_explicit_one_shot_reopen() {
        let mut model = UiModel::default();
        opened(&mut model);
        let request = Request::Browse {
            session: 12,
            folder: 7,
            offset: 0,
            limit: PAGE_LIMIT,
        };
        let old = model.start(request.clone()).unwrap();
        let current = model.start(request).unwrap();
        let error = UiError::new(ErrorKind::Io, "archive changed; reopen the archive")
            .with_source_change(true);
        assert!(!model.finish(old.id, Err(error.clone())));
        assert!(!model.can_reopen_source());
        assert!(model.finish(current.id, Err(error)));
        assert!(model.can_reopen_source());
        assert!(model.begin_reopen_source(old.id).is_err());
        let close = model.begin_reopen_source(current.id).unwrap();
        assert_eq!(close.request, Request::Close { session: 12 });
        assert!(!model.can_reopen_source());
        assert!(model.finish(close.id, Ok(Response::Closed { session: 12 })));
        assert_eq!(
            model.take_reopen_after_close(close.id, Some(12)),
            Some(PathBuf::from("sample.zip"))
        );
        assert!(model.take_reopen_after_close(close.id, Some(12)).is_none());
        assert!(
            model.selected.is_empty() && model.preview_entry.is_none() && model.session().is_none()
        );
    }

    fn source_failure_for_test(model: &mut UiModel) -> JobId {
        opened(model);
        let read = model
            .start(Request::Browse {
                session: 12,
                folder: 7,
                offset: 0,
                limit: PAGE_LIMIT,
            })
            .unwrap();
        assert!(model.finish(
            read.id,
            Err(UiError::new(ErrorKind::Io, "source changed").with_source_change(true))
        ));
        read.id
    }

    #[test]
    fn explicit_reopen_continuation_refuses_cancelled_failed_or_mismatched_close() {
        for scenario in 0..3 {
            let mut model = UiModel::default();
            let token = source_failure_for_test(&mut model);
            let close = model.begin_reopen_source(token).unwrap();
            if scenario == 0 {
                close.control.cancel();
            }
            let outcome = match scenario {
                0 => Ok(Response::Closed { session: 12 }),
                1 => Err(UiError::new(ErrorKind::Io, "close failed")),
                _ => Ok(Response::Closed { session: 99 }),
            };
            let closed = match &outcome {
                Ok(Response::Closed { session }) => Some(*session),
                _ => None,
            };
            assert!(model.finish(close.id, outcome));
            assert_eq!(model.take_reopen_after_close(close.id, closed), None);
            assert_eq!(model.session(), if scenario == 0 { None } else { Some(12) });
            assert!(!model.can_reopen_source());
        }
    }

    #[test]
    fn explicit_reopen_does_not_start_during_write() {
        let mut model = UiModel::default();
        let token = source_failure_for_test(&mut model);
        let verify = model
            .start(Request::Verify {
                session: 12,
                selection: Selection::All,
            })
            .unwrap();
        assert!(model.begin_reopen_source(token).is_err());
        assert_eq!(model.job(JobClass::Write).unwrap().id, verify.id);
        assert_eq!(model.session(), Some(12));
    }

    #[test]
    fn marquee_replacement_validates_current_supported_ids_and_discards_preview() {
        let mut model = UiModel::default();
        opened(&mut model);
        assert!(model.select(10, false));
        let wanted = BTreeSet::from([RowTarget::Entry(10), RowTarget::Entry(11)]);
        assert!(model.replace_page_selection(wanted.clone()));
        assert_eq!(model.selected, wanted);
        assert_eq!(model.preview_entry, None);
        assert!(!model.replace_page_selection(BTreeSet::from([RowTarget::Entry(99)])));
        assert_eq!(model.selected, wanted);
        assert!(!model.replace_page_selection(wanted));
        assert!(model.replace_page_selection(BTreeSet::new()));
        assert!(model.selected.is_empty());
    }
    #[test]
    fn empty_initial_state_cannot_preview_or_extract() {
        let mut model = UiModel::default();
        assert!(model
            .start(Request::Preview {
                session: 1,
                entry: 2,
                limit: 64
            })
            .is_err());
        assert!(model
            .start(Request::Extract {
                session: 1,
                selection: Selection::All,
                destination: "out".into(),
                preset: ExtractionPreset::OsBuffered,
            })
            .is_err());
    }

    #[test]
    fn duplicate_names_keep_distinct_identity() {
        let mut model = UiModel::default();
        opened(&mut model);
        assert!(model.select(10, false));
        assert!(model.select(11, true));
        assert_eq!(
            model.selected.iter().copied().collect::<Vec<_>>(),
            vec![RowTarget::Entry(10), RowTarget::Entry(11)]
        );
        assert!(model.select(10, true));
        assert_eq!(
            model.selected.iter().copied().collect::<Vec<_>>(),
            vec![RowTarget::Entry(11)]
        );
    }

    #[test]
    fn mixed_selection_and_preview_are_independent() {
        let mut model = UiModel::default();
        opened(&mut model);
        let mut folder = row(10, "same.txt");
        folder.target = RowTarget::Folder(10);
        model.page.as_mut().unwrap().rows.push(folder);
        assert!(model.select_target(RowTarget::Folder(10), true));
        assert!(model.select_target(RowTarget::Entry(10), true));
        assert!(model.focus_preview(11));
        assert_eq!(model.preview_entry, Some(11));
        assert_eq!(model.selected.len(), 2);
        assert!(model.selected.contains(&RowTarget::Folder(10)));
        assert!(model.selected.contains(&RowTarget::Entry(10)));
        assert!(!model.selected.contains(&RowTarget::Entry(11)));
        assert!(model.single_file_selection().is_none());
        let request = Request::Extract {
            session: 12,
            selection: Selection::Targets(vec![RowTarget::Folder(10), RowTarget::Entry(10)]),
            destination: "out".into(),
            preset: ExtractionPreset::OsBuffered,
        };
        assert!(model.start(request).is_ok());
    }

    #[test]
    fn folder_navigation_does_not_select_its_content() {
        let mut model = UiModel::default();
        opened(&mut model);
        let mut folder = row(20, "folder");
        folder.target = RowTarget::Folder(20);
        model.page.as_mut().unwrap().rows.push(folder);
        assert!(model.select_target(RowTarget::Folder(20), true));
        let job = model
            .start(Request::Browse {
                session: 12,
                folder: 20,
                offset: 0,
                limit: PAGE_LIMIT,
            })
            .unwrap();
        assert!(model.selected.is_empty());
        assert!(!model.select_target(RowTarget::Entry(10), true));
        assert!(model.finish(
            job.id,
            Ok(Response::Page(page(12, 20, vec![row(30, "child")])))
        ));
        assert!(model.selected.is_empty());
        assert!(model.preview_entry.is_none());
    }

    #[test]
    fn paging_clears_explicit_selection_and_respects_page_boundaries() {
        let mut model = UiModel::default();
        opened(&mut model);
        let rows = (0..PAGE_LIMIT)
            .map(|id| row(id as u64, "item.txt"))
            .collect();
        let mut first = page(12, 7, rows);
        first.total = PAGE_LIMIT + 1;
        model.page = Some(first);
        assert_eq!(model.page.as_ref().unwrap().next_offset(), Some(PAGE_LIMIT));
        assert_eq!(model.page.as_ref().unwrap().previous_offset(), None);
        assert!(model.select_target(RowTarget::Entry(10), true));
        let job = model
            .start(Request::Browse {
                session: 12,
                folder: 7,
                offset: PAGE_LIMIT,
                limit: PAGE_LIMIT,
            })
            .unwrap();
        assert!(model.selected.is_empty());
        let mut last = page(12, 7, vec![row(PAGE_LIMIT as u64, "last.txt")]);
        last.offset = PAGE_LIMIT;
        last.total = PAGE_LIMIT + 1;
        assert!(model.finish(job.id, Ok(Response::Page(last))));
        assert_eq!(model.page.as_ref().unwrap().next_offset(), None);
        assert_eq!(model.page.as_ref().unwrap().previous_offset(), Some(0));
        assert!(model.selected.is_empty());
        assert!(!model.select_target(RowTarget::Entry(10), true));
        assert!(model.select_target(RowTarget::Entry(PAGE_LIMIT as u64), true));
    }

    #[test]
    fn single_file_output_requires_exactly_one_supported_entry() {
        let mut model = UiModel::default();
        opened(&mut model);
        let request = Request::ExtractFile {
            session: 12,
            entry: 10,
            output: "explicit-name.txt".into(),
        };
        assert!(model.focus_preview(10));
        assert!(model.start(request.clone()).is_err());
        assert!(model.select_target(RowTarget::Entry(10), true));
        assert!(model.select_target(RowTarget::Entry(11), true));
        assert!(model.start(request.clone()).is_err());
        assert!(model.select_target(RowTarget::Entry(11), true));
        assert_eq!(
            model.single_file_selection().unwrap().target,
            RowTarget::Entry(10)
        );
        let job = model.start(request.clone()).unwrap();
        assert_eq!(job.request, request);
        model.cancel(JobClass::Write);
        assert!(job.control.is_cancelled());
        model.finish(job.id, Err(UiError::new(ErrorKind::Cancelled, "Cancelled")));
        assert_eq!(model.notice, Some(Notice::Cancelled));
        model.page.as_mut().unwrap().rows[0].supported = false;
        assert!(model.start(request).is_err());
    }

    #[test]
    fn unsupported_count_is_retained_and_invalid_count_is_rejected() {
        let mut model = UiModel::default();
        let request = Request::Open {
            path: "sample.zip".into(),
        };
        let opened = OpenedArchive {
            session: 12,
            name: "sample.zip".into(),
            size: Some(123),
            entry_count: 2,
            unsupported_entries: 1,
            root: 7,
            page: page(12, 7, vec![row(10, "file")]),
        };
        let job = model.start(request.clone()).unwrap();
        assert!(model.finish(job.id, Ok(Response::Opened(opened.clone()))));
        assert_eq!(model.archive.as_ref().unwrap().unsupported_entries, 1);
        let job = model.start(request).unwrap();
        let mut invalid = opened;
        invalid.unsupported_entries = 3;
        assert!(model.finish(job.id, Ok(Response::Opened(invalid))));
        assert!(matches!(model.notice, Some(Notice::Error(_))));
        assert_eq!(model.archive.as_ref().unwrap().unsupported_entries, 1);
    }

    #[test]
    fn archive_transitions_serialize_and_old_response_cannot_replace_new_archive() {
        let mut model = UiModel::default();
        let old = model
            .start(Request::Open {
                path: "old.zip".into(),
            })
            .unwrap();
        assert!(model
            .start(Request::Open {
                path: "new.zip".into()
            })
            .is_err());
        assert!(model.cancel(JobClass::Browse));
        assert!(old.control.is_cancelled());
        assert!(model
            .start(Request::Open {
                path: "new.zip".into()
            })
            .is_err());
        assert!(model.finish(old.id, Err(UiError::new(ErrorKind::Cancelled, "cancelled"))));
        opened(&mut model);
        assert!(!model.finish(old.id, Err(UiError::new(ErrorKind::Io, "stale"))));
        assert_eq!(model.session(), Some(12));
        assert_eq!(model.open_archives().len(), 1);
    }

    #[test]
    fn changing_selection_cancels_preview_and_discards_stale_completion() {
        let mut model = UiModel::default();
        opened(&mut model);
        model.select(10, false);
        let old = model
            .start(Request::Preview {
                session: 12,
                entry: 10,
                limit: PREVIEW_LIMIT,
            })
            .unwrap();
        model.select(11, false);
        assert!(old.control.is_cancelled());
        assert!(!model.finish(
            old.id,
            Ok(Response::Preview(Preview {
                session: 12,
                entry: 10,
                bytes: vec![1],
                truncated: false,
                crc_verified: true
            }))
        ));
        assert!(model.preview.is_none());
    }

    #[test]
    fn wrong_session_page_rejected_and_old_page_preserved() {
        let mut model = UiModel::default();
        opened(&mut model);
        let job = model
            .start(Request::Browse {
                session: 12,
                folder: 9,
                offset: 0,
                limit: PAGE_LIMIT,
            })
            .unwrap();
        assert!(model.finish(
            job.id,
            Ok(Response::Page(page(13, 9, vec![row(90, "wrong")])))
        ));
        assert_eq!(model.page.as_ref().unwrap().location, Location::Folder(7));
        assert!(matches!(model.notice, Some(Notice::Error(_))));
    }

    #[test]
    fn malformed_page_bounds_and_duplicate_identity_are_rejected() {
        let mut model = UiModel::default();
        opened(&mut model);
        let job = model
            .start(Request::Browse {
                session: 12,
                folder: 7,
                offset: 0,
                limit: 1,
            })
            .unwrap();
        model.finish(
            job.id,
            Ok(Response::Page(page(
                12,
                7,
                vec![row(10, "a"), row(11, "b")],
            ))),
        );
        assert!(matches!(model.notice, Some(Notice::Error(_))));
        let job = model
            .start(Request::Browse {
                session: 12,
                folder: 7,
                offset: 0,
                limit: PAGE_LIMIT,
            })
            .unwrap();
        model.finish(
            job.id,
            Ok(Response::Page(page(
                12,
                7,
                vec![row(10, "a"), row(10, "a")],
            ))),
        );
        assert!(matches!(model.notice, Some(Notice::Error(_))));
    }

    #[test]
    fn preview_cannot_claim_crc_if_truncated() {
        let mut model = UiModel::default();
        opened(&mut model);
        model.select(10, false);
        let job = model
            .start(Request::Preview {
                session: 12,
                entry: 10,
                limit: 1,
            })
            .unwrap();
        model.finish(
            job.id,
            Ok(Response::Preview(Preview {
                session: 12,
                entry: 10,
                bytes: vec![1],
                truncated: true,
                crc_verified: true,
            })),
        );
        assert!(model.preview.is_none());
        assert!(matches!(model.notice, Some(Notice::Error(_))));
    }

    #[test]
    fn write_cancel_waits_for_ack_and_preserves_completed_output() {
        let mut model = UiModel::default();
        opened(&mut model);
        let job = model
            .start(Request::Extract {
                session: 12,
                selection: Selection::All,
                destination: "out".into(),
                preset: ExtractionPreset::OsBuffered,
            })
            .unwrap();
        assert!(model.cancel(JobClass::Write));
        assert!(model.is_busy(JobClass::Write));
        assert!(model
            .start(Request::Create {
                inputs: vec!["in".into()],
                preset: CreatePreset::Standard,
                output: "new.zip".into()
            })
            .is_err());
        assert!(model
            .start(Request::Open {
                path: "other.zip".into()
            })
            .is_err());
        let completed = Completed {
            output: "out/sample".into(),
            entries: 2,
            bytes: 8,
            warnings: vec!["Temporary folder cleanup failed".into()],
        };
        model.finish(job.id, Ok(Response::Completed(completed.clone())));
        assert_eq!(model.notice, Some(Notice::Completed(completed)));
        assert!(!model.is_busy(JobClass::Write));
    }

    #[test]
    fn accepted_open_replaces_completed_status_but_browsing_does_not() {
        let mut model = UiModel::default();
        opened(&mut model);
        let complete = |model: &mut UiModel| {
            let job = model
                .start(Request::Extract {
                    session: 12,
                    selection: Selection::All,
                    destination: "out".into(),
                    preset: ExtractionPreset::OsBuffered,
                })
                .unwrap();
            let result = Completed {
                output: "out/sample".into(),
                entries: 2,
                bytes: 6,
                warnings: vec![],
            };
            let completion = Notice::Completed(result.clone());
            assert!(model.finish(job.id, Ok(Response::Completed(result))));
            assert_eq!(model.notice, Some(completion.clone()));
            completion
        };
        let completion = complete(&mut model);
        let browse = model
            .start(Request::Browse {
                session: 12,
                folder: 7,
                offset: 0,
                limit: PAGE_LIMIT,
            })
            .unwrap();
        assert!(model.finish(
            browse.id,
            Ok(Response::Page(page(12, 7, vec![row(10, "same.txt")])))
        ));
        assert_eq!(model.notice, Some(completion.clone()));

        let request = Request::Open {
            path: "other.zip".into(),
        };
        let failed = model.start(request.clone()).unwrap();
        assert_eq!(model.notice, Some(completion));
        let error = UiError::new(ErrorKind::Io, "Cannot open archive");
        assert!(model.finish(failed.id, Err(error.clone())));
        // A failed open retains the old archive and displays the real error.
        assert_eq!(model.session(), Some(12));
        assert_eq!(model.archive.as_ref().unwrap().name, "sample.zip");
        assert_eq!(model.notice, Some(Notice::Error(error)));

        let completion = complete(&mut model);
        let opened = model.start(request).unwrap();
        assert_eq!(model.notice, Some(completion));
        assert!(model.finish(
            opened.id,
            Ok(Response::Opened(OpenedArchive {
                session: 13,
                name: "other.zip".into(),
                size: Some(123),
                entry_count: 1,
                unsupported_entries: 0,
                root: 8,
                page: page(13, 8, vec![row(20, "other.txt")]),
            }))
        ));
        assert_eq!(model.session(), Some(13));
        assert_eq!(model.archive.as_ref().unwrap().name, "other.zip");
        assert_eq!(model.archive.as_ref().unwrap().entry_count, 1);
        // With no write, notice, or active browser job, the footer renders
        // the current archive's name and entry count.
        assert!(model.notice.is_none());
        assert!(!model.is_busy(JobClass::Write));
        assert!(!model.is_busy(JobClass::Browse));
    }

    #[test]
    fn real_error_not_reported_as_success() {
        let mut model = UiModel::default();
        let job = model
            .start(Request::Create {
                inputs: vec!["in".into()],
                preset: CreatePreset::Standard,
                output: "new.zip".into(),
            })
            .unwrap();
        model.finish(
            job.id,
            Err(UiError::new(ErrorKind::Security, "Refused unsafe path")),
        );
        assert!(matches!(
            model.notice,
            Some(Notice::Error(UiError {
                kind: ErrorKind::Security,
                ..
            }))
        ));
    }

    #[test]
    fn cancel_without_publication_reports_cancellation() {
        let mut model = UiModel::default();
        let job = model
            .start(Request::Create {
                inputs: vec!["in".into()],
                preset: CreatePreset::Standard,
                output: "new.zip".into(),
            })
            .unwrap();
        assert!(model.cancel(JobClass::Write));
        model.finish(job.id, Err(UiError::new(ErrorKind::Cancelled, "cancelled")));
        assert_eq!(model.notice, Some(Notice::Cancelled));
    }

    #[test]
    fn create_preset_is_preserved_in_the_same_write_job() {
        for preset in [
            CreatePreset::Standard,
            CreatePreset::Fast,
            CreatePreset::ExperimentalFast,
            CreatePreset::Store,
        ] {
            let mut model = UiModel::default();
            let request = Request::Create {
                inputs: vec!["in".into()],
                output: "new.zip".into(),
                preset,
            };
            let job = model.start(request.clone()).unwrap();
            assert_eq!(job.request, request);
            assert!(model.is_busy(JobClass::Write));
            assert!(model.start(request).is_err());
            assert!(model.cancel(JobClass::Write));
            model.finish(job.id, Err(UiError::new(ErrorKind::Cancelled, "cancelled")));
            assert_eq!(model.notice, Some(Notice::Cancelled));
        }
    }

    #[test]
    fn mixed_creation_requires_both_groups_and_is_one_cancellable_write_job() {
        let mut model = UiModel::default();
        for (balanced, stored) in [
            (vec!["ordinary".into()], Vec::new()),
            (Vec::new(), vec!["media".into()]),
        ] {
            assert!(model
                .start(Request::CreateMixed {
                    balanced,
                    stored,
                    output: "new.zip".into(),
                })
                .is_err());
        }
        let request = Request::CreateMixed {
            balanced: vec!["ordinary".into()],
            stored: vec!["media".into()],
            output: "new.zip".into(),
        };
        let job = model.start(request.clone()).unwrap();
        assert_eq!(job.request, request);
        assert!(model.is_busy(JobClass::Write));
        assert!(model.start(request).is_err());
        assert!(model.cancel(JobClass::Write));
        model.finish(job.id, Err(UiError::new(ErrorKind::Cancelled, "cancelled")));
        assert_eq!(model.notice, Some(Notice::Cancelled));
    }
    #[test]
    fn preview_binary_is_safe_and_text_keeps_unicode() {
        assert_eq!(render_preview("éА中\r\ntext".as_bytes()), "éА中\ntext");
        let binary = render_preview(b"\x1b[31m\0");
        assert!(binary.contains("1b 5b 33 31 6d 00"));
        assert!(!binary.contains('\x1b'));
    }

    #[test]
    fn pause_resume_cancel_checkpoints_are_cooperative() {
        use std::{sync::mpsc, time::Duration};
        for cancel in [false, true] {
            let control = OperationControl::default();
            assert!(control.request_pause());
            assert!(control.pause_requested());
            assert!(control.check().is_ok()); // UI and lock-held validation remain nonblocking.
            let worker = control.clone();
            let (started_tx, started_rx) = mpsc::channel();
            let (done_tx, done_rx) = mpsc::channel();
            let thread = std::thread::spawn(move || {
                started_tx.send(()).unwrap();
                done_tx.send(worker.checkpoint()).unwrap();
            });
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(done_rx.recv_timeout(Duration::from_millis(50)).is_err());
            if cancel {
                control.cancel();
            } else {
                assert!(control.resume());
            }
            let result = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(result.is_err(), cancel);
            assert!(!control.pause_requested());
            thread.join().unwrap();
        }
    }
    #[test]
    fn explicit_hex_preserves_valid_text_bytes_as_hex() {
        assert_eq!(render_preview(b"abc"), "abc");
        assert!(render_hex_preview(b"abc").contains("61 62 63"));
    }
    #[test]
    fn pause_exact_job_id_never_retargets_new_work() {
        let mut model = UiModel::default();
        opened(&mut model);
        let job = model
            .start(Request::Verify {
                session: 12,
                selection: Selection::All,
            })
            .unwrap();
        assert!(!model.toggle_pause(JobClass::Write, job.id + 1));
        assert!(model.toggle_pause(JobClass::Write, job.id));
        assert!(job.control.pause_requested());
        assert!(model.toggle_pause(JobClass::Write, job.id));
        assert!(!job.control.pause_requested());
        model.cancel(JobClass::Write);
        assert!(!model.toggle_pause(JobClass::Write, job.id));
    }

    #[test]
    fn operation_control_is_shared_and_progress_preserved() {
        let c = OperationControl::default();
        let c2 = c.clone();
        c2.report(Progress {
            phase: "Writing".into(),
            completed_bytes: 4,
            total_bytes: Some(10),
            ..Progress::default()
        });
        assert_eq!(c.progress().completed_bytes, 4);
        let flag = c.cancel_flag();
        assert!(Arc::ptr_eq(&flag, &c2.cancel_flag()));
        c.cancel();
        assert!(flag.load(Ordering::Acquire));
        assert_eq!(c2.check().unwrap_err().kind, ErrorKind::Cancelled);

        let backend = OperationControl::default();
        backend.cancel_flag().store(true, Ordering::Release);
        assert_eq!(backend.check().unwrap_err().kind, ErrorKind::Cancelled);
    }
    #[test]
    fn committed_session_transition_survives_late_cancel_and_close_is_real() {
        let mut model = UiModel::default();
        let open = model
            .start(Request::Open {
                path: "actual.zip".into(),
            })
            .unwrap();
        model.cancel(JobClass::Browse);
        assert!(model.finish(
            open.id,
            Ok(Response::Opened(OpenedArchive {
                session: 42,
                name: "actual.zip".into(),
                size: Some(123),
                entry_count: 1,
                unsupported_entries: 0,
                root: 7,
                page: page(42, 7, vec![row(10, "ordinary.txt")]),
            }))
        ));
        assert_eq!(model.session(), Some(42));
        assert_eq!(model.open_archives()[0].path, PathBuf::from("actual.zip"));
        assert_eq!(model.recent_archives().len(), 1);
        assert_eq!(model.recent_archives()[0].size, Some(123));
        let close = model.start(Request::Close { session: 42 }).unwrap();
        model.cancel(JobClass::Browse);
        assert!(model.finish(close.id, Ok(Response::Closed { session: 42 })));
        assert!(model.archive.is_none() && model.page.is_none());
        assert!(model.open_archives().is_empty());
        assert_eq!(model.recent_archives().len(), 1);
        assert!(model.start(Request::Activate { session: 42 }).is_err());
    }

    #[test]
    fn real_sequential_queue_and_history_preserve_captured_job_ids() {
        let mut model = UiModel::default();
        opened(&mut model);
        let start = model
            .start(Request::Verify {
                session: 12,
                selection: Selection::All,
            })
            .unwrap();
        let request = Request::Create {
            inputs: vec!["ordinary.txt".into()],
            output: "archive.zip".into(),
            preset: CreatePreset::Parallel,
        };
        let queued = model.enqueue_write(request.clone()).unwrap();
        let cancelled = model
            .enqueue_write(Request::Verify {
                session: 12,
                selection: Selection::All,
            })
            .unwrap();
        assert!(model.cancel_queued(cancelled));
        assert!(model.take_next_write().is_none());
        assert!(model.start(Request::Close { session: 12 }).is_err());
        let verified = Verification {
            session: 12,
            files: 2,
            bytes: 23,
        };
        assert!(model.finish(start.id, Ok(Response::Verified(verified.clone()))));
        assert_eq!(model.notice, Some(Notice::Verified(verified.clone())));
        let job = model.take_next_write().unwrap();
        assert_eq!(job.id, queued);
        assert_eq!(job.request, request);
        assert!(model.take_next_write().is_none());
        let completed = Completed {
            output: "archive.zip".into(),
            entries: 1,
            bytes: 23,
            warnings: vec![],
        };
        assert!(model.finish(queued, Ok(Response::Completed(completed.clone()))));
        assert!(model.pending_operations().is_empty());
        assert_eq!(model.history().len(), 3);
        assert_eq!(model.history()[0].subject.as_deref(), Some("archive.zip"));
        assert_eq!(model.history()[1].subject.as_deref(), Some("sample.zip"));
        assert_eq!(model.history()[2].subject.as_deref(), Some("sample.zip"));
        assert_eq!(
            model.history()[0].outcome,
            OperationOutcome::Completed(completed)
        );
        assert_eq!(
            model.history()[1].outcome,
            OperationOutcome::Verified(verified)
        );
        assert_eq!(model.history()[2].outcome, OperationOutcome::Cancelled);
        assert!(model.history()[2].started_at.is_none());
    }

    #[test]
    fn stale_and_invalid_image_responses_never_replace_current_preview() {
        let mut model = UiModel::default();
        opened(&mut model);
        assert!(model.select(10, false));
        let stale = model
            .start(Request::ImagePreview {
                session: 12,
                entry: 10,
            })
            .unwrap();
        assert!(model.select(11, false));
        let active = model
            .start(Request::ImagePreview {
                session: 12,
                entry: 11,
            })
            .unwrap();
        let old = VerifiedImage {
            session: 12,
            entry: 10,
            width: 1,
            height: 1,
            source_bytes: 64,
            pixels_rgba: Arc::from([1u8, 2, 3, 255]),
        };
        assert!(!model.finish(stale.id, Ok(Response::ImagePreview(old))));
        assert!(model.image_preview.is_none());
        let invalid = VerifiedImage {
            session: 12,
            entry: 11,
            width: 2,
            height: 1,
            source_bytes: 64,
            pixels_rgba: Arc::from([1u8, 2, 3, 255]),
        };
        assert!(model.finish(active.id, Ok(Response::ImagePreview(invalid))));
        assert!(model.image_preview.is_none());
        assert!(matches!(model.notice, Some(Notice::Error(_))));
    }
}

#[cfg(test)]
#[path = "additional_model_tests.rs"]
mod additional_model_tests;

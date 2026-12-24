use std::{
    collections::BTreeSet,
    fmt,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

pub type SessionId = u64;
pub type EntryId = u64;
pub type FolderId = u64;
pub type JobId = u64;

pub const PAGE_LIMIT: usize = 256;
pub const PREVIEW_LIMIT: usize = 64 * 1024;
pub const QUERY_LIMIT: usize = 1024;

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
}

impl UiError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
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
    pub entry_count: usize,
    pub unsupported_entries: usize,
    pub root: FolderId,
    pub page: BrowserPage,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArchiveInfo {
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
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Response {
    Opened(OpenedArchive),
    Page(BrowserPage),
    Preview(Preview),
    Completed(Completed),
}

/// Backend is shared with the application's native adapter. execute runs off the
/// UI thread. It must obey cancellation, close temporary data on failure, and
/// return Completed only after the safe filesystem publication succeeds.
pub trait Backend: Send + Sync + 'static {
    fn execute(&self, request: Request, control: &OperationControl) -> Result<Response, UiError>;
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Progress {
    pub phase: String,
    pub completed_bytes: u64,
    pub total_bytes: Option<u64>,
}

#[derive(Default)]
struct ControlInner {
    cancelled: Arc<AtomicBool>,
    progress: Mutex<Progress>,
}

#[derive(Clone, Default)]
pub struct OperationControl(Arc<ControlInner>);

impl OperationControl {
    /// The backend and its workers observe the same cancellation flag.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.0.cancelled.clone()
    }

    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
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
            Self::Open { .. } | Self::Browse { .. } | Self::Search { .. } => JobClass::Browse,
            Self::Preview { .. } => JobClass::Preview,
            Self::Extract { .. }
            | Self::ExtractFile { .. }
            | Self::Create { .. }
            | Self::CreateMixed { .. } => JobClass::Write,
        }
    }

    fn session(&self) -> Option<SessionId> {
        match self {
            Self::Browse { session, .. }
            | Self::Search { session, .. }
            | Self::Preview { session, .. }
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
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Notice {
    Error(UiError),
    Cancelled,
    Completed(Completed),
}

#[derive(Default)]
pub struct UiModel {
    pub archive: Option<ArchiveInfo>,
    pub page: Option<BrowserPage>,
    pub selected: BTreeSet<RowTarget>,
    pub preview_entry: Option<EntryId>,
    pub preview: Option<Preview>,
    pub notice: Option<Notice>,
    next_id: JobId,
    browsing: Option<Job>,
    previewing: Option<Job>,
    writing: Option<Job>,
}

impl UiModel {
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
        self.browsing
            .as_ref()
            .is_some_and(|j| matches!(j.request, Request::Open { .. }))
    }

    pub fn is_busy(&self, class: JobClass) -> bool {
        self.job(class).is_some()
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

    pub fn target_supported(&self, target: RowTarget) -> bool {
        self.page.as_ref().is_some_and(|page| {
            page.rows
                .iter()
                .any(|row| row.target == target && row.supported)
        })
    }

    pub fn focus_preview(&mut self, entry: EntryId) -> bool {
        if self.is_busy(JobClass::Browse) || !self.target_supported(RowTarget::Entry(entry)) {
            return false;
        }
        self.discard(JobClass::Preview);
        self.preview = None;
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

    pub fn start(&mut self, request: Request) -> Result<Job, UiError> {
        let class = request.class();
        if let Some(session) = request.session() {
            if self.session() != Some(session) || self.is_opening() {
                return Err(UiError::invalid("No matching archive is open"));
            }
        }
        match &request {
            Request::Open { path } => {
                if path.as_os_str().is_empty() || self.writing.is_some() {
                    return Err(UiError::invalid(
                        "Cannot open while an output operation is active",
                    ));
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
            Request::Extract {
                selection,
                destination,
                ..
            } => {
                if self.writing.is_some() || destination.as_os_str().is_empty() {
                    return Err(UiError::invalid("Cannot start extraction"));
                }
                let targets = match selection {
                    Selection::All => None,
                    Selection::Entries(ids) => Some(
                        ids.iter()
                            .copied()
                            .map(RowTarget::Entry)
                            .collect::<Vec<_>>(),
                    ),
                    Selection::Targets(targets) => Some(targets.clone()),
                };
                if let Some(targets) = targets {
                    if targets.is_empty()
                        || self.is_busy(JobClass::Browse)
                        || targets.iter().any(|target| {
                            !self.selected.contains(target) || !self.target_supported(*target)
                        })
                    {
                        return Err(UiError::invalid("Selection contains unavailable entries"));
                    }
                }
            }
            Request::ExtractFile { entry, output, .. } => {
                if self.writing.is_some()
                    || self.is_busy(JobClass::Browse)
                    || output.as_os_str().is_empty()
                    || self.single_file_selection().map(|r| r.target)
                        != Some(RowTarget::Entry(*entry))
                {
                    return Err(UiError::invalid("Select exactly one available file"));
                }
            }
            Request::Create { inputs, output, .. } => {
                if self.writing.is_some()
                    || self.is_opening()
                    || inputs.is_empty()
                    || output.as_os_str().is_empty()
                    || inputs.iter().any(|p| p == output)
                {
                    return Err(UiError::invalid("Invalid archive creation request"));
                }
            }
            Request::CreateMixed {
                balanced,
                stored,
                output,
            } => {
                if self.writing.is_some()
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
        if matches!(&request, Request::Search { query, .. } if query.trim().is_empty() || query.len() > QUERY_LIMIT)
        {
            return Err(UiError::invalid(
                "Enter a search term within the query limit",
            ));
        }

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
        } else if class == JobClass::Preview {
            self.preview = None;
        }
        // A background read must not erase a previous confirmed write result.
        if class == JobClass::Write || !matches!(self.notice, Some(Notice::Completed(_))) {
            self.notice = None;
        }
        let job = Job {
            id: self.next_id,
            request,
            control: OperationControl::default(),
        };
        *self.slot(class) = Some(job.clone());
        Ok(job)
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
        if job.control.is_cancelled() && class != JobClass::Write {
            self.notice = Some(Notice::Cancelled);
            return true;
        }
        let result = result.and_then(|result| {
            validate_response(&job.request, &result)?;
            Ok(result)
        });
        match result {
            Err(error) => {
                self.notice = Some(if error.kind == ErrorKind::Cancelled {
                    Notice::Cancelled
                } else {
                    Notice::Error(error)
                });
            }
            Ok(Response::Opened(archive)) => {
                // An accepted open replaces the archive session. A completed write
                // from the previous session must not mask the new archive caption.
                self.notice = None;
                self.page = Some(archive.page);
                self.archive = Some(ArchiveInfo {
                    session: archive.session,
                    name: archive.name,
                    entry_count: archive.entry_count,
                    unsupported_entries: archive.unsupported_entries,
                    root: archive.root,
                });
                self.selected.clear();
                self.preview_entry = None;
                self.preview = None;
            }
            Ok(Response::Page(page)) => {
                self.page = Some(page);
                self.selected.clear();
                self.preview_entry = None;
                self.preview = None;
            }
            Ok(Response::Preview(preview)) => self.preview = Some(preview),
            Ok(Response::Completed(completed)) => self.notice = Some(Notice::Completed(completed)),
        }
        true
    }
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
                entry_count: 2,
                unsupported_entries: 0,
                root: 7,
                page,
            }))
        ));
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
    fn old_open_response_cannot_replace_new_archive() {
        let mut model = UiModel::default();
        let old = model
            .start(Request::Open {
                path: "old.zip".into(),
            })
            .unwrap();
        opened(&mut model);
        assert!(old.control.is_cancelled());
        assert!(!model.finish(old.id, Err(UiError::new(ErrorKind::Io, "stale"))));
        assert_eq!(model.session(), Some(12));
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
    fn operation_control_is_shared_and_progress_preserved() {
        let c = OperationControl::default();
        let c2 = c.clone();
        c2.report(Progress {
            phase: "Writing".into(),
            completed_bytes: 4,
            total_bytes: Some(10),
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
}

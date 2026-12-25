//! Local, in-memory workspace records derived only from accepted backend
//! operations. No file inspection, network access or persistent history here.
use super::{
    Completed, CreatePreset, EntryId, FolderId, JobId, OpenedArchive, Request, RowTarget,
    Selection, SessionId, UiError, Verification,
};
use crate::format_contract::{
    ArchiveKind, CreateKind, FormatExtracted, FormatOpened, FormatVerified,
};
use std::path::PathBuf;
use std::{
    collections::VecDeque,
    time::{Duration, SystemTime},
};

pub const OPEN_ARCHIVE_LIMIT: usize = 8;
pub const RECENT_ARCHIVE_LIMIT: usize = 32;
pub const HISTORY_LIMIT: usize = 128;
pub const PENDING_OPERATION_LIMIT: usize = 16;
const PENDING_BYTES_LIMIT: usize = 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArchiveTab {
    pub format: Option<FormatOpened>,
    pub session: SessionId,
    pub name: String,
    pub path: PathBuf,
    pub entry_count: usize,
    pub unsupported_entries: usize,
    pub root: FolderId,
    pub opened_at: SystemTime,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecentArchive {
    pub path: PathBuf,
    pub name: String,
    /// Stored size observed during accepted open, not a current path lookup.
    pub size: Option<u64>,
    pub last_opened: SystemTime,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OperationKind {
    Extract,
    ExtractFile,
    Create,
    CreateParallel,
    CreateMixed,
    Verify,
}
impl OperationKind {
    pub fn of(request: &Request) -> Option<Self> {
        Some(match request {
            Request::Extract { .. } => Self::Extract,
            Request::ExtractFile { .. } => Self::ExtractFile,
            Request::Create {
                preset: CreatePreset::Parallel,
                ..
            } => Self::CreateParallel,
            Request::Create { .. } | Request::CreateAdditional { .. } => Self::Create,
            Request::CreateMixed { .. } => Self::CreateMixed,
            Request::Verify { .. } => Self::Verify,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Extract => "Extract archive",
            Self::ExtractFile => "Extract file",
            Self::Create => "Create archive",
            Self::CreateParallel => "Parallel creation",
            Self::CreateMixed => "Mixed creation",
            Self::Verify => "Verify archive",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OperationOutcome {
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
    Failed(UiError),
    Cancelled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OperationRecord {
    pub id: JobId,
    pub kind: OperationKind,
    /// Actual captured display name only. Never use as a source or output path.
    pub subject: Option<String>,
    pub requested_at: SystemTime,
    pub started_at: Option<SystemTime>,
    pub finished_at: SystemTime,
    pub elapsed: Option<Duration>,
    pub outcome: OperationOutcome,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingOperation {
    pub id: JobId,
    pub request: Request,
    pub queued_at: SystemTime,
    pub subject: Option<String>,
}

#[derive(Default)]
pub(super) struct Workspace {
    pub(super) tabs: Vec<ArchiveTab>,
    pub(super) recent: Vec<RecentArchive>,
    pub(super) history: VecDeque<OperationRecord>,
    pub(super) pending: VecDeque<PendingOperation>,
}

impl Workspace {
    pub(super) fn opened(
        &mut self,
        archive: &OpenedArchive,
        path: PathBuf,
        format: Option<FormatOpened>,
    ) {
        let now = SystemTime::now();
        self.tabs.push(ArchiveTab {
            format,
            session: archive.session,
            name: archive.name.clone(),
            path: path.clone(),
            entry_count: archive.entry_count,
            unsupported_entries: archive.unsupported_entries,
            root: archive.root,
            opened_at: now,
        });
        self.recent.retain(|old| old.path != path);
        self.recent.insert(
            0,
            RecentArchive {
                path,
                name: archive.name.clone(),
                size: archive.size,
                last_opened: now,
            },
        );
        self.recent.truncate(RECENT_ARCHIVE_LIMIT);
    }

    pub(super) fn record(&mut self, record: OperationRecord) {
        self.history.push_front(record);
        self.history.truncate(HISTORY_LIMIT);
    }

    /// Capture a display-only operation subject from the exact accepted tab
    /// or user-requested output name, before selection or tab state can change.
    pub(super) fn subject(&self, request: &Request) -> Option<String> {
        let name = match request {
            Request::Verify { session, .. }
            | Request::Extract { session, .. }
            | Request::ExtractFile { session, .. } => self
                .tabs
                .iter()
                .find(|tab| tab.session == *session)
                .map(|tab| tab.name.clone()),
            Request::Create { output, .. } | Request::CreateMixed { output, .. } => {
                display_basename(output)
            }
            Request::CreateAdditional { intent } => display_basename(&intent.output),
            _ => None,
        };
        name.filter(|value| !value.is_empty() && value.len() <= 8192)
    }

    pub(super) fn check_pending(&self, request: &Request) -> Result<(), UiError> {
        if self.pending.len() >= PENDING_OPERATION_LIMIT {
            return Err(UiError::invalid("Operation queue is full"));
        }
        fn path_weight(path: &std::path::Path) -> usize {
            path.as_os_str().len().saturating_add(128)
        }
        fn selection_weight(selection: &Selection) -> usize {
            match selection {
                Selection::All => 0,
                Selection::Entries(ids) => ids.len().saturating_mul(std::mem::size_of::<EntryId>()),
                Selection::Targets(targets) => targets
                    .len()
                    .saturating_mul(std::mem::size_of::<RowTarget>()),
            }
        }
        fn weight(request: &Request) -> usize {
            match request {
                Request::Extract {
                    selection,
                    destination,
                    ..
                } => path_weight(destination).saturating_add(selection_weight(selection)),
                Request::ExtractFile { output, .. } => path_weight(output),
                Request::Create { inputs, output, .. } => inputs
                    .iter()
                    .fold(path_weight(output), |n, p| n.saturating_add(path_weight(p))),
                Request::CreateAdditional { intent } => intent
                    .inputs
                    .iter()
                    .fold(path_weight(&intent.output), |n, p| {
                        n.saturating_add(path_weight(p))
                    }),
                Request::CreateMixed {
                    balanced,
                    stored,
                    output,
                } => balanced
                    .iter()
                    .chain(stored)
                    .fold(path_weight(output), |n, p| n.saturating_add(path_weight(p))),
                Request::Verify { selection, .. } => selection_weight(selection),
                _ => usize::MAX,
            }
            .saturating_add(std::mem::size_of::<PendingOperation>())
        }
        let total = self.pending.iter().fold(
            weight(request).saturating_add(self.subject(request).as_ref().map_or(0, String::len)),
            |n, p| {
                n.saturating_add(weight(&p.request))
                    .saturating_add(p.subject.as_ref().map_or(0, String::len))
            },
        );
        if total > PENDING_BYTES_LIMIT {
            return Err(UiError::invalid(
                "Operation queue exceeds its request memory budget",
            ));
        }
        Ok(())
    }
}

/// Display only, with no path access or path reconstruction.
pub(super) fn display_basename(path: &std::path::Path) -> Option<String> {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty() && name.len() <= 8192)
}

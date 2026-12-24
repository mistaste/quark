//! Extraction planning and transactional, no-overwrite publication.
//!
//! Input metadata is untrusted. The provider must integrity-check each entry
//! (including CRC and compressed stream termination); this crate independently
//! enforces output lengths, limits and pathname confinement. Paths are never
//! handed to the provider. The caller chooses an explicit new destination
//! directory. No implicit per-entry replacement, merging or suffixing.
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Mutex,
    },
};

use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;

#[cfg(feature = "extraction-profile")]
pub mod extraction_profile;

// Keep the non-profile build identical: the macro expands directly to the
// original expression when profiling is not explicitly enabled.
#[cfg(feature = "extraction-profile")]
macro_rules! profile_phase {
    ($phase:ident, $expression:expr) => {{
        let _scope = extraction_profile::Scope::start(extraction_profile::Phase::$phase);
        $expression
    }};
}
#[cfg(not(feature = "extraction-profile"))]
macro_rules! profile_phase {
    ($phase:ident, $expression:expr) => {
        $expression
    };
}

#[cfg(any(unix, windows))]
mod platform;
#[cfg(not(any(unix, windows)))]
compile_error!("quark-core extraction supports only Unix and Windows");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    Special,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputEntry {
    pub id: u64,
    pub raw_name: Vec<u8>,
    pub size: u64,
    pub kind: EntryKind,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_entries: usize,
    pub max_nodes: usize,
    pub max_depth: usize,
    pub max_path_bytes: usize,
    pub max_index_bytes: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
    pub max_workers: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 1_000_000,
            max_nodes: 2_000_000,
            max_depth: 128,
            max_path_bytes: 4096,
            max_index_bytes: 128 * 1024 * 1024,
            max_file_bytes: 64 * 1024 * 1024 * 1024,
            max_total_bytes: 256 * 1024 * 1024 * 1024,
            max_workers: 4,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedEntry {
    pub id: u64,
    pub size: u64,
    pub kind: EntryKind,
    pub components: Vec<String>,
}
#[derive(Debug)]
pub struct ExtractionPlan {
    entries: Vec<PlannedEntry>,
    directories: Vec<Vec<String>>,
    total_bytes: u64,
    limits: Limits,
}
impl ExtractionPlan {
    pub fn entries(&self) -> &[PlannedEntry] {
        &self.entries
    }
    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }
    pub fn directory_count(&self) -> usize {
        self.directories.len()
    }
}
/// Controls the per-file OS durability barrier for directory extraction.
/// OS-buffered writes can be lost on power loss and delayed writeback errors
/// may not be reported. SyncEachFile requests a per-file barrier, not a
/// guarantee that the entire transaction survives every kind of crash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtractionDurability {
    OsBuffered,
    SyncEachFile,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ExtractionResult {
    pub destination: PathBuf,
    pub files: usize,
    pub directories: usize,
    pub bytes: u64,
    /// Effective mode; marked archives and fewer than two files force strict.
    pub durability: ExtractionDurability,
}

#[derive(Debug)]
pub enum CoreError {
    InvalidPath {
        id: u64,
        reason: &'static str,
    },
    UnsupportedKind {
        id: u64,
        kind: EntryKind,
    },
    DuplicateId(u64),
    Conflict {
        first: String,
        second: String,
    },
    Limit(&'static str),
    InvalidDestination(&'static str),
    DestinationExists(PathBuf),
    Cancelled,
    SourceChanged(String),
    BuildOutput(String),
    Provider {
        id: u64,
        reason: String,
    },
    Length {
        id: u64,
        expected: u64,
        actual: u64,
    },
    Io {
        operation: &'static str,
        source: io::Error,
    },
    Cleanup {
        primary: Box<CoreError>,
        residual: PathBuf,
        source: io::Error,
    },
}
impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath { id, reason } => {
                write!(f, "Entry {id}: unsafe archive path ({reason})")
            }
            Self::UnsupportedKind { id, kind } => {
                write!(f, "Entry {id}: unsupported entry kind {kind:?}")
            }
            Self::DuplicateId(id) => write!(f, "Duplicate entry identifier {id}"),
            Self::Conflict { first, second } => {
                write!(f, "Conflicting archive paths {first:?} and {second:?}")
            }
            Self::Limit(which) => write!(f, "Extraction limit exceeded: {which}"),
            Self::InvalidDestination(reason) => write!(f, "Invalid destination: {reason}"),
            Self::DestinationExists(path) => {
                write!(f, "Destination already exists: {}", path.display())
            }
            Self::Cancelled => write!(f, "Extraction cancelled"),
            Self::SourceChanged(reason) => write!(f, "Source verification failed: {reason}"),
            Self::BuildOutput(reason) => write!(f, "Output creation failed: {reason}"),
            Self::Provider { id, reason } => write!(f, "Entry {id}: {reason}"),
            Self::Length {
                id,
                expected,
                actual,
            } => write!(f, "Entry {id}: expected {expected} bytes, got {actual}"),
            Self::Io { operation, source } => write!(f, "{operation}: {source}"),
            Self::Cleanup {
                primary,
                residual,
                source,
            } => write!(
                f,
                "{primary}; temporary data could not be entirely removed at {}: {source}",
                residual.display()
            ),
        }
    }
}
impl std::error::Error for CoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Cleanup { primary, .. } => Some(primary.as_ref()),
            _ => None,
        }
    }
}
fn io_err(operation: &'static str, source: io::Error) -> CoreError {
    CoreError::Io { operation, source }
}

#[derive(Debug)]
struct Node {
    actual: String,
    explicit: bool,
    directory: bool,
}

fn basic_component(s: &str) -> Result<(), &'static str> {
    if s.is_empty() || s == "." || s == ".." {
        return Err("empty, dot or parent component");
    }
    if s.ends_with('.') || s.ends_with(' ') {
        return Err("trailing dot or space");
    }
    if s.len() > 255 || s.encode_utf16().count() > 255 {
        return Err("component exceeds conservative filesystem length");
    }
    if s.chars().any(|c| {
        c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    }) {
        return Err("separator, device/ADS prefix, wildcard or control character");
    }
    // Win32 interprets the base stem before the first dot as a device name.
    // Spaces before that dot are also rejected for device names.
    let base = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let device = matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|n| n.len() == 1 && matches!(n.as_bytes()[0], b'1'..=b'9'));
    if device {
        return Err("reserved Windows device name");
    }
    Ok(())
}

/// Conservative cross-platform comparison: compatibility normalization and
/// full, locale-independent case-folding. Reject normalized unsafe spellings,
/// not just the raw spelling. Filesystem CREATE_NEW is still authoritative for
/// any extra filesystem-specific collision outside this equivalence relation.
fn component_key(s: &str) -> Result<String, &'static str> {
    basic_component(s)?;
    let normalized: String = s.nfkc().collect();
    basic_component(&normalized)?;
    let folded: String = normalized.case_fold().collect();
    let key: String = folded.nfkc().collect();
    basic_component(&key)?;
    Ok(key)
}

/// Strict UTF-8 names (legacy encodings require explicit, lossless decoding by
/// a caller and a new planning pass). Reject backslashes rather than treating
/// them as platform-dependent separators; ZIP names use slash.
fn parse_path(entry: &InputEntry, limits: Limits) -> Result<Vec<String>, CoreError> {
    let invalid = |reason| CoreError::InvalidPath {
        id: entry.id,
        reason,
    };
    if entry.raw_name.len() > limits.max_path_bytes {
        return Err(CoreError::Limit("path bytes"));
    }
    let raw = std::str::from_utf8(&entry.raw_name)
        .map_err(|_| invalid("name is not UTF-8; select a supported encoding"))?;
    let name = if entry.kind == EntryKind::Directory {
        raw.strip_suffix('/').unwrap_or(raw)
    } else {
        raw
    };
    let depth = name.split('/').count();
    if depth > limits.max_depth {
        return Err(CoreError::Limit("path depth"));
    }
    let mut components = Vec::with_capacity(depth);
    for part in name.split('/') {
        component_key(part).map_err(invalid)?;
        components.push(part.to_owned());
    }
    Ok(components)
}
fn charge(index_bytes: &mut usize, amount: usize, max: usize) -> Result<(), CoreError> {
    *index_bytes = index_bytes
        .checked_add(amount)
        .ok_or(CoreError::Limit("index bytes"))?;
    if *index_bytes > max {
        return Err(CoreError::Limit("index bytes"));
    }
    Ok(())
}

pub fn plan(input: &[InputEntry], limits: Limits) -> Result<ExtractionPlan, CoreError> {
    if input.len() > limits.max_entries {
        return Err(CoreError::Limit("entry count"));
    }
    // Conservative overhead estimate per entry/node in addition to all stored
    // path bytes. Avoid reserving memory from an unchecked record count.
    let mut index_bytes = 0usize;
    charge(
        &mut index_bytes,
        input
            .len()
            .checked_mul(128)
            .ok_or(CoreError::Limit("index bytes"))?,
        limits.max_index_bytes,
    )?;
    let mut nodes = BTreeMap::<String, Node>::new();
    let mut seen_ids = HashSet::new();
    let mut entries = Vec::new();
    let mut total_bytes = 0u64;
    for entry in input {
        if !seen_ids.insert(entry.id) {
            return Err(CoreError::DuplicateId(entry.id));
        }
        match entry.kind {
            EntryKind::File => {
                if entry.size > limits.max_file_bytes {
                    return Err(CoreError::Limit("file bytes"));
                }
                total_bytes = total_bytes
                    .checked_add(entry.size)
                    .ok_or(CoreError::Limit("total bytes"))?;
                if total_bytes > limits.max_total_bytes {
                    return Err(CoreError::Limit("total bytes"));
                }
            }
            EntryKind::Directory if entry.size == 0 => {}
            EntryKind::Directory => {
                return Err(CoreError::Length {
                    id: entry.id,
                    expected: 0,
                    actual: entry.size,
                })
            }
            kind => return Err(CoreError::UnsupportedKind { id: entry.id, kind }),
        }
        let components = parse_path(entry, limits)?;
        charge(
            &mut index_bytes,
            entry
                .raw_name
                .len()
                .saturating_add(components.len().saturating_mul(24)),
            limits.max_index_bytes,
        )?;
        let mut key = String::new();
        let mut actual = String::new();
        for (position, component) in components.iter().enumerate() {
            if position != 0 {
                key.push('/');
                actual.push('/');
            }
            actual.push_str(component);
            key.push_str(
                &component_key(component).map_err(|reason| CoreError::InvalidPath {
                    id: entry.id,
                    reason,
                })?,
            );
            let last = position + 1 == components.len();
            let directory = !last || entry.kind == EntryKind::Directory;
            if let Some(old) = nodes.get_mut(&key) {
                // A different spelling of an implicit directory is also a
                // conflict, even when the leaves themselves would not collide.
                if old.actual != actual || old.directory != directory || (last && old.explicit) {
                    return Err(CoreError::Conflict {
                        first: old.actual.clone(),
                        second: actual,
                    });
                }
                if last {
                    old.explicit = true;
                }
            } else {
                if nodes.len() >= limits.max_nodes {
                    return Err(CoreError::Limit("index nodes"));
                }
                charge(
                    &mut index_bytes,
                    192usize
                        .saturating_add(key.len())
                        .saturating_add(actual.len()),
                    limits.max_index_bytes,
                )?;
                nodes.insert(
                    key.clone(),
                    Node {
                        actual: actual.clone(),
                        explicit: last,
                        directory,
                    },
                );
            }
        }
        entries.push(PlannedEntry {
            id: entry.id,
            size: entry.size,
            kind: entry.kind,
            components,
        });
    }
    let mut directories = Vec::new();
    for node in nodes.into_values().filter(|n| n.directory) {
        // Peak construction also includes the derived directories.
        let depth = node.actual.split('/').count();
        charge(
            &mut index_bytes,
            node.actual.len().saturating_add(depth.saturating_mul(24)),
            limits.max_index_bytes,
        )?;
        directories.push(
            node.actual
                .split('/')
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        );
    }
    directories.sort_unstable_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    Ok(ExtractionPlan {
        entries,
        directories,
        total_bytes,
        limits,
    })
}

pub(crate) fn stage_name() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    let suffix = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    Ok(format!(".quark-stage-{suffix}"))
}

pub(crate) fn identity_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "staged object identity or type changed",
    )
}
pub(crate) fn invalid_input(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}

struct BoundedWriter<'a> {
    output: &'a mut std::fs::File,
    written: u64,
    expected: u64,
    total: &'a AtomicU64,
    max_total: u64,
    failed: bool,
    cancelled: &'a AtomicBool,
    abort: &'a AtomicBool,
}
impl Write for BoundedWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.failed {
            return Err(io::Error::other("prior write failed"));
        }
        if self.cancelled.load(Ordering::Acquire) || self.abort.load(Ordering::Acquire) {
            self.failed = true;
            return Err(io::Error::other("extraction cancelled"));
        }
        let amount =
            u64::try_from(bytes.len()).map_err(|_| invalid_input("write length overflow"))?;
        if amount > self.expected.saturating_sub(self.written) {
            self.failed = true;
            return Err(invalid_input("entry expands beyond declared length"));
        }
        let mut current = self.total.load(Ordering::Acquire);
        loop {
            let Some(next) = current
                .checked_add(amount)
                .filter(|sum| *sum <= self.max_total)
            else {
                self.failed = true;
                return Err(invalid_input("total output budget exceeded"));
            };
            match self.total.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
        match profile_phase!(OutputWrite, self.output.write(bytes)) {
            Ok(count) => {
                let count64 = count as u64;
                self.total.fetch_sub(amount - count64, Ordering::AcqRel);
                self.written += count64;
                Ok(count)
            }
            Err(e) => {
                self.failed = true;
                self.total.fetch_sub(amount, Ordering::AcqRel);
                Err(e)
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

fn lock_error<T>(_: std::sync::PoisonError<T>) -> CoreError {
    io_err(
        "extraction state",
        io::Error::other("worker state poisoned"),
    )
}

fn execute_inner(
    plan: &ExtractionPlan,
    transaction: &Mutex<platform::Transaction>,
    cancel: &AtomicBool,
    mark: &platform::Origin,
    durability: ExtractionDurability,
    copy: &(impl Fn(u64, &mut dyn Write, &dyn Fn(u64) -> bool) -> Result<u64, String> + Sync),
) -> Result<(), CoreError> {
    for directory in &plan.directories {
        if cancel.load(Ordering::Acquire) {
            return Err(CoreError::Cancelled);
        }
        profile_phase!(
            DirectoryCreate,
            transaction
                .lock()
                .map_err(lock_error)?
                .mkdir(directory)
                .map_err(|e| io_err("create staged directory", e))
        )?;
    }
    let jobs = plan
        .entries
        .iter()
        .filter(|e| e.kind == EntryKind::File)
        .collect::<Vec<_>>();
    let workers = plan.limits.max_workers.clamp(1, 8).min(jobs.len());
    let next = AtomicUsize::new(0);
    let total = AtomicU64::new(0);
    let abort = AtomicBool::new(false);
    let failure = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let worker = || {
                while !abort.load(Ordering::Acquire) && !cancel.load(Ordering::Acquire) {
                    let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)).copied() else {
                        break;
                    };
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                        || -> Result<(), CoreError> {
                            let mut file = profile_phase!(
                                FileCreate,
                                profile_phase!(FileCreateLockWait, transaction.lock())
                                    .map_err(lock_error)?
                                    .create_file(&job.components, job.size)
                                    .map_err(|e| io_err("create staged file", e))
                            )?;
                            let mut writer = BoundedWriter {
                                output: &mut file,
                                written: 0,
                                expected: job.size,
                                total: &total,
                                max_total: plan.limits.max_total_bytes,
                                failed: false,
                                cancelled: cancel,
                                abort: &abort,
                            };
                            let control = |next_bytes: u64| {
                                !cancel.load(Ordering::Acquire)
                                    && !abort.load(Ordering::Acquire)
                                    && next_bytes <= job.size
                                    && next_bytes <= plan.limits.max_file_bytes
                            };
                            let claimed = profile_phase!(
                                ProviderInclusive,
                                copy(job.id, &mut writer, &control)
                            )
                            .map_err(|reason| {
                                if cancel.load(Ordering::Acquire) || abort.load(Ordering::Acquire) {
                                    CoreError::Cancelled
                                } else {
                                    CoreError::Provider { id: job.id, reason }
                                }
                            })?;
                            if writer.failed {
                                return Err(CoreError::Provider {
                                    id: job.id,
                                    reason: "provider ignored a failed output write".to_owned(),
                                });
                            }
                            if writer.written != job.size || claimed != writer.written {
                                return Err(CoreError::Length {
                                    id: job.id,
                                    expected: job.size,
                                    actual: writer.written,
                                });
                            }
                            profile_phase!(Flush, writer.flush())
                                .map_err(|e| io_err("flush staged file", e))?;
                            profile_phase!(
                                FileProvenance,
                                profile_phase!(FileProvenanceLockWait, transaction.lock())
                                    .map_err(lock_error)?
                                    .mark_file(&job.components, &file, mark)
                            )
                            .map_err(|e| io_err("propagate source provenance", e))?;
                            if durability == ExtractionDurability::SyncEachFile {
                                profile_phase!(DurableSync, file.sync_all())
                                    .map_err(|e| io_err("sync staged file", e))?;
                            }
                            Ok(())
                        },
                    ))
                    .unwrap_or_else(|_| {
                        Err(CoreError::Provider {
                            id: job.id,
                            reason: "source provider panicked".to_owned(),
                        })
                    });
                    if let Err(err) = result {
                        if let Ok(mut first) = failure.lock() {
                            if first.is_none() {
                                *first = Some(err);
                            }
                        }
                        abort.store(true, Ordering::Release);
                        break;
                    }
                }
            };
            scope.spawn(worker);
        }
    });
    if let Some(err) = failure.into_inner().map_err(lock_error)? {
        return Err(err);
    }
    if cancel.load(Ordering::Acquire) {
        return Err(CoreError::Cancelled);
    }
    if total.load(Ordering::Acquire) != plan.total_bytes {
        return Err(CoreError::Limit("actual total bytes differ from plan"));
    }
    Ok(())
}

/// For synthetic fixtures or a caller that has already established the input
/// archive is unmarked. Real archive extraction should use execute_with_origin.
pub fn execute(
    plan: &ExtractionPlan,
    destination: &Path,
    cancel: &AtomicBool,
    copy: impl Fn(u64, &mut dyn Write, &dyn Fn(u64) -> bool) -> Result<u64, String> + Sync,
) -> Result<ExtractionResult, CoreError> {
    execute_with_origin(plan, destination, cancel, None, copy)
}

pub fn execute_with_origin(
    plan: &ExtractionPlan,
    destination: &Path,
    cancel: &AtomicBool,
    origin: Option<&Path>,
    copy: impl Fn(u64, &mut dyn Write, &dyn Fn(u64) -> bool) -> Result<u64, String> + Sync,
) -> Result<ExtractionResult, CoreError> {
    let held = origin
        .map(platform::open_origin)
        .transpose()
        .map_err(|e| io_err("open source for provenance", e))?;
    execute_with_origin_guard(
        plan,
        destination,
        cancel,
        origin.zip(held.as_ref()),
        || Ok(()),
        copy,
    )
}

/// Use the archive's held source file and a final source-identity gate. The
/// callback must not mutate the source or use its sequential read cursor.
pub fn execute_with_origin_guard(
    plan: &ExtractionPlan,
    destination: &Path,
    cancel: &AtomicBool,
    origin: Option<(&Path, &std::fs::File)>,
    before_publish: impl Fn() -> Result<(), String>,
    copy: impl Fn(u64, &mut dyn Write, &dyn Fn(u64) -> bool) -> Result<u64, String> + Sync,
) -> Result<ExtractionResult, CoreError> {
    execute_with_origin_guard_mode(
        plan,
        destination,
        cancel,
        origin,
        ExtractionDurability::SyncEachFile,
        before_publish,
        copy,
    )
}

/// Explicit persistence choice; marked sources and fewer than two regular
/// files always use the existing strict per-file synchronization. Only synthetic
/// fixtures or already-established unmarked inputs may omit the held origin.
/// Real archives must provide their held file and final source-identity guard.
pub fn execute_with_origin_guard_mode(
    plan: &ExtractionPlan,
    destination: &Path,
    cancel: &AtomicBool,
    origin: Option<(&Path, &std::fs::File)>,
    requested: ExtractionDurability,
    before_publish: impl Fn() -> Result<(), String>,
    copy: impl Fn(u64, &mut dyn Write, &dyn Fn(u64) -> bool) -> Result<u64, String> + Sync,
) -> Result<ExtractionResult, CoreError> {
    if !destination.is_absolute() {
        return Err(CoreError::InvalidDestination("absolute path required"));
    }
    let leaf = destination
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(CoreError::InvalidDestination("new directory name required"))?;
    component_key(leaf).map_err(CoreError::InvalidDestination)?;
    let parent = destination.parent().ok_or(CoreError::InvalidDestination(
        "existing parent directory required",
    ))?;
    if cancel.load(Ordering::Acquire) {
        return Err(CoreError::Cancelled);
    }
    let mark = platform::Origin::read(origin).map_err(|e| io_err("read source provenance", e))?;
    let durability = if requested == ExtractionDurability::SyncEachFile
        || mark.has_mark()
        || plan
            .entries
            .iter()
            .filter(|entry| entry.kind == EntryKind::File)
            .take(2)
            .count()
            < 2
    {
        ExtractionDurability::SyncEachFile
    } else {
        ExtractionDurability::OsBuffered
    };
    let transaction = Mutex::new(
        profile_phase!(StageInit, platform::Transaction::new(parent, leaf)).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                CoreError::DestinationExists(destination.to_owned())
            } else {
                io_err("create private staging directory", e)
            }
        })?,
    );
    let work = execute_inner(plan, &transaction, cancel, &mark, durability, &copy);
    let mut transaction = transaction.into_inner().map_err(lock_error)?;
    let outcome = work.and_then(|()| {
        if cancel.load(Ordering::Acquire) {
            return Err(CoreError::Cancelled);
        }
        profile_phase!(DirectoryProvenance, transaction.mark_directories(&mark))
            .map_err(|e| io_err("propagate directory provenance", e))?;
        profile_phase!(VerifyStage, transaction.verify_stage())
            .map_err(|e| io_err("verify staged identities and membership", e))?;
        profile_phase!(SourceGuard, {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(before_publish))
                .map_err(|_| CoreError::SourceChanged("source guard panicked".to_owned()))?
                .map_err(CoreError::SourceChanged)?;
            mark.verify()
                .map_err(|e| io_err("recheck source provenance", e))
        })?;
        if cancel.load(Ordering::Acquire) {
            return Err(CoreError::Cancelled);
        }
        profile_phase!(Publish, transaction.publish(leaf)).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                CoreError::DestinationExists(destination.to_owned())
            } else {
                io_err("publish staged output without replacement", e)
            }
        })?;
        Ok(ExtractionResult {
            destination: destination.to_owned(),
            files: plan
                .entries
                .iter()
                .filter(|entry| entry.kind == EntryKind::File)
                .count(),
            directories: plan.directories.len(),
            bytes: plan.total_bytes,
            durability,
        })
    });
    match outcome {
        Ok(result) => Ok(result),
        Err(primary) => {
            let residual = transaction.residual();
            if let Err(source) = transaction.cleanup() {
                Err(CoreError::Cleanup {
                    primary: Box::new(primary),
                    residual,
                    source,
                })
            } else {
                Err(primary)
            }
        }
    }
}

/// Result of exclusive publication of one newly-created regular file. The
/// archive is successfully published even when removing its now-empty private
/// staging directory fails; the warning reports that residual path.
#[derive(Debug)]
pub struct FilePublication {
    pub destination: PathBuf,
    pub bytes: u64,
    pub cleanup_warning: Option<String>,
}
/// Create a regular file in the same private staging transaction used for
/// extraction. The trusted writer can seek (e.g. while creating ZIP headers).
/// No existing destination is replaced, even on cancellation or a name race.
pub fn publish_new_file(
    destination: &Path,
    cancel: &AtomicBool,
    write: impl FnOnce(&mut std::fs::File) -> Result<(), String>,
) -> Result<FilePublication, CoreError> {
    if !destination.is_absolute() {
        return Err(CoreError::InvalidDestination("absolute path required"));
    }
    let leaf = destination
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(CoreError::InvalidDestination("new file name required"))?;
    component_key(leaf).map_err(CoreError::InvalidDestination)?;
    let parent = destination.parent().ok_or(CoreError::InvalidDestination(
        "existing parent directory required",
    ))?;
    if cancel.load(Ordering::Acquire) {
        return Err(CoreError::Cancelled);
    }
    let mut transaction = platform::Transaction::new(parent, leaf).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            CoreError::DestinationExists(destination.to_owned())
        } else {
            io_err("create private staging directory", e)
        }
    })?;
    let outcome = (|| -> Result<u64, CoreError> {
        let mut file = transaction
            .create_file(&["payload".to_owned()], 0)
            .map_err(|e| io_err("create staged output file", e))?;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| write(&mut file)))
            .map_err(|_| CoreError::BuildOutput("output writer panicked".to_owned()))?
            .map_err(|e| {
                if cancel.load(Ordering::Acquire) {
                    CoreError::Cancelled
                } else {
                    CoreError::BuildOutput(e)
                }
            })?;
        file.flush().map_err(|e| io_err("flush staged output", e))?;
        file.sync_all()
            .map_err(|e| io_err("sync staged output", e))?;
        let size = file
            .metadata()
            .map_err(|e| io_err("query staged output length", e))?
            .len();
        if cancel.load(Ordering::Acquire) {
            return Err(CoreError::Cancelled);
        }
        transaction.publish_file(&file, leaf, size).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                CoreError::DestinationExists(destination.to_owned())
            } else {
                io_err("publish staged file without replacement", e)
            }
        })?;
        Ok(size)
    })();
    let residual = transaction.residual();
    let cleanup = transaction.cleanup();
    match (outcome, cleanup) {
        (Ok(bytes), cleanup) => Ok(FilePublication {
            destination: destination.to_owned(),
            bytes,
            cleanup_warning: cleanup.err().map(|e| {
                format!(
                    "published file; residual stage at {}: {e}",
                    residual.display()
                )
            }),
        }),
        (Err(primary), Ok(())) => Err(primary),
        (Err(primary), Err(source)) => Err(CoreError::Cleanup {
            primary: Box::new(primary),
            residual,
            source,
        }),
    }
}

/// Extract one regular entry to an explicit new filename without creating a
/// wrapper directory. The original archive name is still validated. The provider
/// must verify source integrity, including CRC and stream termination.
pub fn extract_new_file(
    entry: &InputEntry,
    destination: &Path,
    cancel: &AtomicBool,
    origin: Option<(&Path, &std::fs::File)>,
    before_publish: impl Fn() -> Result<(), String>,
    copy: impl Fn(u64, &mut dyn Write, &dyn Fn(u64) -> bool) -> Result<u64, String> + Sync,
) -> Result<FilePublication, CoreError> {
    if entry.kind != EntryKind::File {
        return Err(CoreError::UnsupportedKind {
            id: entry.id,
            kind: entry.kind,
        });
    }
    let limits = Limits::default();
    let validated = plan(std::slice::from_ref(entry), limits)?;
    let job = &validated.entries[0];
    if !destination.is_absolute() {
        return Err(CoreError::InvalidDestination("absolute path required"));
    }
    let leaf = destination
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(CoreError::InvalidDestination("new file name required"))?;
    component_key(leaf).map_err(CoreError::InvalidDestination)?;
    let parent = destination.parent().ok_or(CoreError::InvalidDestination(
        "existing parent directory required",
    ))?;
    if cancel.load(Ordering::Acquire) {
        return Err(CoreError::Cancelled);
    }
    let mark = platform::Origin::read(origin).map_err(|e| io_err("read source provenance", e))?;
    let mut transaction = platform::Transaction::new(parent, leaf).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            CoreError::DestinationExists(destination.to_owned())
        } else {
            io_err("create private staging directory", e)
        }
    })?;
    let outcome = (|| -> Result<u64, CoreError> {
        let parts = ["payload".to_owned()];
        let mut file = transaction
            .create_file(&parts, job.size)
            .map_err(|e| io_err("create staged output file", e))?;
        let total = AtomicU64::new(0);
        let abort = AtomicBool::new(false);
        let mut writer = BoundedWriter {
            output: &mut file,
            written: 0,
            expected: job.size,
            total: &total,
            max_total: limits.max_total_bytes,
            failed: false,
            cancelled: cancel,
            abort: &abort,
        };
        let gate = |next_bytes: u64| !cancel.load(Ordering::Acquire) && next_bytes <= job.size;
        let claimed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            copy(job.id, &mut writer, &gate)
        }))
        .map_err(|_| CoreError::Provider {
            id: job.id,
            reason: "source provider panicked".to_owned(),
        })?
        .map_err(|reason| {
            if cancel.load(Ordering::Acquire) {
                CoreError::Cancelled
            } else {
                CoreError::Provider { id: job.id, reason }
            }
        })?;
        if cancel.load(Ordering::Acquire) {
            return Err(CoreError::Cancelled);
        }
        if writer.failed {
            return Err(CoreError::Provider {
                id: job.id,
                reason: "provider ignored a failed output write".to_owned(),
            });
        }
        if writer.written != job.size || claimed != writer.written {
            return Err(CoreError::Length {
                id: job.id,
                expected: job.size,
                actual: writer.written,
            });
        }
        writer.flush().map_err(|e| io_err("flush staged file", e))?;
        transaction
            .mark_file(&parts, &file, &mark)
            .map_err(|e| io_err("propagate source provenance", e))?;
        file.sync_all().map_err(|e| io_err("sync staged file", e))?;
        transaction
            .verify_stage()
            .map_err(|e| io_err("verify staged identities and membership", e))?;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(before_publish))
            .map_err(|_| CoreError::SourceChanged("source guard panicked".to_owned()))?
            .map_err(CoreError::SourceChanged)?;
        mark.verify()
            .map_err(|e| io_err("recheck source provenance", e))?;
        if cancel.load(Ordering::Acquire) {
            return Err(CoreError::Cancelled);
        }
        transaction
            .publish_file(&file, leaf, job.size)
            .map_err(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    CoreError::DestinationExists(destination.to_owned())
                } else {
                    io_err("publish staged file without replacement", e)
                }
            })?;
        Ok(job.size)
    })();
    let residual = transaction.residual();
    let cleanup = transaction.cleanup();
    match (outcome, cleanup) {
        (Ok(bytes), cleanup) => Ok(FilePublication {
            destination: destination.to_owned(),
            bytes,
            cleanup_warning: cleanup.err().map(|e| {
                format!(
                    "published file; residual stage at {}: {e}",
                    residual.display()
                )
            }),
        }),
        (Err(primary), Ok(())) => Err(primary),
        (Err(primary), Err(source)) => Err(CoreError::Cleanup {
            primary: Box::new(primary),
            residual,
            source,
        }),
    }
}

// Unknown-size providers have no declared final length. Keep an independent
// sticky error latch on their I/O facade, including an ignored flush failure.
// The existing known-size writer and all its call sites remain unchanged.
struct StreamProviderWriter<'a, W: Write> {
    inner: &'a mut W,
    failed: bool,
}
impl<W: Write> Write for StreamProviderWriter<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.failed {
            return Err(io::Error::other("prior stream I/O failed"));
        }
        let result = self.inner.write(bytes);
        if result.is_err() {
            self.failed = true;
        }
        result
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other("prior stream I/O failed"));
        }
        let result = self.inner.flush();
        if result.is_err() {
            self.failed = true;
        }
        result
    }
}

/// The explicitly selected single stream and independent maximum decoded bytes.
#[derive(Clone, Copy, Debug)]
pub struct StreamInput<'a> {
    pub id: u64,
    pub raw_name: &'a [u8],
    pub max_bytes: u64,
}

/// Extract one unknown-length compressed payload in one pass into a private
/// staged file. Only a trusted format provider may return success, after its
/// complete stream terminator and available integrity checks. The explicit
/// cap is enforced independently of provider claims; exact length is sealed
/// before provenance/strict sync and exclusive publication.
pub fn extract_new_stream<T>(
    input: StreamInput<'_>,
    destination: &Path,
    cancel: &AtomicBool,
    origin: Option<(&Path, &std::fs::File)>,
    before_publish: impl Fn() -> Result<(), String>,
    copy: impl FnOnce(u64, &mut dyn Write, &dyn Fn(u64) -> bool) -> Result<(u64, T), String>,
) -> Result<(FilePublication, T), CoreError> {
    let StreamInput {
        id,
        raw_name,
        max_bytes,
    } = input;
    let limits = Limits::default();
    if max_bytes > limits.max_file_bytes || max_bytes > limits.max_total_bytes {
        return Err(CoreError::Limit("stream output bytes"));
    }
    if raw_name.len() > limits.max_path_bytes {
        return Err(CoreError::InvalidPath {
            id,
            reason: "archive path exceeds length limit",
        });
    }
    let entry = InputEntry {
        id,
        raw_name: raw_name.to_vec(),
        size: 0,
        kind: EntryKind::File,
    };
    plan(std::slice::from_ref(&entry), limits)?;
    if !destination.is_absolute() {
        return Err(CoreError::InvalidDestination("absolute path required"));
    }
    let leaf = destination
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(CoreError::InvalidDestination("new file name required"))?;
    component_key(leaf).map_err(CoreError::InvalidDestination)?;
    let parent = destination.parent().ok_or(CoreError::InvalidDestination(
        "existing parent directory required",
    ))?;
    if cancel.load(Ordering::Acquire) {
        return Err(CoreError::Cancelled);
    }
    let mark = platform::Origin::read(origin).map_err(|e| io_err("read source provenance", e))?;
    let mut transaction = platform::Transaction::new(parent, leaf).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            CoreError::DestinationExists(destination.to_owned())
        } else {
            io_err("create private staging directory", e)
        }
    })?;
    let outcome = (|| -> Result<(u64, T), CoreError> {
        let parts = ["payload".to_owned()];
        let mut file = transaction
            .create_stream_file()
            .map_err(|e| io_err("create staged stream file", e))?;
        let total = AtomicU64::new(0);
        let abort = AtomicBool::new(false);
        let mut writer = BoundedWriter {
            output: &mut file,
            written: 0,
            expected: max_bytes,
            total: &total,
            max_total: limits.max_total_bytes,
            failed: false,
            cancelled: cancel,
            abort: &abort,
        };
        let gate = |next_bytes: u64| !cancel.load(Ordering::Acquire) && next_bytes <= max_bytes;
        let mut provider_writer = StreamProviderWriter {
            inner: &mut writer,
            failed: false,
        };
        let (claimed, result) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            copy(id, &mut provider_writer, &gate)
        }))
        .map_err(|_| CoreError::Provider {
            id,
            reason: "source provider panicked".to_owned(),
        })?
        .map_err(|reason| {
            if cancel.load(Ordering::Acquire) {
                CoreError::Cancelled
            } else {
                CoreError::Provider { id, reason }
            }
        })?;
        if cancel.load(Ordering::Acquire) {
            return Err(CoreError::Cancelled);
        }
        let provider_failed = provider_writer.failed;
        if provider_failed || writer.failed {
            return Err(CoreError::Provider {
                id,
                reason: "provider ignored a failed stream output write or flush".to_owned(),
            });
        }
        let actual = writer.written;
        if actual != claimed {
            return Err(CoreError::Length {
                id,
                expected: claimed,
                actual,
            });
        }
        writer.flush().map_err(|e| io_err("flush staged file", e))?;
        transaction
            .seal_stream_file(&file, actual)
            .map_err(|e| io_err("seal staged stream length", e))?;
        transaction
            .mark_file(&parts, &file, &mark)
            .map_err(|e| io_err("propagate source provenance", e))?;
        file.sync_all().map_err(|e| io_err("sync staged file", e))?;
        transaction
            .verify_stage()
            .map_err(|e| io_err("verify staged identities and membership", e))?;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(before_publish))
            .map_err(|_| CoreError::SourceChanged("source guard panicked".to_owned()))?
            .map_err(CoreError::SourceChanged)?;
        mark.verify()
            .map_err(|e| io_err("recheck source provenance", e))?;
        if cancel.load(Ordering::Acquire) {
            return Err(CoreError::Cancelled);
        }
        transaction.publish_file(&file, leaf, actual).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                CoreError::DestinationExists(destination.to_owned())
            } else {
                io_err("publish staged file without replacement", e)
            }
        })?;
        Ok((actual, result))
    })();
    let residual = transaction.residual();
    let cleanup = transaction.cleanup();
    match (outcome, cleanup) {
        (Ok((bytes, value)), cleanup) => Ok((
            FilePublication {
                destination: destination.to_owned(),
                bytes,
                cleanup_warning: cleanup.err().map(|e| {
                    format!(
                        "published file; residual stage at {}: {e}",
                        residual.display()
                    )
                }),
            },
            value,
        )),
        (Err(primary), Ok(())) => Err(primary),
        (Err(primary), Err(source)) => Err(CoreError::Cleanup {
            primary: Box::new(primary),
            residual,
            source,
        }),
    }
}

#[cfg(test)]
mod stream_stage_tests {
    use super::*;

    #[test]
    fn pending_stream_cannot_publish_or_seal_wrong_length() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let mut transaction = platform::Transaction::new(&root, "out").unwrap();
        let mut file = transaction.create_stream_file().unwrap();
        file.write_all(b"abc").unwrap();
        file.flush().unwrap();
        assert!(transaction.verify_stage().is_err());
        assert!(transaction.publish_file(&file, "out", 3).is_err());
        assert!(transaction.seal_stream_file(&file, 2).is_err());
        assert!(transaction.verify_stage().is_err());
        transaction.seal_stream_file(&file, 3).unwrap();
        assert!(transaction.seal_stream_file(&file, 3).is_err());
        transaction.verify_stage().unwrap();
        // Even a physical file shortened to a new internally consistent
        // length cannot override a previously sealed size at publication.
        file.set_len(2).unwrap();
        assert!(transaction.publish_file(&file, "out", 2).is_err());
        // This test does not publish: the public extractor must do strict sync,
        // provenance application and original source checks before publication.
        drop(file);
        transaction.cleanup().unwrap();
        drop(transaction);
        assert!(!root.join("out").exists());
        assert!(std::fs::read_dir(&root).unwrap().next().is_none());
    }

    #[test]
    fn ignored_provider_flush_failure_is_sticky() {
        struct FailFlush;
        impl Write for FailFlush {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                Ok(b.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::other("synthetic flush failure"))
            }
        }
        let mut sink = FailFlush;
        let mut writer = StreamProviderWriter {
            inner: &mut sink,
            failed: false,
        };
        writer.write_all(b"abc").unwrap();
        let _ = writer.flush();
        assert!(writer.failed);
        assert!(writer.write_all(b"more").is_err());
        assert!(writer.flush().is_err());
    }

    #[test]
    fn ordinary_planned_file_cannot_use_unknown_size_seal() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let mut transaction = platform::Transaction::new(&root, "out").unwrap();
        let mut file = transaction.create_file(&["payload".to_owned()], 3).unwrap();
        file.write_all(b"abc").unwrap();
        file.flush().unwrap();
        assert!(transaction.seal_stream_file(&file, 3).is_err());
        transaction.verify_stage().unwrap();
        drop(file);
        transaction.cleanup().unwrap();
    }
}

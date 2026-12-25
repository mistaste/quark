//! Shared archive operations used by the desktop and command-line interfaces.
pub mod compound_tar_session;
pub mod format_session;
#[cfg(feature = "experimental-rar5-read")]
mod rar5_session;
#[cfg(feature = "experimental-rar5-read")]
mod rar_create;
pub mod stream_session;
pub mod tar_session;
pub use quark_core::ExtractionDurability;
mod parallel_create;
pub use parallel_create::create_zip_parallel;
use quark_core::{EntryKind, InputEntry, Limits};
use quark_formats::{Archive, ArchiveWriter, Entry, EntryId, OpenLimits, Preview, WriteMethod};
use quark_index::{Index, IndexBuilder};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Condvar, Mutex,
    },
};

#[derive(Debug)]
pub struct AppError(String, Option<quark_formats::SourceFailure>);
impl AppError {
    pub fn source_failure(&self) -> Option<quark_formats::SourceFailure> {
        self.1
    }
}
impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for AppError {}
fn err(e: impl fmt::Display) -> AppError {
    AppError(e.to_string(), None)
}
fn format_err(e: quark_formats::FormatError) -> AppError {
    let reason = match &e {
        quark_formats::FormatError::SourceChangedDetailed(reason) => Some(*reason),
        _ => None,
    };
    AppError(e.to_string(), reason)
}
pub type Result<T> = std::result::Result<T, AppError>;

/// Cancellation is shared by every worker. The progress counter advances only
/// for successful work, so a caller never receives a fabricated success.
pub type PauseSignal = Arc<(AtomicBool, Mutex<()>, Condvar)>;
/// UI-only observational progress. Counts mean processed members, never
/// durable publication. The worker-side state is bounded to eight active jobs.
#[derive(Clone, Debug, Default)]
pub struct ProgressDetail {
    pub total_bytes: Option<u64>,
    pub files_total: Option<u64>,
    pub files_processed: u64,
    pub active: Vec<MemberProgress>,
}
#[derive(Clone, Debug)]
pub struct MemberProgress {
    pub name: String,
    pub completed_bytes: u64,
    pub total_bytes: Option<u64>,
}
struct ObservedMember {
    key: u64,
    name: String,
    total: Option<u64>,
    bytes: Arc<AtomicU64>,
}
#[derive(Default)]
struct Observer {
    next: u64,
    total_bytes: Option<u64>,
    files_total: Option<u64>,
    files_processed: u64,
    active: Vec<ObservedMember>,
}
struct MemberTicket<'a> {
    control: &'a Control,
    key: Option<u64>,
    bytes: Option<Arc<AtomicU64>>,
    successful: bool,
}
impl MemberTicket<'_> {
    fn advance(&self, n: usize) {
        if let Some(bytes) = &self.bytes {
            bytes.fetch_add(n as u64, Ordering::Relaxed);
        }
    }
    fn finish(mut self) {
        self.successful = true;
    }
}
impl Drop for MemberTicket<'_> {
    fn drop(&mut self) {
        if let Some(observer) = &self.control.observer {
            let mut observer = observer.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(key) = self.key {
                observer.active.retain(|member| member.key != key);
            }
            if self.successful {
                observer.files_processed = observer.files_processed.saturating_add(1);
            }
        }
    }
}

#[derive(Default)]
pub struct Control {
    cancel: Arc<AtomicBool>,
    bytes: AtomicU64,
    pause: Option<PauseSignal>,
    stop_paused_siblings: AtomicBool,
    observer: Option<Mutex<Observer>>,
}
impl Control {
    pub fn from_cancel_flag(cancel: Arc<AtomicBool>) -> Self {
        Self {
            cancel,
            bytes: AtomicU64::new(0),
            pause: None,
            stop_paused_siblings: AtomicBool::new(false),
            observer: None,
        }
    }
    pub fn from_pause_flags(cancel: Arc<AtomicBool>, pause: PauseSignal) -> Self {
        Self {
            cancel,
            bytes: AtomicU64::new(0),
            pause: Some(pause),
            stop_paused_siblings: AtomicBool::new(false),
            observer: Some(Mutex::new(Observer::default())),
        }
    }
    pub fn cancel(&self) {
        if let Some(pause) = &self.pause {
            let (paused, lock, wake) = &**pause;
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            self.cancel.store(true, Ordering::Release);
            paused.store(false, Ordering::Release);
            wake.notify_all();
        } else {
            self.cancel.store(true, Ordering::Release);
        }
    }
    /// Keep the cancellation observation pure; only this explicit worker
    /// checkpoint may wait, and only with a GUI-requested pause signal.
    fn ready_if(&self, permitted: impl Fn() -> bool) -> bool {
        if self.cancelled() || !permitted() {
            return false;
        }
        let Some(pause) = &self.pause else {
            return true;
        };
        let (paused, lock, wake) = &**pause;
        if self.stop_paused_siblings.load(Ordering::Acquire) {
            return false;
        }
        if !paused.load(Ordering::Acquire) {
            return true;
        }
        {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            while paused.load(Ordering::Acquire)
                && !self.cancelled()
                && permitted()
                && !self.stop_paused_siblings.load(Ordering::Acquire)
            {
                // A sibling may lower the existing first-error fence without
                // a pause notification. Recheck that fence while waiting.
                let (next, _) = wake
                    .wait_timeout(guard, std::time::Duration::from_millis(50))
                    .unwrap_or_else(|e| e.into_inner());
                guard = next;
            }
        }
        !self.cancelled() && permitted() && !self.stop_paused_siblings.load(Ordering::Acquire)
    }
    // Terminal error already chosen in ordered parallel creation. Release
    // doomed sibling workers, without replacing that error or signalling a
    // user cancellation. Subsequent pause requests cannot block their join.
    fn stop_paused_siblings(&self) {
        if let Some(pause) = &self.pause {
            let (_, lock, wake) = &**pause;
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            self.stop_paused_siblings.store(true, Ordering::Release);
            wake.notify_all();
        }
    }
    fn ready(&self) -> bool {
        self.ready_if(|| true)
    }
    fn provider_ready(&self, permitted: impl Fn() -> bool) -> bool {
        // The original CLI/core callback remains literal when no pause is enabled.
        if self.pause.is_none() {
            permitted()
        } else {
            self.ready_if(permitted)
        }
    }
    fn note_plan(&self, files: usize, total: Option<u64>) {
        if let Some(observer) = &self.observer {
            let mut observer = observer.lock().unwrap_or_else(|e| e.into_inner());
            observer.files_total = Some(files as u64);
            observer.total_bytes = total;
        }
    }
    fn note_extraction_plan(&self, plan: &quark_core::ExtractionPlan) {
        if self.observer.is_some() {
            self.note_plan(
                plan.entries()
                    .iter()
                    .filter(|entry| entry.kind == EntryKind::File)
                    .count(),
                Some(plan.total_bytes()),
            );
        }
    }
    fn begin_planned_member(&self, plan: &quark_core::ExtractionPlan, id: u64) -> MemberTicket<'_> {
        // Existing archive-order plans permit a logarithmic lookup. If a
        // particular plan does not expose the matching ID, omit the name.
        if self.observer.is_some() {
            if let Ok(index) = plan.entries().binary_search_by_key(&id, |entry| entry.id) {
                let entry = &plan.entries()[index];
                if let Some(name) = entry.components.last() {
                    return self.begin_member(name.as_bytes(), Some(entry.size));
                }
            }
        }
        MemberTicket {
            control: self,
            key: None,
            bytes: None,
            successful: false,
        }
    }
    fn processed_file(&self) {
        if let Some(observer) = &self.observer {
            let mut observer = observer.lock().unwrap_or_else(|e| e.into_inner());
            observer.files_processed = observer.files_processed.saturating_add(1);
        }
    }
    fn begin_member(&self, raw: &[u8], total: Option<u64>) -> MemberTicket<'_> {
        let mut ticket = MemberTicket {
            control: self,
            key: None,
            bytes: None,
            successful: false,
        };
        if let Some(observer) = &self.observer {
            let mut observer = observer.lock().unwrap_or_else(|e| e.into_inner());
            if observer.active.len() < 8 {
                if let Some(key) = observer.next.checked_add(1) {
                    observer.next = key;
                    let bytes = Arc::new(AtomicU64::new(0));
                    let name = quark_index::display_bytes(raw).chars().take(160).collect();
                    observer.active.push(ObservedMember {
                        key,
                        name,
                        total,
                        bytes: bytes.clone(),
                    });
                    ticket.bytes = Some(bytes);
                    ticket.key = Some(key);
                }
            }
        }
        ticket
    }
    pub fn progress_detail(&self) -> Option<ProgressDetail> {
        let observer = self
            .observer
            .as_ref()?
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Some(ProgressDetail {
            total_bytes: observer.total_bytes,
            files_total: observer.files_total,
            files_processed: observer.files_processed,
            active: observer
                .active
                .iter()
                .map(|member| MemberProgress {
                    name: member.name.clone(),
                    completed_bytes: member.bytes.load(Ordering::Relaxed),
                    total_bytes: member.total,
                })
                .collect(),
        })
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }
    pub fn cancellation(&self) -> &AtomicBool {
        &self.cancel
    }
    fn check(&self) -> Result<()> {
        if !self.ready() {
            Err(err("Operation cancelled"))
        } else {
            Ok(())
        }
    }
    fn advance(&self, n: usize) {
        let mut current = self.bytes.load(Ordering::Relaxed);
        loop {
            match self.bytes.compare_exchange_weak(
                current,
                current.saturating_add(n as u64),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(next) => current = next,
            }
        }
    }
}
struct CountWriter<'a> {
    sink: &'a mut dyn Write,
    control: &'a Control,
    member: Option<&'a MemberTicket<'a>>,
}
impl Write for CountWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.control.cancelled() {
            return Err(io::Error::other("operation cancelled"));
        }
        let n = self.sink.write(buf)?;
        self.control.advance(n);
        if let Some(member) = self.member {
            member.advance(n);
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.sink.flush()
    }
}

/// Runs bounded verification jobs in archive order for error reporting.
/// A failure stops new jobs beyond its index, but earlier claimed jobs must
/// finish so the first error in original order is returned, not the fastest
/// failing worker. Already-running later copies are cooperatively cancelled.
fn verify_worker_count(items: &[&Entry], total: u64, worker_limit: Option<usize>) -> usize {
    worker_limit.unwrap_or_else(|| {
        let parallel_small_deflate = (2..=7).contains(&items.len())
            && total >= 64 * 1024 * 1024
            && items
                .iter()
                .all(|e| e.method == 8 && !e.encrypted && matches!(kind(e), EntryKind::File))
            && items
                .iter()
                .filter(|e| e.uncompressed_size >= 16 * 1024 * 1024)
                .take(2)
                .count()
                == 2;
        if (items.len() < 8 && !parallel_small_deflate) || (items.len() < 64 && total < 1024 * 1024)
        {
            1
        } else {
            std::thread::available_parallelism().map_or(1, usize::from)
        }
    })
}

fn verify_jobs(
    count: usize,
    worker_limit: usize,
    control: &Control,
    verify_one: impl Fn(usize, &dyn Fn() -> bool) -> Result<bool> + Sync,
) -> Result<usize> {
    control.check()?;
    let workers = worker_limit.clamp(1, 4).min(count);
    if workers <= 1 {
        let mut files = 0;
        for index in 0..count {
            control.check()?;
            files += usize::from(verify_one(index, &|| control.ready())?);
        }
        control.check()?;
        return Ok(files);
    }

    let next = AtomicUsize::new(0);
    let first_failed = AtomicUsize::new(count);
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let verify_one = &verify_one;
            let next = &next;
            let first_failed = &first_failed;
            handles.push(scope.spawn(move || {
                let mut files = 0;
                while !control.cancelled() {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= first_failed.load(Ordering::Acquire) {
                        break;
                    }
                    let keep_going =
                        || control.ready_if(|| index < first_failed.load(Ordering::Acquire));
                    match verify_one(index, &keep_going) {
                        Ok(is_file) => files += usize::from(is_file),
                        Err(error) => {
                            first_failed.fetch_min(index, Ordering::AcqRel);
                            return (files, Some((index, error)));
                        }
                    }
                }
                (files, None)
            }));
        }

        let mut files = 0;
        let mut failure: Option<(usize, AppError)> = None;
        for handle in handles {
            let (completed, worker_failure) = handle
                .join()
                .map_err(|_| err("Verification worker failed"))?;
            files += completed;
            if let Some((index, error)) = worker_failure {
                if failure.as_ref().is_none_or(|(first, _)| index < *first) {
                    failure = Some((index, error));
                }
            }
        }
        control.check()?;
        if let Some((_, error)) = failure {
            Err(error)
        } else {
            Ok(files)
        }
    })
}

/// Session archives have immutable entry IDs checked against their ordinals
/// during open. A small explicit selection can use those ordinals directly,
/// while larger selections keep the original archive-order scan.
fn select_entries<'a>(entries: &'a [Entry], ids: Option<&[u64]>) -> Result<Vec<&'a Entry>> {
    let Some(ids) = ids else {
        return Ok(entries.iter().collect());
    };
    if ids.is_empty() {
        return Err(err("Select at least one entry"));
    }
    if ids.len() <= 64 && ids.len() <= entries.len() / 16 {
        // Archive order and duplicate handling are identical to the scan.
        let mut wanted = ids.to_vec();
        wanted.sort_unstable();
        wanted.dedup();
        let mut selected = Vec::with_capacity(wanted.len());
        for id in wanted {
            let entry = usize::try_from(id)
                .ok()
                .and_then(|index| entries.get(index))
                .filter(|entry| entry.id.0 == id)
                .ok_or_else(|| err("Selection includes an unknown entry ID"))?;
            selected.push(entry);
        }
        return Ok(selected);
    }

    let wanted: HashSet<_> = ids.iter().copied().collect();
    let selected: Vec<_> = entries
        .iter()
        .filter(|e| wanted.contains(&e.id.0))
        .collect();
    if selected.len() != wanted.len() {
        return Err(err("Selection includes an unknown entry ID"));
    }
    Ok(selected)
}

pub struct Session {
    source: PathBuf,
    archive: Archive,
    index: Index,
}
impl Session {
    pub fn open(path: &Path, control: &Control) -> Result<Self> {
        control.check()?;
        let source = std::path::absolute(path).map_err(err)?;
        let archive =
            Archive::open_with_control(&source, OpenLimits::default(), &|| control.ready())
                .map_err(err)?;
        control.check()?;
        // Archive::open assigns checked record ordinals in entry order.
        // The specialized builder checks every ordinal; arbitrary-ID users
        // continue to use the general IndexBuilder constructor.
        let mut builder =
            IndexBuilder::new_sequential_entry_ids(quark_index::Limits::default()).map_err(err)?;
        for entry in archive.entries() {
            control.check()?;
            builder
                .push(entry.id.0, entry.raw_name.as_slice(), entry.is_dir)
                .map_err(err)?;
        }
        let index = builder.finish().map_err(err)?;
        control.check()?;
        Ok(Self {
            source,
            archive,
            index,
        })
    }

    pub fn source(&self) -> &Path {
        &self.source
    }
    /// Stored length from the already-validated held archive's original stamp.
    pub fn stored_size(&self) -> u64 {
        self.archive.stored_size()
    }
    pub fn entries(&self) -> &[Entry] {
        self.archive.entries()
    }
    pub fn index(&self) -> &Index {
        &self.index
    }
    fn select(&self, ids: Option<&[u64]>) -> Result<Vec<&Entry>> {
        select_entries(self.entries(), ids)
    }
    /// Revalidate the originally held archive; do not silently reopen a
    /// changed path when a retained browser session is activated.
    pub fn check_source(&self, control: &Control) -> Result<()> {
        control.check()?;
        self.archive.ensure_source_unchanged().map_err(format_err)?;
        control.check()
    }

    /// Conservative modeled allocated capacities for retained session limits.
    /// Does not include OS resources, allocator overhead, or transient jobs.
    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            .saturating_add(self.source.capacity())
            .saturating_add(self.archive.retained_heap_bytes())
            .saturating_add(self.index.retained_bytes())
    }

    /// A complete image input, not a partial text-preview prefix. Both
    /// stored compressed data and decoded file bytes must fit the fixed cap.
    /// Return bytes only after the original copy path verifies CRC, length,
    /// decompressor termination, and held/named source freshness.
    pub fn verified_preview_bytes(
        &self,
        id: u64,
        max_bytes: usize,
        control: &Control,
    ) -> Result<Vec<u8>> {
        const MAX: usize = 4 * 1024 * 1024;
        control.check()?;
        if max_bytes == 0 || max_bytes > MAX {
            return Err(err("Invalid full preview byte budget"));
        }
        let e = self
            .entries()
            .get(usize::try_from(id).map_err(err)?)
            .filter(|entry| entry.id.0 == id)
            .ok_or_else(|| err("Unknown entry ID"))?;
        if kind(e) != EntryKind::File || !extraction_supported(e) {
            return Err(err("Entry cannot be previewed as a regular file"));
        }
        if e.uncompressed_size == 0
            || e.uncompressed_size > max_bytes as u64
            || e.compressed_size > max_bytes as u64
        {
            return Err(err("Image preview exceeds the complete-file byte budget"));
        }
        struct BoundedBytes {
            bytes: Vec<u8>,
            limit: usize,
        }
        impl Write for BoundedBytes {
            fn write(&mut self, input: &[u8]) -> io::Result<usize> {
                let end = self
                    .bytes
                    .len()
                    .checked_add(input.len())
                    .filter(|end| *end <= self.limit)
                    .ok_or_else(|| io::Error::other("Preview byte budget exceeded"))?;
                self.bytes
                    .try_reserve_exact(end - self.bytes.len())
                    .map_err(io::Error::other)?;
                self.bytes.extend_from_slice(input);
                Ok(input.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let size = usize::try_from(e.uncompressed_size).map_err(err)?;
        let mut buffer = BoundedBytes {
            bytes: Vec::new(),
            limit: size,
        };
        buffer.bytes.try_reserve_exact(size).map_err(err)?;
        control.note_plan(1, Some(e.uncompressed_size));
        let member = control.begin_member(&e.raw_name, Some(e.uncompressed_size));
        let mut sink = CountWriter {
            sink: &mut buffer,
            control,
            member: Some(&member),
        };
        let actual = self
            .archive
            .copy_entry(e.id, &mut sink, &|next| {
                control.ready() && next <= max_bytes as u64
            })
            .map_err(format_err)?;
        control.check()?;
        if actual != e.uncompressed_size || buffer.bytes.len() != size {
            return Err(err("Complete preview length mismatch"));
        }
        member.finish();
        Ok(buffer.bytes)
    }

    pub fn preview(&self, id: u64, max_bytes: usize, control: &Control) -> Result<Preview> {
        control.check()?;
        self.archive
            .preview_entry(EntryId(id), max_bytes.min(65_536), &|_| control.ready())
            .map_err(format_err)
    }
    pub fn verify(&self, ids: Option<&[u64]>, control: &Control) -> Result<usize> {
        self.verify_impl(ids, control, None)
    }

    /// Verify with a bounded worker count, primarily for controlled comparisons.
    /// Every entry still uses the same complete format validation routine.
    pub fn verify_with_workers(
        &self,
        ids: Option<&[u64]>,
        control: &Control,
        worker_limit: usize,
    ) -> Result<usize> {
        self.verify_impl(ids, control, Some(worker_limit))
    }

    fn verify_impl(
        &self,
        ids: Option<&[u64]>,
        control: &Control,
        worker_limit: Option<usize>,
    ) -> Result<usize> {
        let items = self.select(ids)?;
        let mut total = 0u64;
        for entry in &items {
            control.check()?;
            if entry.uncompressed_size > 64 * 1024 * 1024 * 1024 {
                return Err(err("Entry exceeds verification size budget"));
            }
            total = total
                .checked_add(entry.uncompressed_size)
                .ok_or_else(|| err("Verification size overflow"))?;
            if total > 256 * 1024 * 1024 * 1024 {
                return Err(err("Archive exceeds total verification budget"));
            }
        }
        // Complete the original aggregate preflight before any worker streams.
        // Small selections avoid the cost of starting threads.
        if control.observer.is_some() {
            control.note_plan(
                items
                    .iter()
                    .filter(|entry| kind(entry) == EntryKind::File)
                    .count(),
                Some(total),
            );
        }
        let workers = verify_worker_count(&items, total, worker_limit);
        verify_jobs(items.len(), workers, control, |index, keep_going| {
            let e = items[index];
            match kind(e) {
                EntryKind::Directory => {
                    check_supported(e)?;
                    if e.uncompressed_size != 0 {
                        return Err(err("Directory entry contains unexpected data"));
                    }
                    self.archive
                        .copy_entry(e.id, &mut io::sink(), &|_| keep_going())
                        .map_err(err)?;
                    Ok(false)
                }
                EntryKind::File => {
                    check_supported(e)?;
                    let member = control.begin_member(&e.raw_name, Some(e.uncompressed_size));
                    let mut sink = io::sink();
                    let mut out = CountWriter {
                        sink: &mut sink,
                        control,
                        member: Some(&member),
                    };
                    self.archive
                        .copy_entry(e.id, &mut out, &|_| keep_going())
                        .map_err(err)?;
                    member.finish();
                    Ok(true)
                }
                _ => Err(err("Unsupported special archive entry")),
            }
        })
    }
    /// Extract exactly one regular entry to a new file chosen by the user.
    /// The shared core preserves origin markings and never replaces a target.
    pub fn extract_file(
        &self,
        id: u64,
        destination: &Path,
        control: &Control,
    ) -> Result<quark_core::FilePublication> {
        control.check()?;
        let entry = self
            .entries()
            .get(usize::try_from(id).map_err(err)?)
            .filter(|e| e.id.0 == id)
            .ok_or_else(|| err("Unknown entry ID"))?;
        if kind(entry) != EntryKind::File || !extraction_supported(entry) {
            return Err(err(format!(
                "Entry cannot be extracted as a regular file: {}",
                quark_index::display_bytes(&entry.raw_name)
            )));
        }
        let input = InputEntry {
            id,
            raw_name: entry.raw_name.clone(),
            size: entry.uncompressed_size,
            kind: EntryKind::File,
        };
        self.archive.ensure_source_unchanged().map_err(err)?;
        control.note_plan(1, Some(entry.uncompressed_size));
        quark_core::extract_new_file(
            &input,
            &std::path::absolute(destination).map_err(err)?,
            control.cancellation(),
            Some((self.source(), self.archive.source_file())),
            || {
                self.archive
                    .ensure_source_unchanged()
                    .map_err(|e| e.to_string())
            },
            |entry_id, out, gate| {
                let member = control.begin_member(&entry.raw_name, Some(entry.uncompressed_size));
                let mut counted = CountWriter {
                    sink: out,
                    control,
                    member: Some(&member),
                };
                let actual = self
                    .archive
                    .copy_entry(EntryId(entry_id), &mut counted, &|next| {
                        control.provider_ready(|| gate(next))
                    })
                    .map_err(|e| e.to_string())?;
                member.finish();
                Ok(actual)
            },
        )
        .map_err(err)
    }
    fn extraction_plan(
        &self,
        ids: Option<&[u64]>,
        control: &Control,
    ) -> Result<quark_core::ExtractionPlan> {
        control.check()?;
        let entries = self.select(ids)?;
        let mut blocked_count = 0usize;
        let mut examples = Vec::new();
        for entry in &entries {
            control.check()?;
            if !extraction_supported(entry) {
                blocked_count += 1;
                if examples.len() < 5 {
                    examples.push(format!(
                        "{} ({})",
                        quark_index::display_bytes(&entry.raw_name),
                        unsupported_reason(entry)
                    ));
                }
            }
        }
        if blocked_count != 0 {
            return Err(err(format!("{blocked_count} selected archive entries cannot be extracted: {}. Select supported entries instead.",examples.join("; "))));
        }
        let mut input = Vec::with_capacity(entries.len());
        for e in entries {
            control.check()?;
            check_supported(e)?;
            if matches!(kind(e), EntryKind::Directory) {
                if e.uncompressed_size != 0 {
                    return Err(err("Directory entry contains unexpected data"));
                }
                self.archive
                    .copy_entry(e.id, &mut io::sink(), &|_| control.ready())
                    .map_err(err)?;
            }
            input.push(InputEntry {
                id: e.id.0,
                raw_name: e.raw_name.clone(),
                size: e.uncompressed_size,
                kind: kind(e),
            });
        }
        quark_core::plan(&input, Limits::default()).map_err(err)
    }
    pub fn extract(
        &self,
        ids: Option<&[u64]>,
        destination: &Path,
        control: &Control,
    ) -> Result<quark_core::ExtractionResult> {
        self.extract_with_durability(ids, destination, control, ExtractionDurability::OsBuffered)
    }

    pub fn extract_with_durability(
        &self,
        ids: Option<&[u64]>,
        destination: &Path,
        control: &Control,
        durability: ExtractionDurability,
    ) -> Result<quark_core::ExtractionResult> {
        let plan = self.extraction_plan(ids, control)?;
        self.execute_plan(&plan, destination, control, durability)
    }
    /// Choose a fresh directory and avoid a redundant wrapper when a complete
    /// archive has one common root directory. Validate the original plan before
    /// stripping it, and validate the derived plan again.
    pub fn extract_to_parent(
        &self,
        ids: Option<&[u64]>,
        parent: &Path,
        control: &Control,
    ) -> Result<quark_core::ExtractionResult> {
        self.extract_to_parent_with_durability(
            ids,
            parent,
            control,
            ExtractionDurability::OsBuffered,
        )
    }

    pub fn extract_to_parent_with_durability(
        &self,
        ids: Option<&[u64]>,
        parent: &Path,
        control: &Control,
        durability: ExtractionDurability,
    ) -> Result<quark_core::ExtractionResult> {
        let plan = self.extraction_plan(ids, control)?;
        if ids.is_none() {
            if let Some(first) = plan.entries().first().and_then(|e| e.components.first()) {
                let root = first.clone();
                let common_directory = plan.entries().iter().all(|e| {
                    e.components.first() == Some(&root)
                        && (e.components.len() > 1 || e.kind == EntryKind::Directory)
                });
                if common_directory {
                    let inner = plan
                        .entries()
                        .iter()
                        .filter(|e| e.components.len() > 1)
                        .map(|e| InputEntry {
                            id: e.id,
                            raw_name: e.components[1..].join("/").into_bytes(),
                            size: e.size,
                            kind: e.kind,
                        })
                        .collect::<Vec<_>>();
                    let inner_plan = quark_core::plan(&inner, Limits::default()).map_err(err)?;
                    let destination = unique_directory(parent, std::ffi::OsStr::new(&root))?;
                    return self.execute_plan(&inner_plan, &destination, control, durability);
                }
            }
        }
        let base = self
            .source()
            .file_stem()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| err("Archive needs a valid name"))?;
        let destination = unique_directory(parent, base)?;
        self.execute_plan(&plan, &destination, control, durability)
    }
    fn execute_plan(
        &self,
        plan: &quark_core::ExtractionPlan,
        destination: &Path,
        control: &Control,
        durability: ExtractionDurability,
    ) -> Result<quark_core::ExtractionResult> {
        self.archive.ensure_source_unchanged().map_err(err)?;
        control.note_extraction_plan(plan);
        quark_core::execute_with_origin_guard_mode(
            plan,
            &std::path::absolute(destination).map_err(err)?,
            control.cancellation(),
            Some((self.source(), self.archive.source_file())),
            durability,
            || {
                self.archive
                    .ensure_source_unchanged()
                    .map_err(|e| e.to_string())
            },
            |id, out, gate| {
                let member = control.begin_planned_member(plan, id);
                let mut counted = CountWriter {
                    sink: out,
                    control,
                    member: Some(&member),
                };
                let actual = self
                    .archive
                    .copy_entry(EntryId(id), &mut counted, &|next| {
                        control.provider_ready(|| gate(next))
                    })
                    .map_err(|e| e.to_string())?;
                member.finish();
                Ok(actual)
            },
        )
        .map_err(err)
    }
}
pub fn extraction_durability_notice(durability: ExtractionDurability) -> &'static str {
    match durability {
        ExtractionDurability::OsBuffered => "OS-buffered extraction: power loss may lose data; delayed writeback errors may not be reported.",
        ExtractionDurability::SyncEachFile => "Each file synchronized with the OS; this is not a complete crash-recovery guarantee.",
    }
}

fn unique_directory(parent: &Path, base: &std::ffi::OsStr) -> Result<PathBuf> {
    let parent = std::path::absolute(parent).map_err(err)?;
    if !parent.is_dir() {
        return Err(err("Select an existing destination folder"));
    }
    for number in 1..=1000 {
        let mut name = base.to_os_string();
        if number > 1 {
            name.push(format!(" ({number})"));
        }
        let path = parent.join(name);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(path),
            Ok(_) => {}
            Err(e) => return Err(err(e)),
        }
    }
    Err(err("No unique destination directory name available"))
}
fn kind(e: &Entry) -> EntryKind {
    match e.unix_mode.unwrap_or(0) & 0o170000 {
        0 => {
            if e.is_dir {
                EntryKind::Directory
            } else {
                EntryKind::File
            }
        }
        0o040000 if e.is_dir => EntryKind::Directory,
        0o100000 if !e.is_dir => EntryKind::File,
        0o120000 => EntryKind::Symlink,
        _ => EntryKind::Special,
    }
}
/// Basic capability check for the archive list. Full path/collision validation
/// remains the core planner's responsibility.
pub fn extraction_supported(e: &Entry) -> bool {
    !e.encrypted
        && (e.method == 0 || e.method == 8)
        && std::str::from_utf8(&e.raw_name).is_ok()
        && matches!(kind(e), EntryKind::File | EntryKind::Directory)
        && (!e.is_dir || e.uncompressed_size == 0)
}
fn unsupported_reason(e: &Entry) -> String {
    if e.encrypted {
        return "encrypted".into();
    }
    if e.method != 0 && e.method != 8 {
        return format!("compression method {}", e.method);
    }
    if std::str::from_utf8(&e.raw_name).is_err() {
        return "unsupported name encoding".into();
    }
    if !matches!(kind(e), EntryKind::File | EntryKind::Directory) {
        return "unsupported file type".into();
    }
    "unexpected directory data".into()
}
fn check_supported(e: &Entry) -> Result<()> {
    if e.encrypted {
        return Err(err("Encrypted entries are not supported in this version"));
    }
    if e.method != 0 && e.method != 8 {
        return Err(err(format!(
            "Unsupported ZIP compression method {}",
            e.method
        )));
    }
    Ok(())
}

/// Explicit compression policy for one input path. A directory selection
/// uses the same policy for all of its descendant files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MixedInputCompression {
    Balanced,
    StoreAlreadyCompressed,
}

#[derive(Debug)]
pub struct CreateResult {
    pub destination: PathBuf,
    pub entries: usize,
    pub source_bytes: u64,
    pub cleanup_warning: Option<String>,
}
struct Source {
    path: PathBuf,
    name: String,
    meta: Metadata,
    #[cfg(windows)]
    identity: Option<(u32, u64)>,
}
fn reject_link(m: &Metadata) -> Result<()> {
    if m.file_type().is_symlink() {
        return Err(err("Symbolic links are not supported as ZIP inputs"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(err("Reparse points are not supported as ZIP inputs"));
        }
    }
    if !m.is_file() && !m.is_dir() {
        return Err(err("Special files are not supported as ZIP inputs"));
    }
    Ok(())
}
fn same_file(a: &Metadata, b: &Metadata) -> bool {
    let metadata_matches =
        a.is_file() == b.is_file() && a.len() == b.len() && a.modified().ok() == b.modified().ok();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata_matches
            && a.dev() == b.dev()
            && a.ino() == b.ino()
            && a.ctime() == b.ctime()
            && a.ctime_nsec() == b.ctime_nsec()
    }
    #[cfg(not(unix))]
    {
        metadata_matches
    }
}
#[cfg(windows)]
fn file_identity(file: &File) -> Result<(u32, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: file holds a live OS handle for this call, and the API initializes
    // a correctly sized output structure on success.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, info.as_mut_ptr()) };
    if ok == 0 {
        return Err(err(io::Error::last_os_error()));
    }
    // SAFETY: a nonzero return value guarantees the output was initialized.
    let info = unsafe { info.assume_init() };
    Ok((
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}
fn open_input_handle(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Deny concurrent writes and rename/delete while reading.
        options.custom_flags(0x0020_0000).share_mode(1);
    }
    let file = options.open(path).map_err(err)?;
    let actual = file.metadata().map_err(err)?;
    reject_link(&actual)?;
    if !actual.is_file() {
        return Err(err("Input is not a regular file"));
    }
    Ok(file)
}
fn open_regular(s: &Source) -> Result<File> {
    let fresh = fs::symlink_metadata(&s.path).map_err(err)?;
    reject_link(&fresh)?;
    if !same_file(&s.meta, &fresh) {
        return Err(err("Input changed after planning"));
    }
    let file = open_input_handle(&s.path)?;
    let actual = file.metadata().map_err(err)?;
    if !same_file(&s.meta, &actual) {
        return Err(err("Input changed while opening"));
    }
    #[cfg(windows)]
    if s.identity != Some(file_identity(&file)?) {
        return Err(err("Input identity changed after planning"));
    }
    Ok(file)
}
/// Observe the current size of one directly selected regular file only.
/// This never plans a directory, reads file data, or grants creation authority.
/// An inaccessible, special, symlink/reparse, or changed file is unknown; cancellation
/// remains an error. The actual create operation performs its own full checks.
pub fn selected_regular_file_size(path: &Path, control: &Control) -> Result<Option<u64>> {
    control.check()?;
    let observation = (|| -> Result<u64> {
        if !path.is_absolute() {
            return Err(err("Input path is not absolute"));
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| err("Input needs a UTF-8 file name"))?
            .to_owned();
        let named = fs::symlink_metadata(path).map_err(err)?;
        reject_link(&named)?;
        if !named.is_file() {
            return Err(err("Input is not a regular file"));
        }
        control.check()?;
        let held = open_input_handle(path)?;
        let original = held.metadata().map_err(err)?;
        if !same_file(&named, &original) {
            return Err(err("Input changed while opening"));
        }
        let source = Source {
            path: path.to_owned(),
            name,
            meta: original,
            #[cfg(windows)]
            identity: Some(file_identity(&held)?),
        };
        control.check()?;
        // Fresh name/held metadata and matching observed identity at the end.
        let fresh = open_regular(&source)?;
        if !same_file(&source.meta, &fresh.metadata().map_err(err)?)
            || !same_file(&source.meta, &held.metadata().map_err(err)?)
        {
            return Err(err("Input changed while observing size"));
        }
        #[cfg(windows)]
        if source.identity != Some(file_identity(&held)?) {
            return Err(err("Input identity changed while observing size"));
        }
        Ok(source.meta.len())
    })();
    control.check()?;
    Ok(observation.ok())
}

fn collect_sources(inputs: &[PathBuf], control: &Control) -> Result<Vec<Source>> {
    if inputs.is_empty() {
        return Err(err("Select at least one input file or directory"));
    }
    let mut pending = Vec::new();
    for p in inputs.iter().rev() {
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| err("Input needs a UTF-8 file name"))?
            .to_owned();
        pending.push((p.clone(), name, 1usize));
    }
    let mut name_bytes = pending.iter().map(|(_, name, _)| name.len()).sum::<usize>();
    if name_bytes > 128 * 1024 * 1024 {
        return Err(err("Input name metadata budget exceeded"));
    }
    let mut sources = Vec::new();
    let mut total = 0u64;
    while let Some((path, mut name, depth)) = pending.pop() {
        control.check()?;
        if sources.len() + pending.len() >= 1_000_000 || depth > 128 || name.len() > 4096 {
            return Err(err("ZIP input exceeds entry count, depth or path budget"));
        }
        let meta = fs::symlink_metadata(&path).map_err(err)?;
        reject_link(&meta)?;
        if meta.is_dir() {
            if !name.ends_with('/') {
                name.push('/');
            }
            let mut children = Vec::new();
            for child in fs::read_dir(&path).map_err(err)? {
                control.check()?;
                if sources.len() + pending.len() + children.len() >= 1_000_000 {
                    return Err(err("Too many input paths"));
                }
                let child = child.map_err(err)?;
                let leaf = child
                    .file_name()
                    .into_string()
                    .map_err(|_| err("Input needs a UTF-8 file name"))?;
                let new_name = format!("{name}{leaf}");
                name_bytes = name_bytes
                    .checked_add(new_name.len())
                    .ok_or_else(|| err("Name metadata size overflow"))?;
                if name_bytes > 128 * 1024 * 1024 || new_name.len() > 4096 {
                    return Err(err("Input name metadata budget exceeded"));
                }
                children.push((child.path(), new_name, depth + 1));
            }
            children.sort_by(|a, b| a.1.cmp(&b.1));
            pending.extend(children.into_iter().rev());
        } else {
            if meta.len() > 64 * 1024 * 1024 * 1024 {
                return Err(err("Input exceeds per-file size budget"));
            }
            total = total
                .checked_add(meta.len())
                .ok_or_else(|| err("Input size overflow"))?;
            if total > 256 * 1024 * 1024 * 1024 {
                return Err(err("Input exceeds total size budget"));
            }
        }
        #[cfg(windows)]
        let identity = if meta.is_file() {
            let file = open_input_handle(&path)?;
            if !same_file(&meta, &file.metadata().map_err(err)?) {
                return Err(err("Input changed during planning"));
            }
            Some(file_identity(&file)?)
        } else {
            None
        };
        sources.push(Source {
            path,
            name,
            meta,
            #[cfg(windows)]
            identity,
        });
    }
    // Use the same archive-path policy as extraction before reading or writing data.
    let validated: Vec<_> = sources
        .iter()
        .enumerate()
        .map(|(i, s)| InputEntry {
            id: i as u64,
            raw_name: s.name.as_bytes().to_vec(),
            size: if s.meta.is_dir() { 0 } else { s.meta.len() },
            kind: if s.meta.is_dir() {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
        })
        .collect();
    quark_core::plan(&validated, Limits::default()).map_err(err)?;
    Ok(sources)
}

struct BoundedReader<'a> {
    source: &'a mut File,
    control: &'a Control,
    remaining: u64,
    member: Option<&'a MemberTicket<'a>>,
}
impl Read for BoundedReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.control.ready() {
            return Err(io::Error::other("operation cancelled"));
        }
        // When we reach the recorded length, probe a byte to detect a growing file.
        if buf.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            let mut extra = [0u8; 1];
            if self.source.read(&mut extra)? != 0 {
                return Err(io::Error::other("input grew while archiving"));
            }
            return Ok(0);
        }
        let cap = self.remaining.min(buf.len() as u64) as usize;
        let n = self.source.read(&mut buf[..cap])?;
        if n == 0 {
            return Err(io::Error::other("input shrank while archiving"));
        }
        self.remaining -= n as u64;
        self.control.advance(n);
        if let Some(member) = self.member {
            member.advance(n);
        }
        Ok(n)
    }
}

/// Stage and publish with the same verified OS-specific transaction as extraction.
/// The trusted writer gets only an exclusive file handle, not a mutable path.
pub fn create_zip(
    inputs: &[PathBuf],
    destination: &Path,
    method: WriteMethod,
    control: &Control,
) -> Result<CreateResult> {
    create_zip_with_policy(inputs, destination, control, || {
        Ok(move |source: &Source| Ok(method.for_source_size(source.meta.len())))
    })
}

/// Create a ZIP with explicit per-input compression choices. Store is intended
/// for inputs known to be already compressed and may produce much larger ZIPs.
/// The choices must correspond one-to-one with the input paths, and both
/// policies must be present. For homogeneous ZIPs use create_zip.
pub fn create_zip_mixed(
    inputs: &[PathBuf],
    methods: &[MixedInputCompression],
    destination: &Path,
    control: &Control,
) -> Result<CreateResult> {
    control.check()?;
    if inputs.len() != methods.len()
        || !methods.contains(&MixedInputCompression::Balanced)
        || !methods.contains(&MixedInputCompression::StoreAlreadyCompressed)
    {
        return Err(err(
            "Mixed ZIP creation requires explicit balanced and store inputs",
        ));
    }
    create_zip_with_policy(inputs, destination, control, || {
        // Preparing the policy follows the unchanged full archive path plan.
        // Every source's root spelling came from one input's exact UTF-8
        // leaf; conflicting roots have already been rejected. This table
        // involves no filesystem lookups and never silently selects a mode
        // for an unexpected root. The full plan bounds the number of roots
        // before the temporary policy table is allocated.
        let mut by_root: HashMap<&str, WriteMethod> = HashMap::new();
        by_root
            .try_reserve(inputs.len())
            .map_err(|_| err("Mixed ZIP policy exceeds allocation budget"))?;
        for (input, method) in inputs.iter().zip(methods) {
            control.check()?;
            let root = input
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| err("Input needs a UTF-8 file name"))?;
            let method = match method {
                MixedInputCompression::Balanced => WriteMethod::Deflate,
                MixedInputCompression::StoreAlreadyCompressed => WriteMethod::Store,
            };
            if by_root.insert(root, method).is_some() {
                return Err(err("Conflicting mixed ZIP input roots"));
            }
        }
        Ok(move |source: &Source| {
            let root = source.name.split('/').next().unwrap_or_default();
            by_root
                .get(root)
                .copied()
                .map(|method| method.for_source_size(source.meta.len()))
                .ok_or_else(|| err("Missing mixed ZIP input policy"))
        })
    })
}

// A constant method resolver specializes the ordinary creation path, while
// mixed creation resolves each validated source's explicit group policy.
// Both paths execute the exact same source checks, byte transfer and commit.
fn create_zip_with_policy<F>(
    inputs: &[PathBuf],
    destination: &Path,
    control: &Control,
    prepare_policy: impl FnOnce() -> Result<F>,
) -> Result<CreateResult>
where
    F: Fn(&Source) -> Result<WriteMethod>,
{
    control.check()?;
    let output = std::path::absolute(destination).map_err(err)?;
    match fs::symlink_metadata(&output) {
        Ok(_) => return Err(err("Output already exists; choose a new file name")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(err(e)),
    }
    let sources = collect_sources(inputs, control)?;
    let method_for = prepare_policy()?;
    let source_bytes = sources
        .iter()
        .filter(|s| s.meta.is_file())
        .map(|s| s.meta.len())
        .sum();
    if control.observer.is_some() {
        control.note_plan(
            sources.iter().filter(|s| s.meta.is_file()).count(),
            Some(source_bytes),
        );
    }
    let publication = quark_core::publish_new_file(&output, control.cancellation(), |file| {
        let write = || -> Result<()> {
            // Coalesce the many small ZIP header and payload writes. The
            // archive finish flushes this buffer and propagates any error;
            // the core still synchronizes the staged file before publishing.
            let mut writer = ArchiveWriter::new(BufWriter::with_capacity(128 * 1024, file));
            for s in &sources {
                control.check()?;
                if s.meta.is_dir() {
                    let fresh = fs::symlink_metadata(&s.path).map_err(err)?;
                    reject_link(&fresh)?;
                    if !fresh.is_dir() {
                        return Err(err("Input directory changed"));
                    }
                    writer.add_directory(&s.name).map_err(err)?;
                } else {
                    let member = control.begin_member(s.name.as_bytes(), Some(s.meta.len()));
                    let mut file = open_regular(s)?;
                    let mut bounded = BoundedReader {
                        source: &mut file,
                        control,
                        remaining: s.meta.len(),
                        member: Some(&member),
                    };
                    let n = writer
                        .add_entry(&s.name, method_for(s)?, &mut bounded, &|_| control.ready())
                        .map_err(err)?;
                    if bounded.remaining != 0 || n != s.meta.len() {
                        return Err(err("Input size changed"));
                    }
                    if !same_file(&s.meta, &file.metadata().map_err(err)?) {
                        return Err(err("Input changed during compression"));
                    }
                    member.finish();
                }
            }
            writer.finish().map_err(err)?;
            control.check()?;
            Ok(())
        };
        write().map_err(|e| e.to_string())
    })
    .map_err(err)?;
    Ok(CreateResult {
        destination: publication.destination,
        entries: sources.len(),
        source_bytes,
        cleanup_warning: publication.cleanup_warning,
    })
}

#[cfg(test)]
mod verification_tests {
    use super::*;
    #[test]
    fn bounded_input_reader_pauses_between_real_chunks_and_cancel_wakes() {
        use std::{sync::mpsc, time::Duration};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.bin");
        fs::write(&path, b"abcdefgh").unwrap();
        for cancel in [false, true] {
            let signal: PauseSignal = Arc::default();
            let flag = Arc::new(AtomicBool::new(false));
            let control = Arc::new(Control::from_pause_flags(flag.clone(), signal.clone()));
            let worker = control.clone();
            let source = path.clone();
            let (first_tx, first_rx) = mpsc::channel();
            let (go_tx, go_rx) = mpsc::channel();
            let (done_tx, done_rx) = mpsc::channel();
            let handle = std::thread::spawn(move || {
                let mut file = File::open(source).unwrap();
                let member = worker.begin_member(b"input.bin", Some(8));
                let mut reader = BoundedReader {
                    source: &mut file,
                    control: &worker,
                    remaining: 8,
                    member: Some(&member),
                };
                let mut first = [0; 4];
                reader.read_exact(&mut first).unwrap();
                first_tx.send(first).unwrap();
                go_rx.recv().unwrap();
                let mut second = [0; 4];
                let result = reader.read_exact(&mut second);
                if result.is_ok() {
                    member.finish();
                }
                done_tx.send(result.map(|_| second)).unwrap();
            });
            assert_eq!(
                first_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                *b"abcd"
            );
            {
                let _guard = signal.1.lock().unwrap();
                signal.0.store(true, Ordering::Release);
            }
            go_tx.send(()).unwrap();
            assert!(done_rx.recv_timeout(Duration::from_millis(50)).is_err());
            assert_eq!(control.bytes(), 4);
            assert_eq!(
                control.progress_detail().unwrap().active[0].completed_bytes,
                4
            );
            if cancel {
                control.cancel();
            } else {
                let _guard = signal.1.lock().unwrap();
                signal.0.store(false, Ordering::Release);
                signal.2.notify_all();
            }
            let result = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            if cancel {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap(), *b"efgh");
            }
            handle.join().unwrap();
            let detail = control.progress_detail().unwrap();
            assert!(detail.active.is_empty());
            assert_eq!(detail.files_processed, if cancel { 0 } else { 1 });
        }
    }

    const MIB: u64 = 1024 * 1024;

    fn file_entries(sizes: &[u64]) -> Vec<Entry> {
        sizes
            .iter()
            .enumerate()
            .map(|(index, &size)| Entry {
                id: EntryId(index as u64),
                raw_name: format!("file_{index}.bin").into_bytes(),
                compressed_size: size / 2,
                uncompressed_size: size,
                crc32: 0,
                method: 8,
                is_dir: false,
                encrypted: false,
                unix_mode: Some(0o100644),
            })
            .collect()
    }

    // Original scan retained as a test oracle, including exact error strings.
    fn scan_selection<'a>(entries: &'a [Entry], ids: Option<&[u64]>) -> Result<Vec<&'a Entry>> {
        match ids {
            None => Ok(entries.iter().collect()),
            Some(ids) => {
                if ids.is_empty() {
                    return Err(err("Select at least one entry"));
                }
                let wanted: HashSet<_> = ids.iter().copied().collect();
                let selected: Vec<_> = entries
                    .iter()
                    .filter(|e| wanted.contains(&e.id.0))
                    .collect();
                if selected.len() != wanted.len() {
                    return Err(err("Selection includes an unknown entry ID"));
                }
                Ok(selected)
            }
        }
    }

    fn selection_ids(result: Result<Vec<&Entry>>) -> std::result::Result<Vec<u64>, String> {
        result
            .map(|entries| entries.iter().map(|e| e.id.0).collect())
            .map_err(|error| error.to_string())
    }

    fn assert_selection_equivalent(entries: &[Entry], ids: Option<&[u64]>) {
        assert_eq!(
            selection_ids(select_entries(entries, ids)),
            selection_ids(scan_selection(entries, ids))
        );
    }

    #[test]
    fn sparse_selection_matches_original_scan() {
        let entries = file_entries(&[1; 2048]);
        for ids in [
            vec![],
            vec![2047, 0, 7, 7, 2047],
            vec![7, 0, 127, 17, 63, 7],
            vec![2048],
            vec![7, 2048, 0],
            vec![7, u64::MAX],
            (0..64).rev().collect(),
            (0..65).rev().collect(),
            (0..2048).rev().collect(),
            vec![7; 64],
            vec![7; 65],
        ] {
            assert_selection_equivalent(&entries, Some(&ids));
        }
        assert_selection_equivalent(&entries, None);
        assert_selection_equivalent(&[], Some(&[0]));
        assert_selection_equivalent(&[], None);
    }

    #[test]
    fn sparse_selection_ratio_boundary_and_duplicate_order() {
        let request = [20, 0, 20, 1];
        for count in [63, 64, 65] {
            let entries = file_entries(&vec![1; count]);
            assert_selection_equivalent(&entries, Some(&request));
            assert_eq!(
                selection_ids(select_entries(&entries, Some(&request))).unwrap(),
                vec![0, 1, 20]
            );
        }
    }

    fn choose(entries: &[Entry], limit: Option<usize>) -> usize {
        let items: Vec<_> = entries.iter().collect();
        let total = entries.iter().map(|entry| entry.uncompressed_size).sum();
        verify_worker_count(&items, total, limit)
    }

    #[test]
    fn small_deflate_selection_requires_count_and_size_thresholds() {
        let normal_workers = std::thread::available_parallelism().map_or(1, usize::from);
        for sizes in [
            vec![32 * MIB; 2],
            vec![16 * MIB; 7],
            vec![48 * MIB, 16 * MIB],
        ] {
            assert_eq!(choose(&file_entries(&sizes), None), normal_workers);
        }
        for sizes in [
            vec![64 * MIB],
            vec![32 * MIB, 32 * MIB - 1],
            vec![64 * MIB, 16 * MIB - 1],
            vec![64 * MIB, 4096, 4096],
            vec![16 * MIB; 3],
        ] {
            assert_eq!(choose(&file_entries(&sizes), None), 1);
        }
    }

    #[test]
    fn small_deflate_selection_excludes_other_entry_types_and_methods() {
        let mut entries = file_entries(&[32 * MIB; 2]);
        entries[0].method = 0;
        assert_eq!(choose(&entries, None), 1);
        entries[1].method = 0;
        assert_eq!(choose(&entries, None), 1);
        entries[0].method = 8;
        entries[1].method = 8;
        entries[0].encrypted = true;
        assert_eq!(choose(&entries, None), 1);
        entries[0].encrypted = false;
        entries[0].is_dir = true;
        entries[0].unix_mode = Some(0o040755);
        assert_eq!(choose(&entries, None), 1);
        entries[0].is_dir = false;
        entries[0].unix_mode = Some(0o120777);
        assert_eq!(choose(&entries, None), 1);
    }

    #[test]
    fn verification_workers_preserve_existing_large_selections_and_overrides() {
        let normal_workers = std::thread::available_parallelism().map_or(1, usize::from);
        assert_eq!(choose(&file_entries(&[4096; 8]), None), 1);
        assert_eq!(choose(&file_entries(&[MIB; 8]), None), normal_workers);
        assert_eq!(choose(&file_entries(&[4096; 64]), None), normal_workers);
        let mut stored = file_entries(&[MIB; 8]);
        for entry in &mut stored {
            entry.method = 0;
        }
        assert_eq!(choose(&stored, None), normal_workers);
        for limit in [1, 2, 4] {
            assert_eq!(choose(&file_entries(&[4096; 2]), Some(limit)), limit);
            assert_eq!(choose(&file_entries(&[32 * MIB; 2]), Some(limit)), limit);
        }
    }

    #[test]
    fn parallel_jobs_return_first_failure_in_archive_order() {
        let control = Control::default();
        let rendezvous = std::sync::Barrier::new(2);
        let error = verify_jobs(2, 2, &control, |index, _| {
            rendezvous.wait();
            if index == 0 {
                std::thread::sleep(std::time::Duration::from_millis(5));
                Err(err("first entry"))
            } else {
                Err(err("second entry"))
            }
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "first entry");
    }

    #[test]
    fn parallel_jobs_never_report_success_after_cancellation() {
        let control = Control::default();
        let result = verify_jobs(32, 4, &control, |_, keep_going| {
            control.cancel();
            assert!(!keep_going());
            Ok(true)
        });
        assert_eq!(result.unwrap_err().to_string(), "Operation cancelled");
    }
}

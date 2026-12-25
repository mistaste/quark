//! A bounded local metadata snapshot. This module never opens an archive or
//! accesses the filesystem. Native private storage and UI lifecycle are separate.
use super::{
    Completed, ErrorKind, ExtractionPreset, OperationKind, OperationOutcome, OperationRecord,
    RecentArchive, UiError, UiModel, Verification, HISTORY_LIMIT, RECENT_ARCHIVE_LIMIT,
};
use crate::format_contract::{
    creation_archive_kind, integrity_matches, ArchiveKind, CreateKind, FormatExtracted,
    FormatVerified, OuterIntegrity, OutputMode, VerifiedIntegrity,
};
use std::{
    collections::{BTreeSet, VecDeque},
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const WORKSPACE_STATE_MAX_BYTES: usize = 1024 * 1024;
const MAGIC: &[u8; 8] = b"QKSTATE\0";
const LEGACY_VERSION: u16 = 1;
const ADDITIONAL_VERSION: u16 = 2;
const RAR_STORE_VERSION: u16 = 3;
// Version 4 is reserved for the independently frozen 7z history schema.
// This RAR-only candidate cannot decode it and fails closed until composition.
const VERSION: u16 = 5;
const MAX_FORMAT_ENTRIES: usize = 1_000_000;
// Actual extraction publication counts files plus explicit and implicit dirs,
// bounded by core Limits.max_nodes rather than the archive entry count.
const MAX_EXTRACTED_NODES: usize = 2_000_000;
const HEADER: usize = 8 + 2 + 1 + 4 + 4;
const RECENT_BUDGET: usize = 256 * 1024;
const HISTORY_BUDGET: usize = WORKSPACE_STATE_MAX_BYTES - HEADER - RECENT_BUDGET - 16;
const RECORD_MAX_BYTES: usize = 128 * 1024;
const PATH_MAX_BYTES: usize = 64 * 1024;
const STRING_MAX_BYTES: usize = 8192;
const WARNING_LIMIT: usize = 16;
const MAX_RESTORED_JOB_ID: u64 = u64::MAX / 2;
#[cfg(unix)]
const PLATFORM: u8 = 1;
#[cfg(windows)]
const PLATFORM: u8 = 2;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WorkspaceView {
    Grid,
    #[default]
    List,
    Columns,
}

/// Only actual user-selected application preferences, not system appearance,
/// system accessibility, an operation's temporary inputs, or archive settings.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WorkspacePreferences {
    pub open_after_create: bool,
    pub extraction: ExtractionPreset,
    pub view: WorkspaceView,
    pub compact: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspaceStateError(&'static str);

impl fmt::Display for WorkspaceStateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for WorkspaceStateError {}
type StateResult<T> = Result<T, WorkspaceStateError>;
const INVALID: WorkspaceStateError = WorkspaceStateError("Invalid local workspace state");
const LIMIT: WorkspaceStateError = WorkspaceStateError("Local workspace state exceeds its bounds");

/// Bytes for native storage, plus explicit counts of real records omitted
/// because their data is unrepresentable or the fixed byte budget is full.
/// In-memory records are never removed or altered by this encoding.
#[derive(Debug)]
pub struct EncodedWorkspace {
    pub bytes: Vec<u8>,
    pub omitted_recent: usize,
    pub omitted_history: usize,
}

/// Decoded private metadata, not proof that an archive or published output
/// still exists. Historical session IDs must never be used to start a job.
#[derive(Debug, Eq, PartialEq)]
pub struct PersistedWorkspace {
    preferences: WorkspacePreferences,
    recent: Vec<RecentArchive>,
    history: VecDeque<OperationRecord>,
}

struct Encoder {
    bytes: Vec<u8>,
    limit: usize,
}
impl Encoder {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }
    fn write(&mut self, value: &[u8]) -> StateResult<()> {
        let len = self.bytes.len().checked_add(value.len()).ok_or(LIMIT)?;
        if len > self.limit {
            return Err(LIMIT);
        }
        self.bytes
            .try_reserve_exact(value.len())
            .map_err(|_| LIMIT)?;
        self.bytes.extend_from_slice(value);
        Ok(())
    }
    fn u8(&mut self, value: u8) -> StateResult<()> {
        self.write(&[value])
    }
    fn u16(&mut self, value: u16) -> StateResult<()> {
        self.write(&value.to_le_bytes())
    }
    fn u32(&mut self, value: u32) -> StateResult<()> {
        self.write(&value.to_le_bytes())
    }
    fn u64(&mut self, value: u64) -> StateResult<()> {
        self.write(&value.to_le_bytes())
    }
    fn boolean(&mut self, value: bool) -> StateResult<()> {
        self.u8(u8::from(value))
    }
    fn sized(&mut self, value: &[u8], limit: usize) -> StateResult<()> {
        if value.len() > limit {
            return Err(LIMIT);
        }
        self.u32(u32::try_from(value.len()).map_err(|_| LIMIT)?)?;
        self.write(value)
    }
    fn text(&mut self, value: &str) -> StateResult<()> {
        self.sized(value.as_bytes(), STRING_MAX_BYTES)
    }
    fn duration(&mut self, value: Duration) -> StateResult<()> {
        self.u64(value.as_secs())?;
        self.u32(value.subsec_nanos())
    }
    fn time(&mut self, value: SystemTime) -> StateResult<()> {
        match value.duration_since(UNIX_EPOCH) {
            Ok(duration) => {
                self.boolean(false)?;
                self.duration(duration)
            }
            Err(error) => {
                self.boolean(true)?;
                self.duration(error.duration())
            }
        }
    }
    fn path(&mut self, path: &Path) -> StateResult<()> {
        if !path.is_absolute() {
            return Err(INVALID);
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let bytes = path.as_os_str().as_bytes();
            if bytes.contains(&0) {
                return Err(INVALID);
            }
            self.sized(bytes, PATH_MAX_BYTES)
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let units = path.as_os_str().encode_wide();
            let byte_count = units.clone().count().checked_mul(2).ok_or(LIMIT)?;
            if byte_count > PATH_MAX_BYTES {
                return Err(LIMIT);
            }
            self.u32(u32::try_from(byte_count).map_err(|_| LIMIT)?)?;
            for unit in units {
                if unit == 0 {
                    return Err(INVALID);
                }
                self.u16(unit)?;
            }
            Ok(())
        }
    }
}

struct Decoder<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Decoder<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }
    fn take(&mut self, count: usize) -> StateResult<&'a [u8]> {
        let end = self.pos.checked_add(count).ok_or(INVALID)?;
        let value = self.bytes.get(self.pos..end).ok_or(INVALID)?;
        self.pos = end;
        Ok(value)
    }
    fn u8(&mut self) -> StateResult<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> StateResult<u16> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().map_err(|_| INVALID)?,
        ))
    }
    fn u32(&mut self) -> StateResult<u32> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| INVALID)?,
        ))
    }
    fn u64(&mut self) -> StateResult<u64> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().map_err(|_| INVALID)?,
        ))
    }
    fn boolean(&mut self) -> StateResult<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(INVALID),
        }
    }
    fn sized(&mut self, limit: usize) -> StateResult<&'a [u8]> {
        let len = usize::try_from(self.u32()?).map_err(|_| LIMIT)?;
        if len > limit {
            return Err(LIMIT);
        }
        self.take(len)
    }
    fn text(&mut self) -> StateResult<String> {
        let value = self.sized(STRING_MAX_BYTES)?;
        Ok(std::str::from_utf8(value).map_err(|_| INVALID)?.to_owned())
    }
    fn duration(&mut self) -> StateResult<Duration> {
        let seconds = self.u64()?;
        let nanos = self.u32()?;
        if nanos >= 1_000_000_000 {
            return Err(INVALID);
        }
        Ok(Duration::new(seconds, nanos))
    }
    fn time(&mut self) -> StateResult<SystemTime> {
        let before = self.boolean()?;
        let duration = self.duration()?;
        (if before {
            UNIX_EPOCH.checked_sub(duration)
        } else {
            UNIX_EPOCH.checked_add(duration)
        })
        .ok_or(INVALID)
    }
    fn path(&mut self) -> StateResult<PathBuf> {
        let bytes = self.sized(PATH_MAX_BYTES)?;
        #[cfg(unix)]
        let value = {
            use std::os::unix::ffi::OsStringExt;
            if bytes.contains(&0) {
                return Err(INVALID);
            }
            OsString::from_vec(bytes.to_vec())
        };
        #[cfg(windows)]
        let value = {
            use std::os::windows::ffi::OsStringExt;
            if bytes.len() % 2 != 0 {
                return Err(INVALID);
            }
            let units: Vec<_> = bytes
                .chunks_exact(2)
                .map(|w| u16::from_le_bytes([w[0], w[1]]))
                .collect();
            if units.contains(&0) {
                return Err(INVALID);
            }
            OsString::from_wide(&units)
        };
        let path = PathBuf::from(value);
        if !path.is_absolute() {
            return Err(INVALID);
        }
        Ok(path)
    }
    fn done(&self) -> StateResult<()> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(INVALID)
        }
    }
}

fn encode_preferences(out: &mut Encoder, pref: WorkspacePreferences) -> StateResult<()> {
    out.boolean(pref.open_after_create)?;
    out.u8(match pref.extraction {
        ExtractionPreset::OsBuffered => 0,
        ExtractionPreset::SyncEachFile => 1,
    })?;
    out.u8(match pref.view {
        WorkspaceView::Grid => 0,
        WorkspaceView::List => 1,
        WorkspaceView::Columns => 2,
    })?;
    out.boolean(pref.compact)
}
fn decode_preferences(input: &mut Decoder<'_>) -> StateResult<WorkspacePreferences> {
    Ok(WorkspacePreferences {
        open_after_create: input.boolean()?,
        extraction: match input.u8()? {
            0 => ExtractionPreset::OsBuffered,
            1 => ExtractionPreset::SyncEachFile,
            _ => return Err(INVALID),
        },
        view: match input.u8()? {
            0 => WorkspaceView::Grid,
            1 => WorkspaceView::List,
            2 => WorkspaceView::Columns,
            _ => return Err(INVALID),
        },
        compact: input.boolean()?,
    })
}
fn encode_recent(out: &mut Encoder, record: &RecentArchive) -> StateResult<()> {
    out.path(&record.path)?;
    out.text(&record.name)?;
    out.boolean(record.size.is_some())?;
    if let Some(size) = record.size {
        out.u64(size)?;
    }
    out.time(record.last_opened)
}
fn decode_recent(input: &mut Decoder<'_>) -> StateResult<RecentArchive> {
    Ok(RecentArchive {
        path: input.path()?,
        name: input.text()?,
        size: if input.boolean()? {
            Some(input.u64()?)
        } else {
            None
        },
        last_opened: input.time()?,
    })
}

fn kind_byte(kind: OperationKind) -> u8 {
    match kind {
        OperationKind::Extract => 0,
        OperationKind::ExtractFile => 1,
        OperationKind::Create => 2,
        OperationKind::CreateParallel => 3,
        OperationKind::CreateMixed => 4,
        OperationKind::Verify => 5,
    }
}
fn decode_kind(value: u8) -> StateResult<OperationKind> {
    match value {
        0 => Ok(OperationKind::Extract),
        1 => Ok(OperationKind::ExtractFile),
        2 => Ok(OperationKind::Create),
        3 => Ok(OperationKind::CreateParallel),
        4 => Ok(OperationKind::CreateMixed),
        5 => Ok(OperationKind::Verify),
        _ => Err(INVALID),
    }
}
fn error_byte(kind: &ErrorKind) -> u8 {
    match kind {
        ErrorKind::Cancelled => 0,
        ErrorKind::Unsupported => 1,
        ErrorKind::Invalid => 2,
        ErrorKind::Io => 3,
        ErrorKind::Security => 4,
        ErrorKind::Internal => 5,
    }
}
fn decode_error(value: u8) -> StateResult<ErrorKind> {
    match value {
        0 => Ok(ErrorKind::Cancelled),
        1 => Ok(ErrorKind::Unsupported),
        2 => Ok(ErrorKind::Invalid),
        3 => Ok(ErrorKind::Io),
        4 => Ok(ErrorKind::Security),
        5 => Ok(ErrorKind::Internal),
        _ => Err(INVALID),
    }
}

fn archive_kind_byte(kind: ArchiveKind) -> u8 {
    match kind {
        ArchiveKind::Zip => 0,
        ArchiveKind::Tar => 1,
        ArchiveKind::Gzip => 2,
        ArchiveKind::Zstd => 3,
        ArchiveKind::TarGzip => 4,
        ArchiveKind::TarZstd => 5,
        ArchiveKind::Rar5 => 6,
    }
}
fn decode_archive_kind(value: u8, version: u16) -> StateResult<ArchiveKind> {
    match value {
        0 => Ok(ArchiveKind::Zip),
        1 => Ok(ArchiveKind::Tar),
        2 => Ok(ArchiveKind::Gzip),
        3 => Ok(ArchiveKind::Zstd),
        4 => Ok(ArchiveKind::TarGzip),
        5 => Ok(ArchiveKind::TarZstd),
        6 if matches!(version, RAR_STORE_VERSION | VERSION) => Ok(ArchiveKind::Rar5),
        _ => Err(INVALID),
    }
}
fn create_kind_byte(kind: CreateKind) -> u8 {
    match kind {
        CreateKind::Zip => 0,
        CreateKind::TarUstar => 1,
        CreateKind::TarPax => 2,
        CreateKind::Gzip => 3,
        CreateKind::Zstd => 4,
        CreateKind::TarGzipUstar => 5,
        CreateKind::TarGzipPax => 6,
        CreateKind::TarZstdUstar => 7,
        CreateKind::TarZstdPax => 8,
        CreateKind::Rar5Store => 9,
        CreateKind::Rar5Compressed => 10,
    }
}
fn decode_create_kind(value: u8, version: u16) -> StateResult<CreateKind> {
    match value {
        0 => Ok(CreateKind::Zip),
        1 => Ok(CreateKind::TarUstar),
        2 => Ok(CreateKind::TarPax),
        3 => Ok(CreateKind::Gzip),
        4 => Ok(CreateKind::Zstd),
        5 => Ok(CreateKind::TarGzipUstar),
        6 => Ok(CreateKind::TarGzipPax),
        7 => Ok(CreateKind::TarZstdUstar),
        8 => Ok(CreateKind::TarZstdPax),
        9 if matches!(version, RAR_STORE_VERSION | VERSION) => Ok(CreateKind::Rar5Store),
        10 if version == VERSION => Ok(CreateKind::Rar5Compressed),
        _ => Err(INVALID),
    }
}
fn outer_byte(value: OuterIntegrity) -> u8 {
    match value {
        OuterIntegrity::GzipCrcAndIsize => 0,
        OuterIntegrity::ZstdFrameChecksum => 1,
        OuterIntegrity::ZstdNoFrameChecksum => 2,
    }
}
fn decode_outer(value: u8) -> StateResult<OuterIntegrity> {
    match value {
        0 => Ok(OuterIntegrity::GzipCrcAndIsize),
        1 => Ok(OuterIntegrity::ZstdFrameChecksum),
        2 => Ok(OuterIntegrity::ZstdNoFrameChecksum),
        _ => Err(INVALID),
    }
}
fn encode_integrity(out: &mut Encoder, integrity: VerifiedIntegrity) -> StateResult<()> {
    // Exact observed status, never inferred from the archive suffix or kind.
    match integrity {
        VerifiedIntegrity::ZipCrcAndSize => out.u8(0),
        VerifiedIntegrity::Rar5CrcAndSize => out.u8(3),
        VerifiedIntegrity::TarStructureOnly { outer } => {
            out.u8(1)?;
            out.boolean(outer.is_some())?;
            if let Some(outer) = outer {
                out.u8(outer_byte(outer))?;
            }
            Ok(())
        }
        VerifiedIntegrity::StreamComplete(outer) => {
            out.u8(2)?;
            out.u8(outer_byte(outer))
        }
    }
}
fn decode_integrity(input: &mut Decoder<'_>, version: u16) -> StateResult<VerifiedIntegrity> {
    match input.u8()? {
        0 => Ok(VerifiedIntegrity::ZipCrcAndSize),
        1 => Ok(VerifiedIntegrity::TarStructureOnly {
            outer: if input.boolean()? {
                Some(decode_outer(input.u8()?)?)
            } else {
                None
            },
        }),
        2 => Ok(VerifiedIntegrity::StreamComplete(decode_outer(
            input.u8()?,
        )?)),
        3 if matches!(version, RAR_STORE_VERSION | VERSION) => {
            Ok(VerifiedIntegrity::Rar5CrcAndSize)
        }
        _ => Err(INVALID),
    }
}
fn mode_byte(mode: OutputMode) -> u8 {
    match mode {
        OutputMode::NewFile => 0,
        OutputMode::NewFolder => 1,
        OutputMode::Both => 2,
    }
}
fn decode_mode(value: u8) -> StateResult<OutputMode> {
    match value {
        0 => Ok(OutputMode::NewFile),
        1 => Ok(OutputMode::NewFolder),
        2 => Ok(OutputMode::Both),
        _ => Err(INVALID),
    }
}
fn stream_kind(kind: ArchiveKind) -> bool {
    matches!(kind, ArchiveKind::Gzip | ArchiveKind::Zstd)
}
fn valid_additional_verified(kind: ArchiveKind, value: FormatVerified) -> bool {
    kind != ArchiveKind::Zip
        && value.session != 0
        && value.files
            <= if kind == ArchiveKind::Rar5 {
                100_000
            } else {
                MAX_FORMAT_ENTRIES
            }
        && (!stream_kind(kind) || value.files == 1)
        && integrity_matches(kind, value.integrity)
}
fn valid_additional_extracted(
    kind: ArchiveKind,
    value: &FormatExtracted,
    entries: usize,
    operation: OperationKind,
) -> bool {
    kind != ArchiveKind::Zip
        && value.session != 0
        && entries <= MAX_EXTRACTED_NODES
        && value.output.is_absolute()
        && integrity_matches(kind, value.integrity)
        && if stream_kind(kind) {
            operation == OperationKind::ExtractFile
                && value.mode == OutputMode::NewFile
                && entries == 1
        } else {
            operation == OperationKind::Extract && value.mode == OutputMode::NewFolder
        }
}
fn valid_additional_created(kind: CreateKind, completed: &Completed) -> bool {
    kind != CreateKind::Zip
        && completed.output.is_absolute()
        && completed.entries
            <= if matches!(kind, CreateKind::Rar5Store | CreateKind::Rar5Compressed) {
                100_000
            } else {
                MAX_FORMAT_ENTRIES
            }
        && (!stream_kind(creation_archive_kind(kind)) || completed.entries == 1)
}
fn encode_warnings(out: &mut Encoder, warnings: &[String]) -> StateResult<()> {
    if warnings.len() > WARNING_LIMIT {
        return Err(LIMIT);
    }
    out.u8(warnings.len() as u8)?;
    for warning in warnings {
        out.text(warning)?;
    }
    Ok(())
}
fn decode_warnings(input: &mut Decoder<'_>) -> StateResult<Vec<String>> {
    let count = usize::from(input.u8()?);
    if count > WARNING_LIMIT {
        return Err(LIMIT);
    }
    let mut warnings = Vec::with_capacity(count);
    for _ in 0..count {
        warnings.push(input.text()?);
    }
    Ok(warnings)
}
fn encode_completed(out: &mut Encoder, c: &Completed) -> StateResult<()> {
    // Byte-for-byte v1 tag-0 body; also used by the new typed create tag.
    out.path(&c.output)?;
    out.u64(u64::try_from(c.entries).map_err(|_| LIMIT)?)?;
    out.u64(c.bytes)?;
    encode_warnings(out, &c.warnings)
}
fn decode_completed(input: &mut Decoder<'_>) -> StateResult<Completed> {
    let output = input.path()?;
    let entries = usize::try_from(input.u64()?).map_err(|_| LIMIT)?;
    let bytes = input.u64()?;
    let warnings = decode_warnings(input)?;
    Ok(Completed {
        output,
        entries,
        bytes,
        warnings,
    })
}

fn valid_record(record: &OperationRecord) -> bool {
    record.id > 0
        && record.id <= MAX_RESTORED_JOB_ID
        && record.started_at.is_some() == record.elapsed.is_some()
        && match &record.outcome {
            OperationOutcome::Completed(_) => {
                record.kind != OperationKind::Verify && record.started_at.is_some()
            }
            OperationOutcome::Verified(_) => {
                record.kind == OperationKind::Verify && record.started_at.is_some()
            }
            // A queued operation can fail validation before it starts.
            OperationOutcome::Failed(e) => e.kind != ErrorKind::Cancelled,
            OperationOutcome::Cancelled => true,
            OperationOutcome::AdditionalVerified { kind, verified } => {
                record.kind == OperationKind::Verify
                    && record.started_at.is_some()
                    && valid_additional_verified(*kind, *verified)
            }
            OperationOutcome::AdditionalExtracted {
                kind,
                extracted,
                entries,
                ..
            } => {
                record.started_at.is_some()
                    && valid_additional_extracted(*kind, extracted, *entries, record.kind)
            }
            OperationOutcome::AdditionalCreated { kind, completed } => {
                record.kind == OperationKind::Create
                    && record.started_at.is_some()
                    && valid_additional_created(*kind, completed)
            }
        }
}
fn encode_history(out: &mut Encoder, record: &OperationRecord) -> StateResult<()> {
    if !valid_record(record) {
        return Err(INVALID);
    }
    out.u64(record.id)?;
    out.u8(kind_byte(record.kind))?;
    out.boolean(record.subject.is_some())?;
    if let Some(subject) = &record.subject {
        out.text(subject)?;
    }
    out.time(record.requested_at)?;
    out.boolean(record.started_at.is_some())?;
    if let Some(started) = record.started_at {
        out.time(started)?;
    }
    out.time(record.finished_at)?;
    out.boolean(record.elapsed.is_some())?;
    if let Some(elapsed) = record.elapsed {
        out.duration(elapsed)?;
    }
    match &record.outcome {
        OperationOutcome::Completed(c) => {
            out.u8(0)?;
            encode_completed(out, c)?;
        }
        OperationOutcome::Verified(v) => {
            out.u8(1)?;
            // Historical display data only. Restoring a record does not restore
            // a backend session or permit this ID to authorize a live action.
            out.u64(v.session)?;
            out.u64(u64::try_from(v.files).map_err(|_| LIMIT)?)?;
            out.u64(v.bytes)?;
        }
        OperationOutcome::Failed(e) => {
            out.u8(2)?;
            out.u8(error_byte(&e.kind))?;
            out.text(&e.message)?;
        }
        OperationOutcome::Cancelled => out.u8(3)?,
        OperationOutcome::AdditionalVerified { kind, verified } => {
            out.u8(4)?;
            out.u8(archive_kind_byte(*kind))?;
            out.u64(verified.session)?;
            out.u64(u64::try_from(verified.files).map_err(|_| LIMIT)?)?;
            out.u64(verified.bytes)?;
            encode_integrity(out, verified.integrity)?;
        }
        OperationOutcome::AdditionalExtracted {
            kind,
            extracted,
            entries,
            warnings,
        } => {
            out.u8(5)?;
            out.u8(archive_kind_byte(*kind))?;
            out.u64(extracted.session)?;
            out.path(&extracted.output)?;
            out.u8(mode_byte(extracted.mode))?;
            out.u64(extracted.bytes)?;
            encode_integrity(out, extracted.integrity)?;
            out.u64(u64::try_from(*entries).map_err(|_| LIMIT)?)?;
            encode_warnings(out, warnings)?;
        }
        OperationOutcome::AdditionalCreated { kind, completed } => {
            out.u8(6)?;
            out.u8(create_kind_byte(*kind))?;
            // A published creation result is not a verification status.
            encode_completed(out, completed)?;
        }
    }
    Ok(())
}
fn decode_history(input: &mut Decoder<'_>, version: u16) -> StateResult<OperationRecord> {
    let id = input.u64()?;
    let kind = decode_kind(input.u8()?)?;
    let subject = if input.boolean()? {
        Some(input.text()?)
    } else {
        None
    };
    let requested_at = input.time()?;
    let started_at = if input.boolean()? {
        Some(input.time()?)
    } else {
        None
    };
    let finished_at = input.time()?;
    let elapsed = if input.boolean()? {
        Some(input.duration()?)
    } else {
        None
    };
    let tag = input.u8()?;
    if version == LEGACY_VERSION && tag > 3 {
        return Err(INVALID);
    }
    let outcome = match tag {
        0 => OperationOutcome::Completed(decode_completed(input)?),
        1 => OperationOutcome::Verified(Verification {
            session: input.u64()?,
            files: usize::try_from(input.u64()?).map_err(|_| LIMIT)?,
            bytes: input.u64()?,
        }),
        2 => OperationOutcome::Failed(UiError::new(decode_error(input.u8()?)?, input.text()?)),
        3 => OperationOutcome::Cancelled,
        4 => OperationOutcome::AdditionalVerified {
            kind: decode_archive_kind(input.u8()?, version)?,
            verified: FormatVerified {
                session: input.u64()?,
                files: usize::try_from(input.u64()?).map_err(|_| LIMIT)?,
                bytes: input.u64()?,
                integrity: decode_integrity(input, version)?,
            },
        },
        5 => OperationOutcome::AdditionalExtracted {
            kind: decode_archive_kind(input.u8()?, version)?,
            extracted: FormatExtracted {
                session: input.u64()?,
                output: input.path()?,
                mode: decode_mode(input.u8()?)?,
                bytes: input.u64()?,
                integrity: decode_integrity(input, version)?,
            },
            entries: usize::try_from(input.u64()?).map_err(|_| LIMIT)?,
            warnings: decode_warnings(input)?,
        },
        6 => OperationOutcome::AdditionalCreated {
            kind: decode_create_kind(input.u8()?, version)?,
            completed: decode_completed(input)?,
        },
        _ => return Err(INVALID),
    };
    let record = OperationRecord {
        id,
        kind,
        subject,
        requested_at,
        started_at,
        finished_at,
        elapsed,
        outcome,
    };
    if !valid_record(&record) {
        return Err(INVALID);
    }
    Ok(record)
}

fn encode_section<'a, T: 'a>(
    values: impl Iterator<Item = &'a T>,
    limit: usize,
    count_limit: usize,
    encode: impl Fn(&mut Encoder, &T) -> StateResult<()>,
) -> StateResult<(Encoder, usize, usize)> {
    let mut out = Encoder::new(limit);
    let mut count = 0;
    let mut omitted = 0;
    for value in values {
        if count >= count_limit {
            omitted += 1;
            continue;
        }
        let mut record = Encoder::new(RECORD_MAX_BYTES);
        if encode(&mut record, value).is_err()
            || out
                .bytes
                .len()
                .checked_add(4)
                .and_then(|n| n.checked_add(record.bytes.len()))
                .is_none_or(|n| n > limit)
        {
            omitted += 1;
            continue;
        }
        out.sized(&record.bytes, RECORD_MAX_BYTES)?;
        count += 1;
    }
    Ok((out, count, omitted))
}

/// Capture only accepted in-memory records. No filesystem metadata lookup or
/// new operation is performed; unobserved recent file size remains unknown.
pub fn encode_workspace(
    model: &UiModel,
    preferences: WorkspacePreferences,
) -> StateResult<EncodedWorkspace> {
    let (recent, recent_count, omitted_recent) = encode_section(
        model.recent_archives().iter(),
        RECENT_BUDGET,
        RECENT_ARCHIVE_LIMIT,
        encode_recent,
    )?;
    let (history, history_count, omitted_history) = encode_section(
        model.history().iter(),
        HISTORY_BUDGET,
        HISTORY_LIMIT,
        encode_history,
    )?;
    let mut payload = Encoder::new(WORKSPACE_STATE_MAX_BYTES - HEADER);
    encode_preferences(&mut payload, preferences)?;
    payload.u16(recent_count as u16)?;
    payload.sized(&recent.bytes, RECENT_BUDGET)?;
    payload.u16(history_count as u16)?;
    payload.sized(&history.bytes, HISTORY_BUDGET)?;
    let mut frame = Encoder::new(WORKSPACE_STATE_MAX_BYTES);
    frame.write(MAGIC)?;
    frame.u16(VERSION)?;
    frame.u8(PLATFORM)?;
    frame.u32(u32::try_from(payload.bytes.len()).map_err(|_| LIMIT)?)?;
    frame.u32(crc32fast::hash(&payload.bytes))?;
    frame.write(&payload.bytes)?;
    Ok(EncodedWorkspace {
        bytes: frame.bytes,
        omitted_recent,
        omitted_history,
    })
}

/// Strict versioned parser for local bytes; the CRC detects accidental storage
/// damage only, not authenticity. Trust requires the native private store.
pub fn decode_workspace(bytes: &[u8]) -> StateResult<PersistedWorkspace> {
    if bytes.len() > WORKSPACE_STATE_MAX_BYTES {
        return Err(LIMIT);
    }
    let mut frame = Decoder::new(bytes);
    if frame.take(MAGIC.len())? != MAGIC {
        return Err(WorkspaceStateError(
            "Unsupported local workspace state version or platform",
        ));
    }
    let version = frame.u16()?;
    if !matches!(
        version,
        LEGACY_VERSION | ADDITIONAL_VERSION | RAR_STORE_VERSION | VERSION
    ) || frame.u8()? != PLATFORM
    {
        return Err(WorkspaceStateError(
            "Unsupported local workspace state version or platform",
        ));
    }
    let len = usize::try_from(frame.u32()?).map_err(|_| LIMIT)?;
    let expected_crc = frame.u32()?;
    let payload = frame.take(len)?;
    frame.done()?;
    if crc32fast::hash(payload) != expected_crc {
        return Err(INVALID);
    }
    let mut input = Decoder::new(payload);
    let preferences = decode_preferences(&mut input)?;
    let recent_count = usize::from(input.u16()?);
    if recent_count > RECENT_ARCHIVE_LIMIT {
        return Err(LIMIT);
    }
    let mut recent = Vec::with_capacity(recent_count);
    let mut recent_input = Decoder::new(input.sized(RECENT_BUDGET)?);
    for _ in 0..recent_count {
        let mut item = Decoder::new(recent_input.sized(RECORD_MAX_BYTES)?);
        let record = decode_recent(&mut item)?;
        item.done()?;
        if recent
            .iter()
            .any(|old: &RecentArchive| old.path == record.path)
        {
            return Err(INVALID);
        }
        recent.push(record);
    }
    recent_input.done()?;
    let history_count = usize::from(input.u16()?);
    if history_count > HISTORY_LIMIT {
        return Err(LIMIT);
    }
    let mut history = VecDeque::with_capacity(history_count);
    let mut ids = BTreeSet::new();
    let mut history_input = Decoder::new(input.sized(HISTORY_BUDGET)?);
    for _ in 0..history_count {
        let mut item = Decoder::new(history_input.sized(RECORD_MAX_BYTES)?);
        let record = decode_history(&mut item, version)?;
        item.done()?;
        if !ids.insert(record.id) {
            return Err(INVALID);
        }
        history.push_back(record);
    }
    history_input.done()?;
    input.done()?;
    Ok(PersistedWorkspace {
        preferences,
        recent,
        history,
    })
}

impl UiModel {
    /// Once at startup, before any live backend request, install metadata only.
    /// No session, pending request, current notice, or active job is restored.
    pub fn restore_workspace(
        &mut self,
        state: PersistedWorkspace,
    ) -> StateResult<WorkspacePreferences> {
        if self.workspace_restored
            || self.next_id != 0
            || self.archive.is_some()
            || self.page.is_some()
            || self.browsing.is_some()
            || self.previewing.is_some()
            || self.writing.is_some()
            || !self.workspace.tabs.is_empty()
            || !self.workspace.pending.is_empty()
            || !self.workspace.recent.is_empty()
            || !self.workspace.history.is_empty()
        {
            return Err(WorkspaceStateError(
                "Workspace state may only be restored into an empty model",
            ));
        }
        self.next_id = state
            .history
            .iter()
            .map(|record| record.id)
            .max()
            .unwrap_or(0);
        self.workspace.recent = state.recent;
        self.workspace.history = state.history;
        self.workspace_restored = true;
        Ok(state.preferences)
    }

    /// Explicit user action only. Does not close live archive tabs or touch
    /// archive files. The storage coordinator must persist the new revision.
    pub fn clear_recent_records(&mut self) -> bool {
        let changed = !self.workspace.recent.is_empty();
        self.workspace.recent.clear();
        changed
    }

    /// Clears recorded outcomes only, not pending/active operations.
    pub fn clear_history_records(&mut self) -> bool {
        let changed = !self.workspace.history.is_empty();
        self.workspace.history.clear();
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    fn ordinary_path() -> PathBuf {
        "/ordinary/fixture.zip".into()
    }
    #[cfg(windows)]
    fn ordinary_path() -> PathBuf {
        r"C:\ordinary\fixture.zip".into()
    }
    fn sample_model() -> UiModel {
        let mut model = UiModel::default();
        let now = UNIX_EPOCH + Duration::from_secs(1000);
        model.workspace.recent.push(RecentArchive {
            path: ordinary_path(),
            name: "fixture.zip".into(),
            size: None,
            last_opened: now,
        });
        for (id, kind, outcome, started) in [
            (
                3,
                OperationKind::Create,
                OperationOutcome::Completed(Completed {
                    output: ordinary_path(),
                    entries: 2,
                    bytes: 10,
                    warnings: vec!["Cleanup warning".into()],
                }),
                Some(now),
            ),
            (
                5,
                OperationKind::Verify,
                OperationOutcome::Verified(Verification {
                    session: 7,
                    files: 2,
                    bytes: 10,
                }),
                Some(now),
            ),
            (
                8,
                OperationKind::Extract,
                OperationOutcome::Failed(UiError::new(ErrorKind::Io, "Ordinary error")),
                Some(now),
            ),
            (9, OperationKind::Create, OperationOutcome::Cancelled, None),
        ] {
            model.workspace.history.push_front(OperationRecord {
                id,
                kind,
                subject: Some("fixture.zip".into()),
                requested_at: now,
                started_at: started,
                finished_at: now,
                elapsed: started.map(|_| Duration::from_millis(1)),
                outcome,
            });
        }
        model
    }

    // Hand-encoded v1 fixture uses the actual pre-v2 layout, not the new
    // encoder or any guessed integrity. One legacy ZIP verification record.
    fn legacy_v1_verify_fixture() -> Vec<u8> {
        fn time(out: &mut Vec<u8>, second: u64) {
            out.push(0);
            out.extend_from_slice(&second.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        let mut record = Vec::new();
        record.extend_from_slice(&17u64.to_le_bytes());
        record.push(5); // OperationKind::Verify
        record.push(1); // subject present
        record.extend_from_slice(&11u32.to_le_bytes());
        record.extend_from_slice(b"fixture.zip");
        time(&mut record, 1000);
        record.push(1); // started_at present
        time(&mut record, 1000);
        time(&mut record, 1001);
        record.push(1); // elapsed present
        record.extend_from_slice(&1u64.to_le_bytes());
        record.extend_from_slice(&0u32.to_le_bytes());
        record.push(1); // old Verified tag, inherently ZIP
        record.extend_from_slice(&7u64.to_le_bytes());
        record.extend_from_slice(&2u64.to_le_bytes());
        record.extend_from_slice(&10u64.to_le_bytes());
        let mut payload = vec![1, 1, 2, 1]; // open-after, strict, columns, compact
        payload.extend_from_slice(&0u16.to_le_bytes()); // no recent
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&1u16.to_le_bytes()); // one history
        payload.extend_from_slice(&((record.len() + 4) as u32).to_le_bytes());
        payload.extend_from_slice(&(record.len() as u32).to_le_bytes());
        payload.extend_from_slice(&record);
        let mut frame = b"QKSTATE\0".to_vec();
        frame.extend_from_slice(&1u16.to_le_bytes());
        frame.push(PLATFORM);
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(&crc32fast::hash(&payload).to_le_bytes());
        frame.extend_from_slice(&payload);
        frame
    }

    #[test]
    fn exact_v1_zip_read_migrates_metadata_only_and_current_keeps_legacy_bodies() {
        let legacy = decode_workspace(&legacy_v1_verify_fixture()).unwrap();
        let mut model = UiModel::default();
        let preferences = model.restore_workspace(legacy).unwrap();
        assert_eq!(
            preferences,
            WorkspacePreferences {
                open_after_create: true,
                extraction: ExtractionPreset::SyncEachFile,
                view: WorkspaceView::Columns,
                compact: true,
            }
        );
        assert_eq!(model.history().len(), 1);
        assert_eq!(model.history()[0].id, 17);
        assert_eq!(model.history()[0].subject.as_deref(), Some("fixture.zip"));
        assert_eq!(
            model.history()[0].outcome,
            OperationOutcome::Verified(Verification {
                session: 7,
                files: 2,
                bytes: 10,
            })
        );
        assert_eq!(model.next_id, 17);
        assert!(model.session().is_none());
        assert!(model.pending_operations().is_empty());
        assert!(model.notice.is_none());
        let migrated = encode_workspace(&model, preferences).unwrap();
        assert_eq!(&migrated.bytes[8..10], &VERSION.to_le_bytes());
        let mut restored = UiModel::default();
        restored
            .restore_workspace(decode_workspace(&migrated.bytes).unwrap())
            .unwrap();
        assert_eq!(restored.history(), model.history());
        // The four old outcome tags remain byte-for-byte readable under the
        // v1 header, including paths, warnings and unknown recent size.
        let original = sample_model();
        let mut legacy_bytes = encode_workspace(&original, preferences).unwrap().bytes;
        legacy_bytes[8..10].copy_from_slice(&1u16.to_le_bytes());
        let mut old = UiModel::default();
        old.restore_workspace(decode_workspace(&legacy_bytes).unwrap())
            .unwrap();
        assert_eq!(old.history(), original.history());
        assert_eq!(old.recent_archives(), original.recent_archives());
    }

    fn additional_record(
        id: u64,
        kind: OperationKind,
        outcome: OperationOutcome,
    ) -> OperationRecord {
        let now = UNIX_EPOCH + Duration::from_secs(1234);
        OperationRecord {
            id,
            kind,
            subject: Some("ordinary".into()),
            requested_at: now,
            started_at: Some(now),
            finished_at: now,
            elapsed: Some(Duration::ZERO),
            outcome,
        }
    }

    #[test]
    fn v2_preserves_every_additional_format_integrity_without_live_session() {
        use ArchiveKind::*;
        use OuterIntegrity::*;
        use VerifiedIntegrity::*;
        let pairs = [
            (Tar, TarStructureOnly { outer: None }),
            (
                TarGzip,
                TarStructureOnly {
                    outer: Some(GzipCrcAndIsize),
                },
            ),
            (
                TarZstd,
                TarStructureOnly {
                    outer: Some(ZstdFrameChecksum),
                },
            ),
            (
                TarZstd,
                TarStructureOnly {
                    outer: Some(ZstdNoFrameChecksum),
                },
            ),
            (Gzip, StreamComplete(GzipCrcAndIsize)),
            (Zstd, StreamComplete(ZstdFrameChecksum)),
            (Zstd, StreamComplete(ZstdNoFrameChecksum)),
        ];
        let mut model = sample_model();
        let mut id = 20;
        for (kind, integrity) in pairs {
            model.workspace.history.push_front(additional_record(
                id,
                OperationKind::Verify,
                OperationOutcome::AdditionalVerified {
                    kind,
                    verified: FormatVerified {
                        session: 7,
                        files: if stream_kind(kind) { 1 } else { 2 },
                        bytes: 10,
                        integrity,
                    },
                },
            ));
            id += 1;
            model.workspace.history.push_front(additional_record(
                id,
                if stream_kind(kind) {
                    OperationKind::ExtractFile
                } else {
                    OperationKind::Extract
                },
                OperationOutcome::AdditionalExtracted {
                    kind,
                    extracted: FormatExtracted {
                        session: 7,
                        output: ordinary_path(),
                        mode: if stream_kind(kind) {
                            OutputMode::NewFile
                        } else {
                            OutputMode::NewFolder
                        },
                        bytes: 10,
                        integrity,
                    },
                    entries: if stream_kind(kind) { 1 } else { 2 },
                    warnings: vec!["Ordinary cleanup warning".into()],
                },
            ));
            id += 1;
        }
        for kind in [
            CreateKind::TarUstar,
            CreateKind::TarPax,
            CreateKind::Gzip,
            CreateKind::Zstd,
            CreateKind::TarGzipUstar,
            CreateKind::TarGzipPax,
            CreateKind::TarZstdUstar,
            CreateKind::TarZstdPax,
        ] {
            model.workspace.history.push_front(additional_record(
                id,
                OperationKind::Create,
                OperationOutcome::AdditionalCreated {
                    kind,
                    completed: Completed {
                        output: ordinary_path(),
                        entries: if stream_kind(creation_archive_kind(kind)) {
                            1
                        } else {
                            2
                        },
                        bytes: 10,
                        warnings: vec![],
                    },
                },
            ));
            id += 1;
        }
        // Decode history regardless of this build's live format capability;
        // actual past observations are not permission to open those formats.
        let encoded = encode_workspace(&model, WorkspacePreferences::default()).unwrap();
        assert_eq!((encoded.omitted_recent, encoded.omitted_history), (0, 0));
        let mut restored = UiModel::default();
        restored
            .restore_workspace(decode_workspace(&encoded.bytes).unwrap())
            .unwrap();
        assert_eq!(restored.history(), model.history());
        assert!(restored.session().is_none());
        assert!(restored.pending_operations().is_empty());
        assert!(restored.notice.is_none());
        assert_eq!(restored.next_id, id - 1);
        let mut old_header = encoded.bytes;
        old_header[8..10].copy_from_slice(&1u16.to_le_bytes());
        assert!(decode_workspace(&old_header).is_err());
    }

    #[test]
    fn v2_tar_publication_count_includes_implicit_directories() {
        let record = additional_record(
            20,
            OperationKind::Extract,
            OperationOutcome::AdditionalExtracted {
                kind: ArchiveKind::Tar,
                extracted: FormatExtracted {
                    session: 7,
                    output: ordinary_path(),
                    mode: OutputMode::NewFolder,
                    bytes: 10,
                    integrity: VerifiedIntegrity::TarStructureOnly { outer: None },
                },
                entries: MAX_EXTRACTED_NODES,
                warnings: vec![],
            },
        );
        let mut out = Encoder::new(RECORD_MAX_BYTES);
        encode_history(&mut out, &record).unwrap();
        assert_eq!(
            decode_history(&mut Decoder::new(&out.bytes), VERSION).unwrap(),
            record
        );
        let mut bad = record;
        if let OperationOutcome::AdditionalExtracted { entries, .. } = &mut bad.outcome {
            *entries += 1;
        }
        assert!(encode_history(&mut Encoder::new(RECORD_MAX_BYTES), &bad).is_err());
    }

    #[test]
    fn v2_native_path_roundtrip_preserves_non_unicode_units() {
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStringExt;
            PathBuf::from(OsString::from_vec(b"/ordinary/fixture_\xff.tar".to_vec()))
        };
        #[cfg(windows)]
        let path = {
            use std::os::windows::ffi::OsStringExt;
            let mut units: Vec<u16> = "C:\\ordinary\\fixture_".encode_utf16().collect();
            units.push(0xd800); // valid native WTF-16, not Unicode scalar text
            units.extend(".tar".encode_utf16());
            PathBuf::from(OsString::from_wide(&units))
        };
        let mut model = UiModel::default();
        model.workspace.recent.push(RecentArchive {
            path: path.clone(),
            name: "ordinary.tar".into(),
            size: None,
            last_opened: UNIX_EPOCH,
        });
        model.workspace.history.push_front(additional_record(
            20,
            OperationKind::Extract,
            OperationOutcome::AdditionalExtracted {
                kind: ArchiveKind::Tar,
                extracted: FormatExtracted {
                    session: 7,
                    output: path,
                    mode: OutputMode::NewFolder,
                    bytes: 10,
                    integrity: VerifiedIntegrity::TarStructureOnly { outer: None },
                },
                entries: 1,
                warnings: vec![],
            },
        ));
        let encoded = encode_workspace(&model, WorkspacePreferences::default()).unwrap();
        assert_eq!((encoded.omitted_recent, encoded.omitted_history), (0, 0));
        let restored = decode_workspace(&encoded.bytes).unwrap();
        assert_eq!(restored.recent, model.workspace.recent);
        assert_eq!(restored.history, model.workspace.history);
    }

    #[test]
    fn v2_rejects_explicit_wrong_integrity_kind_mode_and_unknown_tag() {
        let invalid = additional_record(
            20,
            OperationKind::Verify,
            OperationOutcome::AdditionalVerified {
                kind: ArchiveKind::Tar,
                verified: FormatVerified {
                    session: 7,
                    files: 2,
                    bytes: 10,
                    integrity: VerifiedIntegrity::ZipCrcAndSize,
                },
            },
        );
        assert!(encode_history(&mut Encoder::new(RECORD_MAX_BYTES), &invalid).is_err());
        let wrong_mode = additional_record(
            21,
            OperationKind::Extract,
            OperationOutcome::AdditionalExtracted {
                kind: ArchiveKind::Tar,
                extracted: FormatExtracted {
                    session: 7,
                    output: ordinary_path(),
                    mode: OutputMode::NewFile,
                    bytes: 10,
                    integrity: VerifiedIntegrity::TarStructureOnly { outer: None },
                },
                entries: 2,
                warnings: vec![],
            },
        );
        assert!(encode_history(&mut Encoder::new(RECORD_MAX_BYTES), &wrong_mode).is_err());
        let zip_creation = additional_record(
            22,
            OperationKind::Create,
            OperationOutcome::AdditionalCreated {
                kind: CreateKind::Zip,
                completed: Completed {
                    output: ordinary_path(),
                    entries: 1,
                    bytes: 10,
                    warnings: vec![],
                },
            },
        );
        assert!(encode_history(&mut Encoder::new(RECORD_MAX_BYTES), &zip_creation).is_err());

        // Structurally complete ordinary local metadata with an inconsistent
        // typed status must also fail decode, not silently become ZIP or TAR.
        let valid = additional_record(
            23,
            OperationKind::Verify,
            OperationOutcome::AdditionalVerified {
                kind: ArchiveKind::Gzip,
                verified: FormatVerified {
                    session: 7,
                    files: 1,
                    bytes: 10,
                    integrity: VerifiedIntegrity::StreamComplete(OuterIntegrity::GzipCrcAndIsize),
                },
            },
        );
        let mut out = Encoder::new(RECORD_MAX_BYTES);
        encode_history(&mut out, &valid).unwrap();
        let n = out.bytes.len();
        // body kind byte is 1 kind +3 u64 +2 integrity bytes (27 bytes)
        let kind_offset = n - 27;
        assert_eq!(out.bytes[kind_offset], archive_kind_byte(ArchiveKind::Gzip));
        let mut wrong = out.bytes.clone();
        wrong[kind_offset] = archive_kind_byte(ArchiveKind::Tar);
        assert!(decode_history(&mut Decoder::new(&wrong), VERSION).is_err());
        wrong = out.bytes.clone();
        wrong[kind_offset - 1] = 99; // unknown outcome tag
        assert!(decode_history(&mut Decoder::new(&wrong), VERSION).is_err());
        assert!(decode_history(&mut Decoder::new(&out.bytes), LEGACY_VERSION).is_err());
        assert!(decode_history(&mut Decoder::new(&out.bytes), VERSION).is_ok());
    }

    #[test]
    fn v3_rar5_history_has_own_integrity_and_rejects_old_version_tags() {
        let record = additional_record(
            39,
            OperationKind::Verify,
            OperationOutcome::AdditionalVerified {
                kind: ArchiveKind::Rar5,
                verified: FormatVerified {
                    session: 12,
                    files: 3,
                    bytes: 42,
                    integrity: VerifiedIntegrity::Rar5CrcAndSize,
                },
            },
        );
        let mut out = Encoder::new(RECORD_MAX_BYTES);
        encode_history(&mut out, &record).unwrap();
        assert_eq!(
            decode_history(&mut Decoder::new(&out.bytes), VERSION).unwrap(),
            record
        );
        assert!(decode_history(&mut Decoder::new(&out.bytes), ADDITIONAL_VERSION).is_err());
        let old = additional_record(
            40,
            OperationKind::Verify,
            OperationOutcome::AdditionalVerified {
                kind: ArchiveKind::Tar,
                verified: FormatVerified {
                    session: 12,
                    files: 3,
                    bytes: 42,
                    integrity: VerifiedIntegrity::TarStructureOnly { outer: None },
                },
            },
        );
        let mut out = Encoder::new(RECORD_MAX_BYTES);
        encode_history(&mut out, &old).unwrap();
        assert_eq!(
            decode_history(&mut Decoder::new(&out.bytes), ADDITIONAL_VERSION).unwrap(),
            old
        );
        assert_eq!(
            decode_history(&mut Decoder::new(&out.bytes), VERSION).unwrap(),
            old
        );
    }

    #[test]
    fn v3_rar5_create_and_extract_history_and_v2_frame_migration() {
        let create = additional_record(
            51,
            OperationKind::Create,
            OperationOutcome::AdditionalCreated {
                kind: CreateKind::Rar5Store,
                completed: Completed {
                    output: ordinary_path().with_extension("rar"),
                    entries: 3,
                    bytes: 42,
                    warnings: vec![],
                },
            },
        );
        let extract = additional_record(
            52,
            OperationKind::Extract,
            OperationOutcome::AdditionalExtracted {
                kind: ArchiveKind::Rar5,
                extracted: FormatExtracted {
                    session: 12,
                    output: ordinary_path(),
                    mode: OutputMode::NewFolder,
                    bytes: 42,
                    integrity: VerifiedIntegrity::Rar5CrcAndSize,
                },
                entries: 3,
                warnings: vec![],
            },
        );
        for record in [&create, &extract] {
            let mut out = Encoder::new(RECORD_MAX_BYTES);
            encode_history(&mut out, record).unwrap();
            assert_eq!(
                decode_history(&mut Decoder::new(&out.bytes), VERSION).unwrap(),
                *record
            );
            assert_eq!(
                decode_history(&mut Decoder::new(&out.bytes), RAR_STORE_VERSION).unwrap(),
                *record
            );
            assert!(decode_history(&mut Decoder::new(&out.bytes), ADDITIONAL_VERSION).is_err());
        }
        let mut invalid = create;
        if let OperationOutcome::AdditionalCreated { completed, .. } = &mut invalid.outcome {
            completed.entries = 100_001;
        }
        assert!(encode_history(&mut Encoder::new(RECORD_MAX_BYTES), &invalid).is_err());
        // A genuine old-format body remains byte-identical; only v3 adds tags.
        let model = sample_model();
        let mut legacy = encode_workspace(&model, WorkspacePreferences::default())
            .unwrap()
            .bytes;
        legacy[MAGIC.len()..MAGIC.len() + 2].copy_from_slice(&ADDITIONAL_VERSION.to_le_bytes());
        let restored = decode_workspace(&legacy).unwrap();
        assert_eq!(restored.recent, model.workspace.recent);
        assert_eq!(restored.history, model.workspace.history);
    }

    #[test]
    fn v5_rar5_compressed_creation_is_distinct_and_v3_store_stays_readable() {
        let create = |kind| {
            additional_record(
                53,
                OperationKind::Create,
                OperationOutcome::AdditionalCreated {
                    kind,
                    completed: Completed {
                        output: ordinary_path().with_extension("rar"),
                        entries: 3,
                        bytes: 42,
                        warnings: vec![],
                    },
                },
            )
        };
        let old = create(CreateKind::Rar5Store);
        let new = create(CreateKind::Rar5Compressed);
        assert_eq!(create_kind_byte(CreateKind::Rar5Store), 9);
        assert_eq!(create_kind_byte(CreateKind::Rar5Compressed), 10);
        let mut prior = Encoder::new(RECORD_MAX_BYTES);
        encode_history(&mut prior, &old).unwrap();
        for version in [RAR_STORE_VERSION, VERSION] {
            assert_eq!(
                decode_history(&mut Decoder::new(&prior.bytes), version).unwrap(),
                old
            );
        }
        let mut out = Encoder::new(RECORD_MAX_BYTES);
        encode_history(&mut out, &new).unwrap();
        assert_eq!(
            decode_history(&mut Decoder::new(&out.bytes), VERSION).unwrap(),
            new
        );
        for version in [LEGACY_VERSION, ADDITIONAL_VERSION, RAR_STORE_VERSION, 4] {
            assert!(decode_history(&mut Decoder::new(&out.bytes), version).is_err());
        }
        let mut old_model = sample_model();
        old_model.workspace.history.push_front(old.clone());
        let mut old_frame = encode_workspace(&old_model, WorkspacePreferences::default())
            .unwrap()
            .bytes;
        old_frame[MAGIC.len()..MAGIC.len() + 2].copy_from_slice(&RAR_STORE_VERSION.to_le_bytes());
        assert_eq!(
            decode_workspace(&old_frame).unwrap().history,
            old_model.workspace.history
        );
        let mut model = sample_model();
        model.workspace.history.push_front(new.clone());
        let encoded = encode_workspace(&model, WorkspacePreferences::default()).unwrap();
        let restored = decode_workspace(&encoded.bytes).unwrap();
        assert!(restored.history.iter().any(|record| *record == new));
        let mut unknown = encoded.bytes.clone();
        unknown[MAGIC.len()..MAGIC.len() + 2].copy_from_slice(&4u16.to_le_bytes());
        assert!(decode_workspace(&unknown).is_err());
        let mut invalid = new;
        if let OperationOutcome::AdditionalCreated { completed, .. } = &mut invalid.outcome {
            completed.entries = 100_001;
        }
        assert!(encode_history(&mut Encoder::new(RECORD_MAX_BYTES), &invalid).is_err());
    }

    #[test]
    fn real_metadata_roundtrip_restores_no_live_sessions_or_jobs() {
        let original = sample_model();
        let preferences = WorkspacePreferences {
            open_after_create: true,
            extraction: ExtractionPreset::SyncEachFile,
            view: WorkspaceView::Columns,
            compact: true,
        };
        let encoded = encode_workspace(&original, preferences).unwrap();
        assert_eq!((encoded.omitted_recent, encoded.omitted_history), (0, 0));
        let mut restored = UiModel::default();
        assert_eq!(
            restored
                .restore_workspace(decode_workspace(&encoded.bytes).unwrap())
                .unwrap(),
            preferences
        );
        assert_eq!(restored.recent_archives(), original.recent_archives());
        assert_eq!(restored.history(), original.history());
        assert_eq!(restored.next_id, 9);
        assert!(restored.open_archives().is_empty());
        assert!(restored.pending_operations().is_empty());
        assert!(restored.session().is_none());
        assert!(restored.notice.is_none());
        assert!(restored
            .restore_workspace(decode_workspace(&encoded.bytes).unwrap())
            .is_err());
        assert!(restored.clear_recent_records());
        assert!(restored.clear_history_records());
        assert!(!restored.clear_recent_records());
        assert!(!restored.clear_history_records());
        assert_eq!(restored.next_id, 9);
    }

    #[test]
    fn empty_metadata_restores_only_once() {
        let bytes = encode_workspace(&UiModel::default(), WorkspacePreferences::default())
            .unwrap()
            .bytes;
        let mut model = UiModel::default();
        model
            .restore_workspace(decode_workspace(&bytes).unwrap())
            .unwrap();
        assert!(model
            .restore_workspace(decode_workspace(&bytes).unwrap())
            .is_err());
    }

    #[test]
    fn rejects_corrupt_version_truncation_and_extra_bytes() {
        let bytes = encode_workspace(&sample_model(), WorkspacePreferences::default())
            .unwrap()
            .bytes;
        for n in 0..bytes.len() {
            assert!(decode_workspace(&bytes[..n]).is_err());
        }
        let mut bad = bytes.clone();
        bad[MAGIC.len()..MAGIC.len() + 2].copy_from_slice(&99u16.to_le_bytes());
        assert!(decode_workspace(&bad).is_err());
        let mut bad = bytes.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(decode_workspace(&bad).is_err());
        let mut extra = bytes;
        extra.push(0);
        assert!(decode_workspace(&extra).is_err());
        assert!(decode_workspace(&vec![0; WORKSPACE_STATE_MAX_BYTES + 1]).is_err());
    }

    #[test]
    fn oversized_records_omitted_explicitly_in_memory_is_unchanged() {
        let mut model = sample_model();
        model.workspace.recent[0].name = "a".repeat(STRING_MAX_BYTES + 1);
        model.workspace.history.front_mut().unwrap().outcome = OperationOutcome::Failed(
            UiError::new(ErrorKind::Io, "z".repeat(STRING_MAX_BYTES + 1)),
        );
        let encoded = encode_workspace(&model, WorkspacePreferences::default()).unwrap();
        assert_eq!((encoded.omitted_recent, encoded.omitted_history), (1, 1));
        let persisted = decode_workspace(&encoded.bytes).unwrap();
        assert!(persisted.recent.is_empty());
        assert_eq!(persisted.history.len(), 3);
        assert_eq!(model.recent_archives().len(), 1);
        assert_eq!(model.history().len(), 4);
    }
}

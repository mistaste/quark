#![forbid(unsafe_code)]
//! Bounded ZIP/ZIP64 metadata and byte streams. This crate does not extract
//! files to paths: the caller owns destinations, path policy and publication.
//! ZIP records are parsed by rawzip; supplementary checks reject split archives,
//! inconsistent size/offset hints and unsupported local-header semantics.

pub mod compound_tar;
pub mod compressed;
mod parallel_create;
#[cfg(feature = "experimental-rar5")]
mod rar5_decoder;
#[cfg(feature = "experimental-rar5-compressed")]
mod rar5_encoder;
#[cfg(feature = "experimental-rar5")]
pub mod rar5_store;
#[cfg(feature = "experimental-rar5")]
pub mod rar_store_writer;
mod sirocco_writer;
pub mod tar;
pub use parallel_create::{PreparedSmallEntry, SmallEntryPreparer, SMALL_PARALLEL_MAX};
#[cfg(feature = "experimental-zlib-writer")]
mod zlib_writer;
#[cfg(not(feature = "experimental-zlib-writer"))]
use flate2::{write::DeflateEncoder, Compression};
use flate2::{Decompress, FlushDecompress, Status};
use rawzip::{
    extra_fields::ExtraFieldId, CompressionMethod, CreatorSystem, FileReader, ReaderAt, ZipArchive,
    ZipArchiveEntryWayfinder, ZipArchiveWriter, ZipEntry,
};
use std::{
    collections::HashMap,
    error::Error,
    fmt,
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};
use unicode_normalization::UnicodeNormalization;

const CHUNK: usize = 64 * 1024;
const DIRECTORY_BUFFER: usize = 256 * 1024;
pub const PREVIEW_MAX_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub struct EntryId(pub u64);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub id: EntryId,
    pub raw_name: Vec<u8>,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub crc32: u32,
    pub method: u16,
    pub is_dir: bool,
    pub encrypted: bool,
    pub unix_mode: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpenLimits {
    pub max_entries: u64,
    pub max_central_directory_bytes: u64,
}

impl Default for OpenLimits {
    fn default() -> Self {
        Self {
            max_entries: 1_000_000,
            max_central_directory_bytes: 128 * 1024 * 1024,
        }
    }
}

/// Categories derived from the exact existing guard observations, never private metadata values.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceFailure {
    HeldMetadataUnavailable,
    NamedOpenUnavailable,
    NamedMetadataUnavailable,
    NamedIdentityUnavailable,
    NamedIdentityDifferent,
    NamedNotRegular,
    HeldStampDifferent(StampDifference),
    NamedStampDifferent(StampDifference),
}

/// Field categories only, evaluated after the original full Stamp comparison fails.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StampDifference {
    pub length: bool,
    pub modified: bool,
    pub created: bool,
    pub identity: bool,
    pub change_time: bool,
    pub raw_windows_times: bool,
}

#[derive(Debug)]
pub enum FormatError {
    Io(io::Error),
    Zip(rawzip::Error),
    InvalidArchive(&'static str),
    LimitExceeded(&'static str),
    UnknownEntry(EntryId),
    UnsupportedMethod(u16),
    UnsupportedFlags(u16),
    Encrypted,
    MultiDisk,
    SourceChanged,
    SourceChangedDetailed(SourceFailure),
    Cancelled,
    SizeMismatch { expected: u64, actual: u64 },
    CrcMismatch { expected: u32, actual: u32 },
    InvalidName,
    DuplicateName,
    WriterFailed,
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O: {e}"),
            Self::Zip(e) => write!(f, "malformed ZIP: {e}"),
            Self::InvalidArchive(reason) => write!(f, "invalid ZIP: {reason}"),
            Self::LimitExceeded(reason) => write!(f, "ZIP limit exceeded: {reason}"),
            Self::UnknownEntry(id) => write!(f, "unknown ZIP entry {}", id.0),
            Self::UnsupportedMethod(method) => write!(f, "unsupported compression method {method}"),
            Self::UnsupportedFlags(flags) => write!(f, "unsupported ZIP flags {flags:#06x}"),
            Self::Encrypted => f.write_str("encrypted entries are not supported"),
            Self::MultiDisk => f.write_str("multi-disk ZIP is not supported"),
            Self::SourceChangedDetailed(reason) => {
                write!(f, "archive changed; reopen the archive ({reason:?})")
            }
            Self::SourceChanged => f.write_str("archive changed; reopen the archive"),
            Self::Cancelled => f.write_str("operation cancelled"),
            Self::SizeMismatch { expected, actual } => {
                write!(f, "size mismatch: expected {expected}, read {actual}")
            }
            Self::CrcMismatch { expected, actual } => {
                write!(
                    f,
                    "CRC32 mismatch: expected {expected:08x}, read {actual:08x}"
                )
            }
            Self::InvalidName => f.write_str("invalid or non-portable ZIP entry name"),
            Self::DuplicateName => f.write_str("duplicate ZIP entry name"),
            Self::WriterFailed => f.write_str("ZIP writer failed; discard its temporary output"),
        }
    }
}

impl Error for FormatError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Zip(e) => Some(e),
            _ => None,
        }
    }
}
impl From<io::Error> for FormatError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<rawzip::Error> for FormatError {
    fn from(e: rawzip::Error) -> Self {
        Self::Zip(e)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
    #[cfg(windows)]
    last_write: u64,
    #[cfg(windows)]
    creation_time: u64,
}
impl Stamp {
    fn difference(&self, original: &Self) -> StampDifference {
        StampDifference {
            length: self.len != original.len,
            modified: self.modified != original.modified,
            created: self.created != original.created,
            #[cfg(unix)]
            identity: self.dev != original.dev || self.ino != original.ino,
            #[cfg(not(unix))]
            identity: false,
            #[cfg(unix)]
            change_time: self.ctime != original.ctime || self.ctime_nsec != original.ctime_nsec,
            #[cfg(not(unix))]
            change_time: false,
            #[cfg(windows)]
            raw_windows_times: self.last_write != original.last_write
                || self.creation_time != original.creation_time,
            #[cfg(not(windows))]
            raw_windows_times: false,
        }
    }
    fn from_meta(meta: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        use std::os::windows::fs::MetadataExt;
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            #[cfg(unix)]
            dev: meta.dev(),
            #[cfg(unix)]
            ino: meta.ino(),
            #[cfg(unix)]
            ctime: meta.ctime(),
            #[cfg(unix)]
            ctime_nsec: meta.ctime_nsec(),
            #[cfg(windows)]
            last_write: meta.last_write_time(),
            #[cfg(windows)]
            creation_time: meta.creation_time(),
        }
    }
}

#[derive(Debug)]
struct Locator {
    wayfinder: ZipArchiveEntryWayfinder,
    flags: u16,
    local_offset: u64,
    data_end_limit: u64,
    descriptor_zip64: bool,
}

/// Keeps an open file handle and uses rawzip's positioned reads. Independent
/// copy/preview operations borrow &self and do not share a stream cursor.
/// Changes to the path or handle metadata are detected before/after a stream;
/// full copies also verify CRC and decompressor completion. This is not a lock
/// or snapshot of an externally mutable file.
#[derive(Debug)]
pub struct Archive {
    zip: ZipArchive<FileReader>,
    handle: File,
    path: PathBuf,
    stamp: Stamp,
    entries: Vec<Entry>,
    locations: Vec<Locator>,
    #[cfg(windows)]
    file_identity: same_file::Handle,
}

impl Archive {
    pub fn open(path: impl AsRef<Path>, limits: OpenLimits) -> Result<Self, FormatError> {
        Self::open_with_control(path, limits, &|| true)
    }

    /// Cooperative cancellation while opening and walking the directory.
    /// The predicate is polled before file access, before allocating the
    /// validated count, between records and around local-region validation.
    pub fn open_with_control(
        path: impl AsRef<Path>,
        limits: OpenLimits,
        control: &dyn Fn() -> bool,
    ) -> Result<Self, FormatError> {
        if !control() {
            return Err(FormatError::Cancelled);
        }
        let path = std::path::absolute(path.as_ref())?;
        if !fs::metadata(&path)?.is_file() {
            return Err(FormatError::InvalidArchive("source is not a regular file"));
        }
        let handle = open_regular_input(&path)?;
        #[cfg(windows)]
        let file_identity = same_file::Handle::from_file(handle.try_clone()?)?;
        let meta = handle.metadata()?;
        if !meta.is_file() {
            return Err(FormatError::InvalidArchive("source is not a regular file"));
        }
        let stamp = Stamp::from_meta(&meta);
        let mut buf = vec![0u8; DIRECTORY_BUFFER];
        let zip = ZipArchive::from_file(handle.try_clone()?, &mut buf)?;
        let directory_offset = zip.directory_offset();
        let directory = check_directory(&zip, stamp.len, limits)?;
        if !control() {
            return Err(FormatError::Cancelled);
        }
        let expected_count = usize::try_from(directory.count)
            .map_err(|_| FormatError::LimitExceeded("entry count"))?;
        let mut entries = Vec::new();
        let mut locations = Vec::new();
        // The count is already bounded by limits and by physically present
        // central-directory bytes (at least 46 bytes per record). Reserve once
        // to avoid allocator churn from repeatedly doubling both vectors.
        entries
            .try_reserve_exact(expected_count)
            .map_err(|_| FormatError::LimitExceeded("entry allocation"))?;
        locations
            .try_reserve_exact(expected_count)
            .map_err(|_| FormatError::LimitExceeded("entry allocation"))?;
        let mut guard = CentralGuard::new(zip.get_ref(), directory_offset, directory.end);
        let mut records = zip.entries(&mut buf);
        loop {
            if !control() {
                return Err(FormatError::Cancelled);
            }
            let Some(record) = records.next_entry()? else {
                break;
            };
            if entries.len() as u64 >= limits.max_entries {
                return Err(FormatError::LimitExceeded("entry count"));
            }
            if entries.len() as u64 >= directory.count {
                return Err(FormatError::InvalidArchive("more entries than declared"));
            }
            // rawzip's returned record contains the decoded sizes but doesn't expose
            // the disk-start field. Check just the fixed record, using a sequential
            // 256 KiB cache instead of an extra positioned read for every entry.
            let fixed = guard.fixed(record.central_directory_offset())?;
            let disk = le16(&fixed, 34);
            let requires_64 = [
                le32(&fixed, 24) == u32::MAX,
                le32(&fixed, 20) == u32::MAX,
                le32(&fixed, 42) == u32::MAX,
            ];
            let expected_extra = 8 * requires_64.iter().filter(|required| **required).count()
                + if disk == u16::MAX { 4 } else { 0 };
            if expected_extra > 0 {
                let mut fields = record
                    .extra_fields()
                    .filter(|(id, _)| *id == ExtraFieldId::ZIP64);
                let (_, extra) = fields
                    .next()
                    .ok_or(FormatError::InvalidArchive("missing ZIP64 fields"))?;
                if extra.len() < expected_extra || fields.next().is_some() {
                    return Err(FormatError::InvalidArchive("invalid ZIP64 fields"));
                }
                if disk == u16::MAX && le32(extra, expected_extra - 4) != 0 {
                    return Err(FormatError::MultiDisk);
                }
            }
            if disk != 0 && disk != u16::MAX {
                return Err(FormatError::MultiDisk);
            }
            if record.local_header_offset() >= directory_offset {
                return Err(FormatError::InvalidArchive(
                    "local header outside file-data region",
                ));
            }
            // Size/name budgets are bounded by the validated central directory.
            let creator = record.version_made_by().creator_system();
            let attributes = record.external_attributes();
            let unix_mode = matches!(creator, CreatorSystem::UNIX | CreatorSystem::MACOS)
                .then_some(attributes >> 16);
            let id = EntryId(entries.len() as u64);
            let flags = record.flags();
            let method = record.compression_method().as_u16();
            let raw_path = record.file_path();
            let mut raw_name = Vec::new();
            raw_name
                .try_reserve_exact(raw_path.as_ref().len())
                .map_err(|_| FormatError::LimitExceeded("entry name allocation"))?;
            raw_name.extend_from_slice(raw_path.as_ref());
            let is_dir = record.is_dir()
                || attributes & 0x10 != 0
                || unix_mode.is_some_and(|mode| mode & 0o170000 == 0o040000);
            entries.push(Entry {
                id,
                raw_name,
                compressed_size: record.compressed_size_hint(),
                uncompressed_size: record.uncompressed_size_hint(),
                crc32: record.crc32(),
                method,
                is_dir,
                encrypted: flags.is_encrypted()
                    || flags.has_strong_encryption()
                    || flags.is_masked()
                    || method == 99,
                unix_mode,
            });
            locations.push(Locator {
                wayfinder: record.wayfinder(),
                flags: flags.bits(),
                local_offset: record.local_header_offset(),
                data_end_limit: directory_offset,
                descriptor_zip64: requires_64[0] || requires_64[1],
            });
        }
        if entries.len() as u64 != directory.count || records.next_offset() != directory.end {
            return Err(FormatError::InvalidArchive(
                "central directory count or length mismatch",
            ));
        }
        if !control() {
            return Err(FormatError::Cancelled);
        }
        bound_file_regions(&entries, &mut locations, directory_offset, control)?;
        if !control() {
            return Err(FormatError::Cancelled);
        }
        let result = Self {
            zip,
            handle,
            path,
            stamp,
            entries,
            locations,
            #[cfg(windows)]
            file_identity,
        };
        result.ensure_source_unchanged()?;
        Ok(result)
    }

    /// Stored archive length from the metadata accepted during original open.
    /// This is historical metadata; the normal source guard still controls access.
    pub fn stored_size(&self) -> u64 {
        self.stamp.len
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The original, held source handle for metadata and OS provenance only.
    /// Do not seek or read through it: archive bytes must use the positioned
    /// stream APIs. Check ensure_source_unchanged before and after provenance
    /// operations; Windows also denies concurrent write/delete sharing.
    /// Modeled allocated heap capacities retained by this archive, excluding
    /// allocator metadata and OS handles. This is not a process RSS metric.
    pub fn retained_heap_bytes(&self) -> usize {
        self.entries
            .capacity()
            .saturating_mul(std::mem::size_of::<Entry>())
            .saturating_add(
                self.locations
                    .capacity()
                    .saturating_mul(std::mem::size_of::<Locator>()),
            )
            .saturating_add(self.path.capacity())
            .saturating_add(self.entries.iter().fold(0usize, |n, entry| {
                n.saturating_add(entry.raw_name.capacity())
            }))
    }

    pub fn source_file(&self) -> &File {
        &self.handle
    }

    pub fn ensure_source_unchanged(&self) -> Result<(), FormatError> {
        let current = self.handle.metadata().map_err(|_| {
            FormatError::SourceChangedDetailed(SourceFailure::HeldMetadataUnavailable)
        })?;
        #[cfg(not(windows))]
        let path = fs::metadata(&self.path).map_err(|_| {
            FormatError::SourceChangedDetailed(SourceFailure::NamedMetadataUnavailable)
        })?;
        #[cfg(windows)]
        let path = {
            // Inspect the metadata and identity from the same opened path handle.
            // This removes a redundant path lookup without omitting either check.
            let path_handle = open_regular_input(&self.path).map_err(|_| {
                FormatError::SourceChangedDetailed(SourceFailure::NamedOpenUnavailable)
            })?;
            let metadata = path_handle.metadata().map_err(|_| {
                FormatError::SourceChangedDetailed(SourceFailure::NamedMetadataUnavailable)
            })?;
            if same_file::Handle::from_file(path_handle).map_err(|_| {
                FormatError::SourceChangedDetailed(SourceFailure::NamedIdentityUnavailable)
            })? != self.file_identity
            {
                return Err(FormatError::SourceChangedDetailed(
                    SourceFailure::NamedIdentityDifferent,
                ));
            }
            metadata
        };
        if !path.is_file() {
            return Err(FormatError::SourceChangedDetailed(
                SourceFailure::NamedNotRegular,
            ));
        }
        let current = Stamp::from_meta(&current);
        if current != self.stamp {
            return Err(FormatError::SourceChangedDetailed(
                SourceFailure::HeldStampDifferent(current.difference(&self.stamp)),
            ));
        }
        let named = Stamp::from_meta(&path);
        if named != self.stamp {
            return Err(FormatError::SourceChangedDetailed(
                SourceFailure::NamedStampDifferent(named.difference(&self.stamp)),
            ));
        }
        Ok(())
    }

    fn locate(&self, id: EntryId) -> Result<(&Entry, ZipEntry<'_, FileReader>), FormatError> {
        let index = usize::try_from(id.0).map_err(|_| FormatError::UnknownEntry(id))?;
        let entry = self
            .entries
            .get(index)
            .ok_or(FormatError::UnknownEntry(id))?;
        let loc = self
            .locations
            .get(index)
            .ok_or(FormatError::UnknownEntry(id))?;
        if entry.encrypted {
            return Err(FormatError::Encrypted);
        }
        // Bit 1/2 are Deflate options, bit 3 = descriptor, bit 11 = UTF-8.
        // All other bits are outside v0.1. Do not guess their semantics.
        let allowed = if entry.method == 8 { 0x080e } else { 0x0808 };
        if entry.method != 0 && entry.method != 8 {
            return Err(FormatError::UnsupportedMethod(entry.method));
        }
        if loc.flags & !allowed != 0 {
            return Err(FormatError::UnsupportedFlags(loc.flags));
        }
        if entry.method == 0 && entry.compressed_size != entry.uncompressed_size {
            return Err(FormatError::InvalidArchive("Store sizes differ"));
        }
        let local = self.zip.get_entry(loc.wayfinder)?;
        let (body, end) = local.compressed_data_range();
        if body < loc.local_offset || end > loc.data_end_limit {
            return Err(FormatError::InvalidArchive(
                "entry exceeds file-data region",
            ));
        }
        // Allocate only the reported local name and extra-field bytes.
        // Both fields are still bounded by u16 and the header is independently
        // parsed and checked by rawzip below.
        let local_variable_len = body
            .checked_sub(loc.local_offset)
            .and_then(|length| length.checked_sub(30))
            .filter(|&length| length <= 2 * u16::MAX as u64)
            .ok_or(FormatError::InvalidArchive("invalid local header length"))?;
        let mut local_buf = vec![0u8; local_variable_len as usize];
        let hdr = local.local_header(&mut local_buf)?;
        if hdr.file_path().as_ref() != entry.raw_name.as_slice()
            || hdr.compression_method().as_u16() != entry.method
            || hdr.flags().bits() != loc.flags
        {
            return Err(FormatError::InvalidArchive("contradictory local header"));
        }
        if !hdr.flags().has_data_descriptor()
            && (hdr.crc32() != entry.crc32
                || hdr.compressed_size_hint() != entry.compressed_size
                || hdr.uncompressed_size_hint() != entry.uncompressed_size)
        {
            return Err(FormatError::InvalidArchive(
                "contradictory local sizes or CRC",
            ));
        }
        if hdr.flags().has_data_descriptor() {
            let minimum = if loc.descriptor_zip64 { 20 } else { 12 };
            if end
                .checked_add(minimum)
                .is_none_or(|n| n > loc.data_end_limit)
            {
                return Err(FormatError::InvalidArchive(
                    "data descriptor crosses file-data region",
                ));
            }
            let mut first = [0u8; 4];
            self.zip.get_ref().read_exact_at(&mut first, end)?;
            if le32(&first, 0) == 0x08074b50
                && end
                    .checked_add(minimum + 4)
                    .is_none_or(|n| n > loc.data_end_limit)
            {
                return Err(FormatError::InvalidArchive(
                    "signed data descriptor crosses file-data region",
                ));
            }
        }
        Ok((entry, local))
    }

    /// Writes at most the declared size and never writes a chunk before the
    /// caller's global budget/cancellation callback accepts its length. The
    /// callback can also receive zero as a cancellation-only poll before reads
    /// and during compressed input that has not produced any output. An error
    /// can leave partial output; the caller must discard its staging artifact.
    pub fn copy_entry(
        &self,
        id: EntryId,
        output: &mut dyn Write,
        control: &dyn Fn(u64) -> bool,
    ) -> Result<u64, FormatError> {
        self.ensure_source_unchanged()?;
        let (entry, local) = self.locate(id)?;
        let result = stream_entry(entry, &local, output, control, None);
        self.ensure_source_unchanged()?;
        result.map(|(size, _)| size)
    }

    /// At most 64 KiB. Only a full, verified copy sets verified=true; reaching
    /// the requested prefix is not a proof of size/CRC of the remaining data.
    pub fn preview_entry(
        &self,
        id: EntryId,
        max_bytes: usize,
        control: &dyn Fn(u64) -> bool,
    ) -> Result<Preview, FormatError> {
        self.ensure_source_unchanged()?;
        let (entry, local) = self.locate(id)?;
        let cap = max_bytes.min(PREVIEW_MAX_BYTES);
        let mut bytes = Vec::new();
        let stop = (entry.uncompressed_size > cap as u64).then_some(cap as u64);
        let result = stream_entry(entry, &local, &mut bytes, control, stop);
        self.ensure_source_unchanged()?;
        let (_, verified) = result?;
        Ok(Preview { bytes, verified })
    }
}

/// Avoid blocking on a FIFO that might replace the regular file between the
/// metadata check and open. Nonblocking has no effect on regular file reads.
#[cfg(unix)]
fn open_regular_input(path: &Path) -> Result<File, FormatError> {
    use rustix::fs::{open, Mode, OFlags};
    let descriptor = open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    Ok(File::from(descriptor))
}
#[cfg(windows)]
fn open_regular_input(path: &Path) -> Result<File, FormatError> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_SHARE_READ only: deny concurrent writes and deletion/rename of the
    // archive for the reader's lifetime. This also binds a path-based ADS
    // provenance read to the checked identity of the held source.
    Ok(fs::OpenOptions::new().read(true).share_mode(1).open(path)?)
}
#[cfg(not(any(unix, windows)))]
fn open_regular_input(path: &Path) -> Result<File, FormatError> {
    Ok(File::open(path)?)
}

/// Give each local record its own upper bound, independent of central directory
/// ordering. Most archives are in offset order, so they don't need a sort or
/// another per-entry allocation. Reject bogus aliases/short overlaps before
/// opening a decompressor. Actual local variable lengths are checked on demand.
fn bound_file_regions(
    entries: &[Entry],
    locations: &mut [Locator],
    directory_offset: u64,
    control: &dyn Fn() -> bool,
) -> Result<(), FormatError> {
    if locations.is_empty() {
        return Ok(());
    }
    let ordered = locations
        .windows(2)
        .all(|pair| pair[0].local_offset < pair[1].local_offset);
    if ordered {
        for index in 0..locations.len() - 1 {
            locations[index].data_end_limit = locations[index + 1].local_offset;
        }
    } else {
        let mut order = Vec::new();
        order
            .try_reserve_exact(locations.len())
            .map_err(|_| FormatError::LimitExceeded("overlap validation allocation"))?;
        order.extend(0..locations.len());
        order.sort_unstable_by_key(|&index| locations[index].local_offset);
        for pair in order.windows(2) {
            locations[pair[0]].data_end_limit = locations[pair[1]].local_offset;
        }
    }
    for (entry, loc) in entries.iter().zip(locations.iter()) {
        if !control() {
            return Err(FormatError::Cancelled);
        }
        let minimum = loc
            .local_offset
            .checked_add(30)
            .and_then(|n| n.checked_add(entry.raw_name.len() as u64))
            .and_then(|n| n.checked_add(entry.compressed_size))
            .ok_or(FormatError::InvalidArchive("local region overflow"))?;
        if minimum > loc.data_end_limit || loc.data_end_limit > directory_offset {
            return Err(FormatError::InvalidArchive(
                "overlapping or aliased file data",
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Preview {
    pub bytes: Vec<u8>,
    pub verified: bool,
}

fn le16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().expect("fixed header"))
}
fn le32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("fixed header"))
}
fn le64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().expect("fixed header"))
}

struct Directory {
    count: u64,
    end: u64,
}
/// Validate just the disk/count/size fields rawzip doesn't expose. The library
/// remains responsible for locating the EOCD, ZIP64 structures, and each central
/// and local file record. No archive entry contents are parsed here.
fn check_directory(
    zip: &ZipArchive<FileReader>,
    file_len: u64,
    limits: OpenLimits,
) -> Result<Directory, FormatError> {
    let source = zip.get_ref();
    let eocd = zip.eocd_offset();
    if zip.end_offset() > file_len {
        return Err(FormatError::InvalidArchive(
            "truncated end of central directory",
        ));
    }
    let mut fixed = [0u8; 22];
    source.read_exact_at(&mut fixed, eocd)?;
    if le32(&fixed, 0) != 0x06054b50 {
        return Err(FormatError::InvalidArchive("EOCD signature"));
    }
    let classic_disk = le16(&fixed, 4);
    let classic_cd_disk = le16(&fixed, 6);
    let classic_count = le16(&fixed, 10);
    let classic_count_on_disk = le16(&fixed, 8);
    if !matches!(classic_disk, 0 | u16::MAX)
        || !matches!(classic_cd_disk, 0 | u16::MAX)
        || (classic_count_on_disk != classic_count
            && classic_count_on_disk != u16::MAX
            && classic_count != u16::MAX)
    {
        return Err(FormatError::MultiDisk);
    }
    let mut has_zip64 = false;
    let mut count = u64::from(classic_count);
    let mut size = u64::from(le32(&fixed, 12));
    let mut end = eocd;

    if let Some(locator_offset) = eocd.checked_sub(20) {
        let mut locator = [0u8; 20];
        source.read_exact_at(&mut locator, locator_offset)?;
        if le32(&locator, 0) == 0x07064b50 {
            if le32(&locator, 4) != 0 || le32(&locator, 16) != 1 {
                return Err(FormatError::MultiDisk);
            }
            let declared = le64(&locator, 8);
            let mut record = [0u8; 56];
            // Most ZIP64 records contain just the 44-byte fixed body. For a
            // self-extracting prelude that shifted offset is also well-defined.
            let mut found = false;
            for offset in [Some(declared), locator_offset.checked_sub(56)]
                .into_iter()
                .flatten()
            {
                if offset.checked_add(56).is_none_or(|n| n > locator_offset) {
                    continue;
                }
                source.read_exact_at(&mut record, offset)?;
                if le32(&record, 0) == 0x06064b50
                    && le64(&record, 4) >= 44
                    && offset
                        .checked_add(12)
                        .and_then(|n| n.checked_add(le64(&record, 4)))
                        == Some(locator_offset)
                {
                    found = true;
                    end = offset;
                    break;
                }
            }
            if !found {
                return Err(FormatError::InvalidArchive(
                    "invalid ZIP64 locator or record",
                ));
            }
            if le32(&record, 16) != 0
                || le32(&record, 20) != 0
                || le64(&record, 24) != le64(&record, 32)
            {
                return Err(FormatError::MultiDisk);
            }
            count = le64(&record, 32);
            size = le64(&record, 40);
            has_zip64 = true;
            for value in [classic_count, classic_count_on_disk] {
                if value != u16::MAX && u64::from(value) != count {
                    return Err(FormatError::InvalidArchive("contradictory ZIP64 count"));
                }
            }
            if le32(&fixed, 12) != u32::MAX && u64::from(le32(&fixed, 12)) != size {
                return Err(FormatError::InvalidArchive(
                    "contradictory ZIP64 directory size",
                ));
            }
        }
    }

    if !has_zip64
        && (classic_disk != 0 || classic_cd_disk != 0 || classic_count_on_disk != classic_count)
    {
        return Err(FormatError::MultiDisk);
    }
    if count != zip.entries_hint() {
        return Err(FormatError::InvalidArchive("contradictory entry count"));
    }
    if count > limits.max_entries {
        return Err(FormatError::LimitExceeded("entry count"));
    }
    if size > limits.max_central_directory_bytes {
        return Err(FormatError::LimitExceeded("central directory bytes"));
    }
    // Require coherent declared bounds before allocating even the first name.
    if zip.directory_offset().checked_add(size) != Some(end) || count > size / 46 {
        return Err(FormatError::InvalidArchive("central directory size"));
    }
    Ok(Directory { count, end })
}

/// The already-parsed record offsets are used to examine unsupported disk and
/// sentinel fields without one syscall per entry.
struct CentralGuard<'a> {
    source: &'a FileReader,
    start: u64,
    end: u64,
    offset: u64,
    valid: usize,
    buffer: Vec<u8>,
}
impl<'a> CentralGuard<'a> {
    fn new(source: &'a FileReader, start: u64, end: u64) -> Self {
        Self {
            source,
            start,
            end,
            offset: start,
            valid: 0,
            buffer: vec![0; DIRECTORY_BUFFER],
        }
    }
    fn fixed(&mut self, offset: u64) -> Result<[u8; 46], FormatError> {
        let end = offset
            .checked_add(46)
            .ok_or(FormatError::InvalidArchive("central offset overflow"))?;
        if offset < self.start || end > self.end {
            return Err(FormatError::InvalidArchive(
                "central record outside directory",
            ));
        }
        if offset < self.offset || end > self.offset + self.valid as u64 {
            self.offset = offset;
            self.valid = (self.end - offset).min(self.buffer.len() as u64) as usize;
            self.source
                .read_exact_at(&mut self.buffer[..self.valid], offset)?;
        }
        let begin = (offset - self.offset) as usize;
        let fixed: [u8; 46] = self.buffer[begin..begin + 46]
            .try_into()
            .expect("bounded record");
        if le32(&fixed, 0) != 0x02014b50 {
            return Err(FormatError::InvalidArchive("central header signature"));
        }
        Ok(fixed)
    }
}

struct Output<'a> {
    entry: &'a Entry,
    dest: &'a mut dyn Write,
    control: &'a dyn Fn(u64) -> bool,
    prefix: Option<u64>,
    size: u64,
    crc: crc32fast::Hasher,
}
impl Output<'_> {
    /// False indicates a complete *partial* preview. No write exceeds the
    /// metadata's size; an underdeclared file is rejected even on overflow.
    fn write_chunk(&mut self, chunk: &[u8]) -> Result<bool, FormatError> {
        let next = self
            .size
            .checked_add(chunk.len() as u64)
            .ok_or(FormatError::InvalidArchive("uncompressed size overflow"))?;
        if next > self.entry.uncompressed_size {
            return Err(FormatError::SizeMismatch {
                expected: self.entry.uncompressed_size,
                actual: next,
            });
        }
        let emit = self.prefix.map_or(chunk.len(), |cap| {
            (cap - self.size).min(chunk.len() as u64) as usize
        });
        if emit != 0 {
            if !(self.control)(emit as u64) {
                return Err(FormatError::Cancelled);
            }
            self.dest.write_all(&chunk[..emit])?;
            self.crc.update(&chunk[..emit]);
            self.size += emit as u64;
        }
        Ok(self.prefix != Some(self.size))
    }

    fn verify(&self) -> Result<(), FormatError> {
        if self.size != self.entry.uncompressed_size {
            return Err(FormatError::SizeMismatch {
                expected: self.entry.uncompressed_size,
                actual: self.size,
            });
        }
        let actual = self.crc.clone().finalize();
        if actual != self.entry.crc32 {
            return Err(FormatError::CrcMismatch {
                expected: self.entry.crc32,
                actual,
            });
        }
        Ok(())
    }
}

fn stream_entry(
    entry: &Entry,
    local: &ZipEntry<'_, FileReader>,
    dest: &mut dyn Write,
    control: &dyn Fn(u64) -> bool,
    prefix: Option<u64>,
) -> Result<(u64, bool), FormatError> {
    if !control(0) {
        return Err(FormatError::Cancelled);
    }
    if prefix == Some(0) {
        return Ok((0, false));
    }
    let mut out = Output {
        entry,
        dest,
        control,
        prefix,
        size: 0,
        crc: crc32fast::Hasher::new(),
    };
    let mut input = local.reader();
    // A nonzero, bounded buffer is also required for an empty Deflate
    // stream: the decoder must still reach StreamEnd and verify its size.
    let mut buf = vec![0u8; entry.uncompressed_size.clamp(1, CHUNK as u64) as usize];
    if entry.method == 0 {
        loop {
            if !control(0) {
                return Err(FormatError::Cancelled);
            }
            let n = read_retry(&mut input, &mut buf)?;
            if n == 0 {
                break;
            }
            if !out.write_chunk(&buf[..n])? {
                return Ok((out.size, false));
            }
        }
    } else {
        // Low-level inflater reports StreamEnd explicitly. A read-decoder alone
        // can treat truncated or trailing compressed data as ordinary EOF.
        let mut decoder = Decompress::new(false);
        let mut compressed = vec![0u8; entry.compressed_size.clamp(1, CHUNK as u64) as usize];
        let mut consumed = 0;
        let mut available = 0;
        let mut input_eof = false;
        loop {
            if !control(0) {
                return Err(FormatError::Cancelled);
            }
            if consumed == available && !input_eof {
                available = read_retry(&mut input, &mut compressed)?;
                consumed = 0;
                input_eof = available == 0;
            }
            let before_in = decoder.total_in();
            let before_out = decoder.total_out();
            let status = decoder
                .decompress(
                    &compressed[consumed..available],
                    &mut buf,
                    FlushDecompress::None,
                )
                .map_err(|_| FormatError::InvalidArchive("invalid Deflate stream"))?;
            let used = (decoder.total_in() - before_in) as usize;
            let produced = (decoder.total_out() - before_out) as usize;
            consumed += used;
            if !out.write_chunk(&buf[..produced])? {
                return Ok((out.size, false));
            }
            if status == Status::StreamEnd {
                if decoder.total_in() != entry.compressed_size {
                    return Err(FormatError::InvalidArchive("trailing Deflate data"));
                }
                break;
            }
            if used == 0 && produced == 0 {
                return Err(FormatError::InvalidArchive(
                    "truncated or stalled Deflate stream",
                ));
            }
        }
    }
    out.verify()?;
    if let Some(descriptor) = local.reader().data_descriptor()? {
        if descriptor.compressed_size() != entry.compressed_size
            || descriptor.uncompressed_size() != entry.uncompressed_size
            || descriptor.crc32() != entry.crc32
        {
            return Err(FormatError::InvalidArchive("contradictory data descriptor"));
        }
    }
    Ok((out.size, true))
}

fn read_retry(reader: &mut dyn Read, bytes: &mut [u8]) -> Result<usize, FormatError> {
    loop {
        match reader.read(bytes) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return Ok(result?),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WriteMethod {
    Store,
    Deflate,
    /// Explicit faster Deflate level 1; output can be larger.
    DeflateFast,
    /// Balanced level 6 for sources whose recorded length exceeds 64 KiB.
    DeflateBalancedLarge,
    /// Explicit experimental level 1; recorded lengths up to 64 KiB use Fast.
    DeflateFastExperimental,
}

impl WriteMethod {
    /// Resolve a creation preset from the length already recorded by the caller.
    /// The application resolves this before calling the low-level ArchiveWriter;
    /// direct writer callers select a codec explicitly. The legacy writer
    /// experiment remains a distinct implementation.
    pub fn for_source_size(self, size: u64) -> Self {
        if self == Self::DeflateFastExperimental && size <= 65_536 {
            Self::DeflateFast
        } else if !cfg!(feature = "experimental-zlib-writer")
            && self == Self::Deflate
            && size > 65_536
        {
            Self::DeflateBalancedLarge
        } else {
            self
        }
    }
}

/// Streaming ZIP writer. On any failure it is poisoned; the destination remains
/// caller-owned and must be a private temporary object. This crate never opens
/// or publishes an output path.
pub struct ArchiveWriter<W: Write> {
    inner: ZipArchiveWriter<W>,
    failed: bool,
    names: HashMap<String, NameRecord>,
    limits: OpenLimits,
    name_budget: u64,
    name_index_budget: u64,
    written_entries: u64,
    transfer_buffer: Vec<u8>,
}

impl<W: Write> ArchiveWriter<W> {
    pub fn new(output: W) -> Self {
        Self::with_limits(output, OpenLimits::default())
    }

    pub fn with_limits(output: W, limits: OpenLimits) -> Self {
        Self {
            inner: ZipArchiveWriter::new(output),
            failed: false,
            names: HashMap::new(),
            limits,
            name_budget: 0,
            name_index_budget: 0,
            written_entries: 0,
            transfer_buffer: Vec::new(),
        }
    }

    fn reserve_name(&mut self, name: &str, directory: bool) -> Result<String, FormatError> {
        let clean = if directory {
            name.strip_suffix('/').unwrap_or(name)
        } else {
            name
        };
        if clean.is_empty()
            || clean.len() >= u16::MAX as usize
            || clean.starts_with('/')
            || clean.contains(['\\', ':', '*', '?', '<', '>', '"', '|'])
            || clean.chars().any(char::is_control)
            || clean.split('/').count() > 128
            || clean.split('/').any(|component| {
                component.is_empty()
                    || component == "."
                    || component == ".."
                    || component.ends_with(['.', ' '])
                    || reserved_device(component)
            })
        {
            return Err(FormatError::InvalidName);
        }
        // Conservative upper bound for each central record, including a ZIP64
        // size+offset extra. rawzip adds no comments here.
        let new_bytes = self
            .name_budget
            .checked_add(clean.len() as u64 + 80)
            .ok_or(FormatError::LimitExceeded("writer central bytes"))?;
        if self.written_entries >= self.limits.max_entries
            || new_bytes > self.limits.max_central_directory_bytes
        {
            return Err(FormatError::LimitExceeded(
                "writer entries or central bytes",
            ));
        }
        let mut length = 0;
        for component in clean.split('/') {
            length += component.len();
            let spelling = &clean[..length];
            let final_component = length == clean.len();
            let key: String = spelling.nfc().flat_map(char::to_lowercase).nfc().collect();
            let kind = if !final_component {
                NameKind::ImplicitDirectory
            } else if directory {
                NameKind::ExplicitDirectory
            } else {
                NameKind::File
            };
            if let Some(existing) = self.names.get_mut(&key) {
                if existing.spelling != spelling || existing.kind == NameKind::File {
                    return Err(FormatError::DuplicateName);
                }
                if final_component {
                    if existing.kind == NameKind::ImplicitDirectory
                        && kind == NameKind::ExplicitDirectory
                    {
                        existing.kind = kind;
                    } else {
                        return Err(FormatError::DuplicateName);
                    }
                }
            } else {
                // Bound the auxiliary conflict index independently from the
                // eventual central directory. Paths with many different long
                // prefixes cannot multiply memory without hitting this budget.
                let next = self
                    .name_index_budget
                    .checked_add((key.len() + spelling.len()) as u64 + 64)
                    .ok_or(FormatError::LimitExceeded("writer name index"))?;
                if next
                    > self
                        .limits
                        .max_central_directory_bytes
                        .saturating_mul(2)
                        .max(1024)
                {
                    return Err(FormatError::LimitExceeded("writer name index"));
                }
                self.names
                    .try_reserve(1)
                    .map_err(|_| FormatError::LimitExceeded("writer name allocation"))?;
                self.names.insert(
                    key,
                    NameRecord {
                        spelling: spelling.to_owned(),
                        kind,
                    },
                );
                self.name_index_budget = next;
            }
            length += 1;
        }
        self.written_entries += 1;
        self.name_budget = new_bytes;
        Ok(if directory {
            format!("{clean}/")
        } else {
            clean.to_owned()
        })
    }

    pub fn add_directory(&mut self, name: &str) -> Result<(), FormatError> {
        if self.failed {
            return Err(FormatError::WriterFailed);
        }
        let result = (|| {
            let name = self.reserve_name(name, true)?;
            self.inner
                .new_dir(name.as_str())
                .unix_permissions(0o40755)
                .create()?;
            Ok(())
        })();
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    pub fn add_entry(
        &mut self,
        name: &str,
        method: WriteMethod,
        input: &mut dyn Read,
        control: &dyn Fn(u64) -> bool,
    ) -> Result<u64, FormatError> {
        if self.failed {
            return Err(FormatError::WriterFailed);
        }
        let result = (|| {
            let name = self.reserve_name(name, false)?;
            let compression_method = match method {
                WriteMethod::Store => CompressionMethod::STORE,
                WriteMethod::Deflate
                | WriteMethod::DeflateFast
                | WriteMethod::DeflateBalancedLarge
                | WriteMethod::DeflateFastExperimental => CompressionMethod::DEFLATE,
            };
            // The writer is sequential; reuse its bounded transfer buffer
            // across entries rather than allocating it for every small file.
            if self.transfer_buffer.is_empty() {
                self.transfer_buffer.resize(CHUNK, 0);
            }
            let (mut entry, config) = self
                .inner
                .new_file(name.as_str())
                .compression_method(compression_method)
                .unix_permissions(0o100644)
                .start()?;
            match method {
                WriteMethod::Store => {
                    let mut writer = config.wrap(&mut entry);
                    let size = transfer(input, &mut writer, control, &mut self.transfer_buffer)?;
                    let (_, descriptor) = writer.finish()?;
                    entry.finish(descriptor)?;
                    Ok(size)
                }
                WriteMethod::DeflateBalancedLarge | WriteMethod::DeflateFastExperimental => {
                    let encoder = if method == WriteMethod::DeflateFastExperimental {
                        sirocco_writer::Encoder::new_fast_experimental(&mut entry, control)?
                    } else {
                        sirocco_writer::Encoder::new(&mut entry, control)?
                    };
                    let mut writer = config.wrap(encoder);
                    let size = transfer(input, &mut writer, control, &mut self.transfer_buffer)?;
                    let (encoder, descriptor) = writer.finish()?;
                    encoder.finish()?;
                    entry.finish(descriptor)?;
                    Ok(size)
                }
                WriteMethod::Deflate | WriteMethod::DeflateFast => {
                    #[cfg(not(feature = "experimental-zlib-writer"))]
                    let encoder = DeflateEncoder::new(
                        &mut entry,
                        if method == WriteMethod::DeflateFast {
                            Compression::fast()
                        } else {
                            Compression::default()
                        },
                    );
                    #[cfg(feature = "experimental-zlib-writer")]
                    let encoder = zlib_writer::Encoder::new(
                        &mut entry,
                        if method == WriteMethod::DeflateFast {
                            1
                        } else {
                            6
                        },
                    );
                    let mut writer = config.wrap(encoder);
                    let size = transfer(input, &mut writer, control, &mut self.transfer_buffer)?;
                    let (encoder, descriptor) = writer.finish()?;
                    encoder.finish()?;
                    entry.finish(descriptor)?;
                    Ok(size)
                }
            }
        })();
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    pub fn finish(self) -> Result<W, FormatError> {
        if self.failed {
            return Err(FormatError::WriterFailed);
        }
        let mut output = self.inner.finish()?;
        output.flush()?;
        Ok(output)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum NameKind {
    ImplicitDirectory,
    ExplicitDirectory,
    File,
}
struct NameRecord {
    spelling: String,
    kind: NameKind,
}

fn reserved_device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(['.', ' '])
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].into_iter().any(|p| {
        stem.strip_prefix(p).is_some_and(|d| {
            matches!(
                d,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

fn transfer(
    input: &mut dyn Read,
    output: &mut dyn Write,
    control: &dyn Fn(u64) -> bool,
    buf: &mut [u8],
) -> Result<u64, FormatError> {
    let mut total = 0u64;
    loop {
        if !control(0) {
            return Err(FormatError::Cancelled);
        }
        let n = read_retry(input, buf)?;
        if n == 0 {
            return Ok(total);
        }
        total = total
            .checked_add(n as u64)
            .ok_or(FormatError::LimitExceeded("writer size"))?;
        if !control(n as u64) {
            return Err(FormatError::Cancelled);
        }
        output.write_all(&buf[..n])?;
    }
}

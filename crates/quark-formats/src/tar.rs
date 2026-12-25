//! Bounded ordinary USTAR, PAX and GNU TAR. No path extraction or unpacking.
//! The adapter does not claim per-file content checksums: TAR has header checksums.
use super::{open_regular_input, EntryId, FileReader, ReaderAt, Stamp};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const RECORD: usize = 512;
const CHUNK: usize = 64 * 1024;
// USTAR has 11 octal size digits; PAX/GNU may represent larger sizes.
const MAX_USTAR_FILE: u64 = (1 << 33) - 1;
const MAX_FILE: u64 = 64 * 1024 * 1024 * 1024;
const MAX_HEADERS: usize = MAX_ENTRIES * 2;
mod extensions;
use extensions::{Dialect, Overrides, MAX_EXTENSION, MAX_PATH};
const MAX_TOTAL: u64 = 256 * 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 1_000_000;
const MAX_METADATA: usize = 128 * 1024 * 1024;
const MAX_END_PADDING: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Integrity {
    /// A full structural read, not a file-data checksum.
    StructureOnly,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryType {
    Regular,
    Directory,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TarEntry {
    pub id: EntryId,
    pub raw_name: Vec<u8>,
    pub size: u64,
    pub kind: EntryType,
    pub integrity: Integrity,
    offset: u64,
}
#[derive(Debug)]
pub struct TarArchive {
    path: PathBuf,
    handle: File,
    reader: FileReader,
    stamp: Stamp,
    entries: Vec<TarEntry>,
    #[cfg(windows)]
    identity: same_file::Handle,
}
fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
fn check(control: &dyn Fn(u64) -> bool, n: u64) -> io::Result<()> {
    if control(n) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "operation cancelled",
        ))
    }
}
fn octal(bytes: &[u8]) -> io::Result<u64> {
    let mut digits = bytes.iter().copied().skip_while(|&b| b == b' ');
    let mut value = 0u64;
    let mut saw_digit = false;
    while let Some(b) = digits.next() {
        match b {
            b'0'..=b'7' => {
                saw_digit = true;
                value = value
                    .checked_mul(8)
                    .and_then(|n| n.checked_add(u64::from(b - b'0')))
                    .ok_or_else(|| invalid("TAR numeral overflow"))?;
            }
            0 | b' ' if saw_digit && digits.all(|n| n == 0 || n == b' ') => return Ok(value),
            _ => return Err(invalid("unsupported TAR numeral")),
        }
    }
    Err(invalid("unterminated or empty TAR numeral"))
}
fn field(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())]
}
fn padded(size: u64) -> io::Result<u64> {
    size.checked_add(511)
        .map(|x| x & !511)
        .ok_or_else(|| invalid("TAR size overflow"))
}
fn header_dialect(header: &[u8; RECORD]) -> io::Result<Dialect> {
    let dialect = match &header[257..265] {
        b"ustar\x0000" => Dialect::Posix,
        b"ustar  \0" => Dialect::Gnu,
        _ => return Err(invalid("unsupported TAR header dialect")),
    };
    let sum: u64 = header
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            if (148..156).contains(&i) {
                32
            } else {
                u64::from(b)
            }
        })
        .sum();
    if octal(&header[148..156])? != sum {
        return Err(invalid("TAR header checksum mismatch"));
    }
    Ok(dialect)
}
fn number(bytes: &[u8], dialect: Dialect) -> io::Result<u64> {
    // GNU positive base-256 representation. Negative sizes and out-of-range
    // values are not supported.
    if dialect == Dialect::Gnu && bytes.first() == Some(&0x80) {
        return bytes[1..].iter().try_fold(0u64, |n, &b| {
            n.checked_mul(256)
                .and_then(|n| n.checked_add(u64::from(b)))
                .ok_or_else(|| invalid("GNU TAR numeral overflow"))
        });
    }
    octal(bytes)
}
fn ordinary_size(
    header: &[u8; RECORD],
    dialect: Dialect,
    overrides: Option<u64>,
) -> io::Result<u64> {
    if let Some(size) = overrides {
        return Ok(size);
    }
    let size = number(&header[124..136], dialect)?;
    if dialect == Dialect::Posix && size > MAX_USTAR_FILE {
        return Err(invalid("USTAR size exceeds format"));
    }
    Ok(size)
}
fn header_entry(
    header: &[u8; RECORD],
    dialect: Dialect,
    id: EntryId,
    offset: u64,
    overrides: Option<&[u8]>,
    size_override: Option<u64>,
    metadata_mask: u8,
) -> io::Result<TarEntry> {
    let kind = match header[156] {
        0 | b'0' => EntryType::Regular,
        b'5' => EntryType::Directory,
        _ => {
            return Err(invalid(
                "unsupported TAR entry type; links, sparse and special files are not extracted",
            ))
        }
    };
    if header[157..257].iter().any(|&b| b != 0) {
        return Err(invalid("unexpected TAR link name"));
    }
    // GNU's regular header has separate time fields in the area that POSIX
    // calls prefix; it is not a second filename component.
    number(&header[100..108], dialect)?;
    for (bytes, flag) in [
        (&header[108..116], extensions::UID),
        (&header[116..124], extensions::GID),
        (&header[136..148], extensions::MTIME),
    ] {
        if metadata_mask & flag == 0 {
            number(bytes, dialect)?;
        }
    }
    let size = ordinary_size(header, dialect, size_override)?;
    if size > MAX_FILE || (kind == EntryType::Directory && size != 0) {
        return Err(invalid("TAR entry size exceeds policy"));
    }
    let raw_name = if let Some(name) = overrides {
        let mut raw = Vec::new();
        raw.try_reserve_exact(name.len())
            .map_err(|_| invalid("TAR name allocation"))?;
        raw.extend_from_slice(name);
        raw
    } else {
        let name = field(&header[..100]);
        let prefix = if dialect == Dialect::Posix {
            field(&header[345..500])
        } else {
            &[]
        };
        if header[name.len()..100].iter().any(|&b| b != 0)
            || (dialect == Dialect::Posix
                && header[345 + prefix.len()..500].iter().any(|&b| b != 0))
        {
            return Err(invalid("unexpected data after TAR name"));
        }
        if name.is_empty() {
            return Err(invalid("empty TAR name"));
        }
        let mut raw = Vec::new();
        if !prefix.is_empty() {
            raw.extend_from_slice(prefix);
            raw.push(b'/');
        }
        raw.extend_from_slice(name);
        raw
    };
    if raw_name.is_empty() || raw_name.len() > MAX_PATH {
        return Err(invalid("TAR name exceeds policy"));
    }
    if dialect == Dialect::Gnu && std::str::from_utf8(&raw_name).is_err() {
        return Err(invalid("GNU TAR name is not UTF-8"));
    }
    Ok(TarEntry {
        id,
        raw_name,
        size,
        kind,
        integrity: Integrity::StructureOnly,
        offset,
    })
}
fn check_extent<R: ReaderAt + ?Sized>(
    reader: &R,
    offset: u64,
    size: u64,
    source_len: u64,
) -> io::Result<u64> {
    let next = offset
        .checked_add(padded(size)?)
        .ok_or_else(|| invalid("TAR extent overflow"))?;
    if next > source_len {
        return Err(invalid("truncated TAR data"));
    }
    let padding = (padded(size)? - size) as usize;
    if padding != 0 {
        let mut tail = [0u8; RECORD];
        reader.read_exact_at(&mut tail[..padding], offset + size)?;
        if tail[..padding].iter().any(|&b| b != 0) {
            return Err(invalid("nonzero TAR entry padding"));
        }
    }
    Ok(next)
}
// Shared scanner for held plain TAR and immutable decoded compound TAR.
// It is intentionally the exact prior validation loop, not a second parser.
fn scan_tar<R: ReaderAt + ?Sized>(
    reader: &R,
    source_len: u64,
    control: &dyn Fn(u64) -> bool,
) -> io::Result<Vec<TarEntry>> {
    let mut entries = Vec::new();
    let mut total = 0u64;
    let mut metadata = 0usize;
    let mut cursor = 0u64;
    let mut headers = 0usize;
    let mut global = Overrides::default();
    let mut local = Overrides::default();
    let mut pending_local = false;
    let mut longname: Option<Vec<u8>> = None;
    loop {
        check(control, 0)?;
        let mut header = [0u8; RECORD];
        reader.read_exact_at(&mut header, cursor)?;
        check(control, 0)?;
        let offset = cursor
            .checked_add(RECORD as u64)
            .ok_or_else(|| invalid("TAR offset overflow"))?;
        if header.iter().all(|&b| b == 0) {
            if pending_local || longname.is_some() {
                return Err(invalid("orphan TAR extension header"));
            }
            // Require complete two-record end marker, then only zero padding.
            reader.read_exact_at(&mut header, offset)?;
            if header.iter().any(|&b| b != 0) {
                return Err(invalid("incomplete TAR end marker"));
            }
            let mut tail = offset
                .checked_add(RECORD as u64)
                .ok_or_else(|| invalid("TAR offset overflow"))?;
            if source_len.saturating_sub(tail) > MAX_END_PADDING {
                return Err(invalid("TAR end padding exceeds policy"));
            }
            if source_len % RECORD as u64 != 0 {
                return Err(invalid("partial TAR record"));
            }
            let mut buf = [0u8; CHUNK];
            while tail < source_len {
                check(control, 0)?;
                let n = (source_len - tail).min(CHUNK as u64) as usize;
                reader.read_exact_at(&mut buf[..n], tail)?;
                if buf[..n].iter().any(|&b| b != 0) {
                    return Err(invalid("unexpected TAR tail data"));
                }
                tail += n as u64;
            }
            break;
        }
        headers += 1;
        if headers > MAX_HEADERS {
            return Err(invalid("TAR header count limit"));
        }
        let dialect = header_dialect(&header)?;
        match header[156] {
            b'x' | b'g' | b'L' | b'K' => {
                if header[156] == b'K' {
                    return Err(invalid("GNU TAR long links are not supported"));
                }
                let pax = matches!(header[156], b'x' | b'g');
                if (pax && dialect != Dialect::Posix) || (!pax && dialect != Dialect::Gnu) {
                    return Err(invalid("TAR extension dialect mismatch"));
                }
                if longname.is_some() || (pending_local && header[156] != b'x') {
                    return Err(invalid("ambiguous TAR extension sequence"));
                }
                let size = ordinary_size(&header, dialect, None)?;
                if size == 0 || size > MAX_EXTENSION as u64 {
                    return Err(invalid("TAR extension size exceeds policy"));
                }
                metadata = metadata
                    .checked_add(size as usize)
                    .ok_or_else(|| invalid("TAR extension metadata overflow"))?;
                let allocation = entries
                    .capacity()
                    .checked_mul(std::mem::size_of::<TarEntry>())
                    .and_then(|n| n.checked_add(metadata))
                    .ok_or_else(|| invalid("TAR metadata allocation overflow"))?;
                if allocation > MAX_METADATA {
                    return Err(invalid("TAR extension metadata budget"));
                }
                cursor = check_extent(reader, offset, size, source_len)?;
                let mut bytes = [0u8; MAX_EXTENSION];
                reader.read_exact_at(&mut bytes[..size as usize], offset)?;
                check(control, 0)?;
                match header[156] {
                    b'g' => extensions::parse_pax(&bytes[..size as usize], &mut global, control)?,
                    b'x' => {
                        extensions::parse_pax(&bytes[..size as usize], &mut local, control)?;
                        pending_local = true;
                    }
                    b'L' => longname = Some(extensions::parse_longname(&bytes[..size as usize])?),
                    _ => return Err(invalid("unsupported TAR extension")),
                }
                continue;
            }
            _ => {}
        }
        if entries.len() >= MAX_ENTRIES {
            return Err(invalid("TAR entry limit"));
        }
        if (longname.is_some() && dialect != Dialect::Gnu)
            || (dialect == Dialect::Gnu && (global.path().is_some() || global.size().is_some()))
        {
            return Err(invalid("ambiguous GNU/PAX TAR extension sequence"));
        }
        if pending_local && dialect != Dialect::Posix {
            return Err(invalid("PAX header must precede POSIX member"));
        }
        let name = longname.as_deref().or(local.path()).or(global.path());
        let size = local.size().or(global.size());
        let entry = header_entry(
            &header,
            dialect,
            EntryId(entries.len() as u64),
            offset,
            name,
            size,
            if dialect == Dialect::Posix {
                local.metadata_mask() | global.metadata_mask()
            } else {
                0
            },
        )?;
        pending_local = false;
        local = Overrides::default();
        longname = None;
        metadata = metadata
            .checked_add(entry.raw_name.capacity())
            .ok_or_else(|| invalid("TAR metadata overflow"))?;
        if metadata > MAX_METADATA {
            return Err(invalid("TAR metadata budget"));
        }
        total = total
            .checked_add(entry.size)
            .ok_or_else(|| invalid("TAR size overflow"))?;
        if total > MAX_TOTAL {
            return Err(invalid("TAR aggregate size budget"));
        }
        cursor = check_extent(reader, offset, entry.size, source_len)?;
        if entries.len() == entries.capacity() {
            let available = (MAX_METADATA - metadata) / std::mem::size_of::<TarEntry>();
            let current = entries.len();
            let target = current
                .saturating_mul(2)
                .max(4)
                .min(available)
                .min(MAX_ENTRIES);
            if target <= current {
                return Err(invalid("TAR metadata allocation budget"));
            }
            entries
                .try_reserve_exact(target - current)
                .map_err(|_| invalid("TAR metadata allocation"))?;
        }
        let allocation = entries
            .capacity()
            .checked_mul(std::mem::size_of::<TarEntry>())
            .and_then(|n| n.checked_add(metadata))
            .ok_or_else(|| invalid("TAR metadata allocation overflow"))?;
        if allocation > MAX_METADATA {
            return Err(invalid("TAR metadata allocation budget"));
        }
        entries.push(entry);
    }
    Ok(entries)
}
fn stream_entry<R: ReaderAt + ?Sized>(
    reader: &R,
    entries: &[TarEntry],
    id: EntryId,
    out: &mut dyn Write,
    limit: u64,
    control: &dyn Fn(u64) -> bool,
) -> io::Result<u64> {
    let e = entries
        .get(usize::try_from(id.0).map_err(|_| invalid("unknown TAR entry"))?)
        .ok_or_else(|| invalid("unknown TAR entry"))?;
    let size = e.size.min(limit);
    let mut done = 0u64;
    let mut buf = [0u8; CHUNK];
    while done < size {
        check(control, 0)?;
        let n = (size - done).min(CHUNK as u64) as usize;
        reader.read_exact_at(&mut buf[..n], e.offset + done)?;
        check(control, n as u64)?;
        out.write_all(&buf[..n])?;
        done += n as u64;
    }
    check(control, 0)?;
    Ok(done)
}
impl TarArchive {
    pub fn open(path: &Path, control: &dyn Fn(u64) -> bool) -> io::Result<Self> {
        check(control, 0)?;
        let path = std::path::absolute(path)?;
        if !fs::metadata(&path)?.is_file() {
            return Err(invalid("TAR source is not a regular file"));
        }
        let handle = open_regular_input(&path).map_err(io::Error::other)?;
        let meta = handle.metadata()?;
        if !meta.is_file() {
            return Err(invalid("TAR source is not a regular file"));
        }
        let stamp = Stamp::from_meta(&meta);
        let reader = FileReader::from(handle.try_clone()?);
        #[cfg(windows)]
        let identity = same_file::Handle::from_file(handle.try_clone()?)?;
        let entries = scan_tar(&reader, stamp.len, control)?;
        let archive = Self {
            path,
            handle,
            reader,
            stamp,
            entries,
            #[cfg(windows)]
            identity,
        };
        archive.ensure_source_unchanged()?;
        Ok(archive)
    }
    pub fn entries(&self) -> &[TarEntry] {
        &self.entries
    }
    pub fn source_file(&self) -> &File {
        &self.handle
    }
    /// Recorded size of the held source; use within a source freshness check.
    pub fn source_size(&self) -> u64 {
        self.stamp.len
    }
    /// Modeled allocated heap capacities, not OS/allocator/transient overhead.
    pub fn retained_heap_bytes(&self) -> usize {
        self.path
            .capacity()
            .saturating_add(entry_heap_bytes(&self.entries, self.entries.capacity()))
    }
    pub fn ensure_source_unchanged(&self) -> io::Result<()> {
        let current = self.handle.metadata()?;
        #[cfg(not(windows))]
        let path = fs::metadata(&self.path)?;
        #[cfg(windows)]
        let path = {
            let h = open_regular_input(&self.path).map_err(io::Error::other)?;
            let m = h.metadata()?;
            if same_file::Handle::from_file(h)? != self.identity {
                return Err(invalid("TAR source identity changed"));
            }
            m
        };
        if !path.is_file()
            || Stamp::from_meta(&current) != self.stamp
            || Stamp::from_meta(&path) != self.stamp
        {
            return Err(invalid("TAR source changed; reopen archive"));
        }
        Ok(())
    }
    fn stream(
        &self,
        id: EntryId,
        out: &mut dyn Write,
        limit: u64,
        control: &dyn Fn(u64) -> bool,
    ) -> io::Result<u64> {
        self.ensure_source_unchanged()?;
        let done = stream_entry(&self.reader, &self.entries, id, out, limit, control)?;
        self.ensure_source_unchanged()?;
        Ok(done)
    }
    pub fn copy_entry(
        &self,
        id: EntryId,
        out: &mut dyn Write,
        control: &dyn Fn(u64) -> bool,
    ) -> io::Result<u64> {
        self.stream(id, out, u64::MAX, control)
    }
    pub fn preview_entry(
        &self,
        id: EntryId,
        max_bytes: usize,
        control: &dyn Fn(u64) -> bool,
    ) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.stream(id, &mut bytes, max_bytes.min(CHUNK) as u64, control)?;
        Ok(bytes)
    }
}

fn entry_heap_bytes(entries: &[TarEntry], capacity: usize) -> usize {
    entries.iter().fold(
        capacity.saturating_mul(std::mem::size_of::<TarEntry>()),
        |total, entry| total.saturating_add(entry.raw_name.capacity()),
    )
}

pub(crate) const MAX_COMPOUND_DECODED: usize = 128 * 1024 * 1024;
pub(crate) struct MemoryTar {
    bytes: Vec<u8>,
    entries: Vec<TarEntry>,
}
impl MemoryTar {
    pub(crate) fn from_decoded(bytes: Vec<u8>, control: &dyn Fn(u64) -> bool) -> io::Result<Self> {
        if bytes.len() > MAX_COMPOUND_DECODED || bytes.capacity() > MAX_COMPOUND_DECODED {
            return Err(invalid("compound TAR memory limit"));
        }
        let entries = scan_tar(&bytes, bytes.len() as u64, control)?;
        Ok(Self { bytes, entries })
    }
    pub(crate) fn entries(&self) -> &[TarEntry] {
        &self.entries
    }
    pub(crate) fn retained_heap_bytes(&self) -> usize {
        self.bytes
            .capacity()
            .saturating_add(entry_heap_bytes(&self.entries, self.entries.capacity()))
    }
    pub(crate) fn copy_entry(
        &self,
        id: EntryId,
        out: &mut dyn Write,
        control: &dyn Fn(u64) -> bool,
    ) -> io::Result<u64> {
        stream_entry(&self.bytes, &self.entries, id, out, u64::MAX, control)
    }
    pub(crate) fn preview_entry(
        &self,
        id: EntryId,
        max: usize,
        control: &dyn Fn(u64) -> bool,
    ) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        stream_entry(
            &self.bytes,
            &self.entries,
            id,
            &mut out,
            max.min(CHUNK) as u64,
            control,
        )?;
        Ok(out)
    }
}
/// Output handle only: destination planning, publication and source identity
/// remain the application/core's responsibility. A writer error is terminal.
pub struct TarWriter<W> {
    out: W,
    failed: bool,
    count: usize,
    total: u64,
    metadata: usize,
    pax: bool,
}
fn put_octal(dst: &mut [u8], value: u64) -> io::Result<()> {
    let value = format!("{value:o}");
    if value.len() >= dst.len() {
        return Err(invalid("TAR numeric field overflow"));
    }
    let last = dst.len() - 1;
    dst[..last].fill(b'0');
    dst[last - value.len()..last].copy_from_slice(value.as_bytes());
    dst[last] = 0;
    Ok(())
}
fn put_name(header: &mut [u8; RECORD], name: &str) -> io::Result<()> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.contains(&0) {
        return Err(invalid("invalid TAR name"));
    }
    if bytes.len() <= 100 {
        header[..bytes.len()].copy_from_slice(bytes);
        return Ok(());
    }
    let sep = bytes
        .iter()
        .enumerate()
        .rev()
        .find(|&(i, b)| *b == b'/' && i <= 155 && i + 1 < bytes.len() && bytes.len() - i - 1 <= 100)
        .map(|(i, _)| i)
        .ok_or_else(|| invalid("name exceeds ustar fields"))?;
    header[..bytes.len() - sep - 1].copy_from_slice(&bytes[sep + 1..]);
    header[345..345 + sep].copy_from_slice(&bytes[..sep]);
    Ok(())
}
fn write_header(name: &str, kind: u8, size: u64) -> io::Result<[u8; RECORD]> {
    let mut h = [0u8; RECORD];
    put_name(&mut h, name)?;
    put_octal(&mut h[100..108], if kind == b'5' { 0o755 } else { 0o644 })?;
    put_octal(&mut h[108..116], 0)?;
    put_octal(&mut h[116..124], 0)?;
    put_octal(&mut h[124..136], size)?;
    put_octal(&mut h[136..148], 0)?;
    h[148..156].fill(b' ');
    h[156] = kind;
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    let sum = h.iter().map(|&b| u64::from(b)).sum();
    put_octal(&mut h[148..155], sum)?;
    Ok(h)
}
impl<W: Write> TarWriter<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            failed: false,
            count: 0,
            total: 0,
            metadata: 0,
            pax: false,
        }
    }
    /// Explicit PAX writer; ordinary ASCII names retain base USTAR records.
    pub fn new_pax(out: W) -> Self {
        let mut writer = Self::new(out);
        writer.pax = true;
        writer
    }
    pub fn add(
        &mut self,
        name: &str,
        kind: EntryType,
        size: u64,
        input: &mut dyn Read,
        control: &dyn Fn(u64) -> bool,
    ) -> io::Result<()> {
        if self.failed {
            return Err(invalid("TAR writer already failed"));
        }
        self.failed = true;
        check(control, 0)?;
        let max_size = if self.pax { MAX_FILE } else { MAX_USTAR_FILE };
        if size > max_size || (kind == EntryType::Directory && size != 0) {
            return Err(invalid("TAR entry size exceeds policy"));
        }
        if self.count >= MAX_ENTRIES {
            return Err(invalid("TAR entry limit"));
        }
        let total = self
            .total
            .checked_add(size)
            .ok_or_else(|| invalid("TAR size overflow"))?;
        let metadata = self
            .metadata
            .checked_add(name.len() + std::mem::size_of::<TarEntry>())
            .ok_or_else(|| invalid("TAR metadata overflow"))?;
        if total > MAX_TOTAL || metadata > MAX_METADATA {
            return Err(invalid("TAR aggregate budget"));
        }
        if name.is_empty() || name.len() > MAX_PATH || name.as_bytes().contains(&0) {
            return Err(invalid("invalid TAR entry name"));
        }
        let kind_byte = if kind == EntryType::Directory {
            b'5'
        } else {
            b'0'
        };
        let mut payload = Vec::new();
        let mut fallback = None;
        if self.pax {
            let needs_path = !name.is_ascii() || put_name(&mut [0u8; RECORD], name).is_err();
            if needs_path {
                extensions::append_record(&mut payload, "path", name)?;
                fallback = Some(format!("PaxEntry-{}", self.count));
            }
            if size > MAX_USTAR_FILE {
                extensions::append_record(&mut payload, "size", &size.to_string())?;
            }
        }
        let stored_size = if size > MAX_USTAR_FILE { 0 } else { size };
        let h = write_header(fallback.as_deref().unwrap_or(name), kind_byte, stored_size)?;
        let metadata = metadata
            .checked_add(payload.len())
            .ok_or_else(|| invalid("TAR extension metadata overflow"))?;
        if metadata > MAX_METADATA {
            return Err(invalid("TAR extension metadata budget"));
        }
        if !payload.is_empty() {
            check(control, 0)?;
            let ext = write_header("PaxHeaders/entry", b'x', payload.len() as u64)?;
            self.out.write_all(&ext)?;
            self.out.write_all(&payload)?;
            self.out.write_all(
                &[0u8; RECORD][..(padded(payload.len() as u64)? - payload.len() as u64) as usize],
            )?;
        }
        self.out.write_all(&h)?;
        let mut remaining = size;
        let mut buf = [0u8; CHUNK];
        while remaining != 0 {
            check(control, 0)?;
            let n = remaining.min(CHUNK as u64) as usize;
            input.read_exact(&mut buf[..n])?;
            check(control, n as u64)?;
            self.out.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
        let mut extra = [0u8; 1];
        if input.read(&mut extra)? != 0 {
            return Err(invalid("TAR input size changed"));
        }
        self.out
            .write_all(&[0u8; RECORD][..(padded(size)? - size) as usize])?;
        self.count += 1;
        self.total = total;
        self.metadata = metadata;
        self.failed = false;
        Ok(())
    }
    pub fn finish(mut self) -> io::Result<W> {
        if self.failed {
            return Err(invalid("TAR writer already failed"));
        }
        self.out.write_all(&[0u8; RECORD * 2])?;
        self.out.flush()?;
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordinary_roundtrip_and_cancel() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("sample.tar");
        let mut writer = TarWriter::new(File::create(&path).unwrap());
        writer
            .add(
                "folder/",
                EntryType::Directory,
                0,
                &mut io::empty(),
                &|_| true,
            )
            .unwrap();
        writer
            .add(
                "folder/file.txt",
                EntryType::Regular,
                5,
                &mut &b"hello"[..],
                &|_| true,
            )
            .unwrap();
        writer.finish().unwrap();
        let archive = TarArchive::open(&path, &|_| true).unwrap();
        assert_eq!(archive.entries().len(), 2);
        assert_eq!(archive.entries()[1].integrity, Integrity::StructureOnly);
        assert_eq!(
            archive.preview_entry(EntryId(1), 2, &|_| true).unwrap(),
            b"he"
        );
        let mut output = Vec::new();
        assert_eq!(
            archive
                .copy_entry(EntryId(1), &mut output, &|_| true)
                .unwrap(),
            5
        );
        assert_eq!(output, b"hello");
        assert!(TarArchive::open(&path, &|_| false).is_err());
        assert!(archive
            .copy_entry(EntryId(1), &mut io::sink(), &|_| false)
            .is_err());
    }
    #[test]
    fn ordinary_record_sizes_and_ustar_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records.tar");
        let prefix = "a".repeat(110);
        let names = [
            format!("{prefix}/café.txt"),
            "empty.txt".into(),
            "512.txt".into(),
            "513.txt".into(),
        ];
        let sizes = [511usize, 0, 512, 513];
        let mut writer = TarWriter::new(File::create(&path).unwrap());
        for (name, size) in names.iter().zip(sizes) {
            let contents = vec![b'a'; size];
            writer
                .add(
                    name,
                    EntryType::Regular,
                    size as u64,
                    &mut contents.as_slice(),
                    &|_| true,
                )
                .unwrap();
        }
        writer.finish().unwrap();
        let archive = TarArchive::open(&path, &|_| true).unwrap();
        assert_eq!(archive.entries().len(), sizes.len());
        for (i, entry) in archive.entries().iter().enumerate() {
            assert_eq!(entry.raw_name, names[i].as_bytes());
            assert_eq!(entry.size, sizes[i] as u64);
            let mut data = Vec::new();
            archive.copy_entry(entry.id, &mut data, &|_| true).unwrap();
            assert_eq!(data, vec![b'a'; sizes[i]]);
        }
    }
    #[test]
    fn ordinary_pax_writer_long_unicode_name() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("long.tar");
        let name = format!("{}/café.txt", "folder".repeat(30));
        let data = b"ordinary PAX test";
        let mut writer = TarWriter::new_pax(File::create(&path).unwrap());
        writer
            .add(
                &name,
                EntryType::Regular,
                data.len() as u64,
                &mut data.as_slice(),
                &|_| true,
            )
            .unwrap();
        writer.finish().unwrap();
        let archive = TarArchive::open(&path, &|_| true).unwrap();
        assert_eq!(archive.entries().len(), 1);
        assert_eq!(archive.entries()[0].raw_name, name.as_bytes());
        let mut restored = Vec::new();
        archive
            .copy_entry(EntryId(0), &mut restored, &|_| true)
            .unwrap();
        assert_eq!(restored, data);
    }

    #[test]
    fn ordinary_pax_global_and_local_override() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("global.tar");
        let mut f = File::create(&path).unwrap();
        fn record(file: &mut File, name: &str, kind: u8, contents: &[u8], header_size: u64) {
            file.write_all(&write_header(name, kind, header_size).unwrap())
                .unwrap();
            file.write_all(contents).unwrap();
            file.write_all(
                &[0u8; RECORD]
                    [..(padded(contents.len() as u64).unwrap() - contents.len() as u64) as usize],
            )
            .unwrap();
        }
        let mut global = Vec::new();
        extensions::append_record(&mut global, "size", "3").unwrap();
        extensions::append_record(&mut global, "mtime", "1700000000").unwrap();
        record(
            &mut f,
            "PaxHeaders/global",
            b'g',
            &global,
            global.len() as u64,
        );
        record(&mut f, "first.txt", b'0', b"one", 0);
        let mut local = Vec::new();
        extensions::append_record(&mut local, "path", "other/café.txt").unwrap();
        extensions::append_record(&mut local, "size", "6").unwrap();
        record(&mut f, "PaxHeaders/entry", b'x', &local, local.len() as u64);
        record(&mut f, "second.txt", b'0', b"second", 0);
        record(&mut f, "third.txt", b'0', b"end", 0);
        f.write_all(&[0; RECORD * 2]).unwrap();
        drop(f);
        let archive = TarArchive::open(&path, &|_| true).unwrap();
        let entries = archive.entries();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].size, 3);
        assert_eq!(entries[1].raw_name, "other/café.txt".as_bytes());
        assert_eq!(entries[1].size, 6);
        assert_eq!(entries[2].size, 3);
        assert_eq!(
            archive.preview_entry(EntryId(2), 8, &|_| true).unwrap(),
            b"end"
        );
    }
    #[test]
    fn ordinary_gnu_long_name_record() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("gnu.tar");
        let mut f = File::create(&path).unwrap();
        fn gnu_header(name: &str, kind: u8, size: u64) -> [u8; RECORD] {
            let mut h = write_header(name, kind, size).unwrap();
            h[257..265].copy_from_slice(b"ustar  \0");
            h[148..156].fill(b' ');
            let sum = h.iter().map(|&b| u64::from(b)).sum();
            put_octal(&mut h[148..155], sum).unwrap();
            h
        }
        let name = format!("{}/record.txt", "ordinary".repeat(30));
        let mut long = name.as_bytes().to_vec();
        long.push(0);
        f.write_all(&gnu_header("././@LongLink", b'L', long.len() as u64))
            .unwrap();
        f.write_all(&long).unwrap();
        f.write_all(
            &[0u8; RECORD][..(padded(long.len() as u64).unwrap() - long.len() as u64) as usize],
        )
        .unwrap();
        f.write_all(&gnu_header("regular.txt", b'0', 5)).unwrap();
        f.write_all(b"hello").unwrap();
        f.write_all(&[0u8; RECORD][..507]).unwrap();
        f.write_all(&[0; RECORD * 2]).unwrap();
        drop(f);
        let archive = TarArchive::open(&path, &|_| true).unwrap();
        assert_eq!(archive.entries().len(), 1);
        assert_eq!(archive.entries()[0].raw_name, name.as_bytes());
        assert_eq!(
            archive.preview_entry(EntryId(0), 64, &|_| true).unwrap(),
            b"hello"
        );
    }
    #[test]
    fn ordinary_global_pax_path_and_local_override() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("paths.tar");
        let mut f = File::create(&path).unwrap();
        fn record(file: &mut File, name: &str, kind: u8, contents: &[u8]) {
            file.write_all(&write_header(name, kind, contents.len() as u64).unwrap())
                .unwrap();
            file.write_all(contents).unwrap();
            file.write_all(
                &[0u8; RECORD]
                    [..(padded(contents.len() as u64).unwrap() - contents.len() as u64) as usize],
            )
            .unwrap();
        }
        let mut global = Vec::new();
        extensions::append_record(&mut global, "path", "global.txt").unwrap();
        record(&mut f, "PaxHeaders/global", b'g', &global);
        record(&mut f, "placeholder.txt", b'0', b"global payload");
        let mut local = Vec::new();
        extensions::append_record(&mut local, "path", "local.txt").unwrap();
        record(&mut f, "PaxHeaders/entry", b'x', &local);
        record(&mut f, "placeholder.txt", b'0', b"local payload");
        f.write_all(&[0; RECORD * 2]).unwrap();
        drop(f);
        let archive = TarArchive::open(&path, &|_| true).unwrap();
        assert_eq!(archive.entries().len(), 2);
        assert_eq!(archive.entries()[0].raw_name, b"global.txt");
        assert_eq!(archive.entries()[1].raw_name, b"local.txt");
        assert_eq!(
            archive.preview_entry(EntryId(0), 64, &|_| true).unwrap(),
            b"global payload"
        );
        assert_eq!(
            archive.preview_entry(EntryId(1), 64, &|_| true).unwrap(),
            b"local payload"
        );
    }
    #[test]
    fn ordinary_ascii_pax_and_ustar_bytes_match() {
        let mut ustar = TarWriter::new(Vec::new());
        let mut pax = TarWriter::new_pax(Vec::new());
        for writer in [&mut ustar, &mut pax] {
            writer
                .add(
                    "folder/",
                    EntryType::Directory,
                    0,
                    &mut io::empty(),
                    &|_| true,
                )
                .unwrap();
            writer
                .add(
                    "folder/ordinary.txt",
                    EntryType::Regular,
                    5,
                    &mut &b"hello"[..],
                    &|_| true,
                )
                .unwrap();
        }
        assert_eq!(ustar.finish().unwrap(), pax.finish().unwrap());
    }
}

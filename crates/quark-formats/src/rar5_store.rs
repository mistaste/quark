//! Experimental RAR5 version-0 Store and bounded compressed member reader.
//! Ordinary single-volume non-solid regular files/directories only. Metadata
//! listing is header-only: compressed filters and CRC are verified on decode.
//! No output paths or general RAR support.
use super::{
    compressed::CompressedSource,
    rar5_decoder::{
        self, CheckedPackedRange, DecodeError, Limits as DecoderLimits, Profile, Rar5Error,
    },
    EntryId, FileReader, FormatError, ReaderAt, PREVIEW_MAX_BYTES,
};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

const SIGNATURE: &[u8; 8] = b"Rar!\x1a\x07\x01\x00";
const HEADER: usize = 2 * 1024 * 1024;
const METADATA: usize = 16 * 1024 * 1024;
const ENTRIES: usize = 100_000;
const NAME: usize = 4096;
const BLOCK: usize = 64 * 1024;
const MAX_FILE: u64 = 64 * 1024 * 1024 * 1024;
const MAX_TOTAL: u64 = 256 * 1024 * 1024 * 1024;
const MAX_DICTIONARY: usize = 32 * 1024 * 1024;
const MAX_PACKED_BLOCK: usize = (1 << 24) - 1;
const MAX_DECODER_RESERVATION: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryType {
    Regular,
    Directory,
}
#[derive(Debug, Eq, PartialEq)]
pub struct RarEntry {
    id: EntryId,
    raw_name: Vec<u8>,
    size: u64,
    kind: EntryType,
    crc32: Option<u32>,
    offset: u64,
    packed: u64,
    method: u8,
    dictionary: usize,
}
impl RarEntry {
    pub fn id(&self) -> EntryId {
        self.id
    }
    pub fn raw_name(&self) -> &[u8] {
        &self.raw_name
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn packed_size(&self) -> u64 {
        self.packed
    }
    pub fn method(&self) -> u8 {
        self.method
    }
    pub fn kind(&self) -> EntryType {
        self.kind
    }
    /// Present for every accepted regular member; directory has no payload.
    pub fn crc32(&self) -> Option<u32> {
        self.crc32
    }
}
pub struct Rar5StoreArchive {
    source: CompressedSource,
    reader: FileReader,
    entries: Vec<RarEntry>,
}
fn invalid(message: &'static str) -> FormatError {
    FormatError::Io(io::Error::new(io::ErrorKind::InvalidData, message))
}
fn poll(control: &dyn Fn(u64) -> bool, n: u64) -> Result<(), FormatError> {
    if control(n) {
        Ok(())
    } else {
        Err(FormatError::Cancelled)
    }
}
fn checked_end(start: u64, size: u64, limit: u64) -> Result<u64, FormatError> {
    start
        .checked_add(size)
        .filter(|&end| end <= limit)
        .ok_or_else(|| invalid("RAR5 extent exceeds source"))
}
fn vint(bytes: &mut &[u8]) -> Result<u64, FormatError> {
    let mut value = 0u64;
    for i in 0..10 {
        let b = take(bytes, 1)?[0];
        let part = u64::from(b & 0x7f);
        if i == 9 && part > 1 {
            return Err(invalid("RAR5 integer overflow"));
        }
        value |= part << (i * 7);
        if b & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(invalid("RAR5 unterminated integer"))
}
fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8], FormatError> {
    let (head, rest) = bytes
        .split_at_checked(n)
        .ok_or_else(|| invalid("RAR5 incomplete header field"))?;
    *bytes = rest;
    Ok(head)
}
fn u32_field(bytes: &mut &[u8]) -> Result<u32, FormatError> {
    Ok(u32::from_le_bytes(
        take(bytes, 4)?.try_into().expect("fixed field"),
    ))
}
fn end_fields(bytes: &[u8]) -> Result<(), FormatError> {
    if bytes.is_empty() {
        Ok(())
    } else {
        Err(invalid("RAR5 unrecognized header bytes"))
    }
}
fn header(
    reader: &FileReader,
    at: u64,
    source_len: u64,
    budget: &mut usize,
) -> Result<(Vec<u8>, u64), FormatError> {
    checked_end(at, 4, source_len)?;
    let mut expected = [0u8; 4];
    reader.read_exact_at(&mut expected, at)?;
    let mut encoded = [0u8; 3];
    let mut count = 0;
    while count < encoded.len() {
        let pos = checked_end(at, 4 + count as u64, source_len)?;
        checked_end(pos, 1, source_len)?;
        reader.read_exact_at(&mut encoded[count..count + 1], pos)?;
        count += 1;
        if encoded[count - 1] & 0x80 == 0 {
            break;
        }
    }
    let mut size_bytes = &encoded[..count];
    let size = usize::try_from(vint(&mut size_bytes)?).map_err(|_| invalid("RAR5 header size"))?;
    if size == 0 || size > HEADER {
        return Err(invalid("RAR5 header size exceeds policy"));
    }
    let body_at = checked_end(at, 4 + count as u64, source_len)?;
    let next = checked_end(body_at, size as u64, source_len)?;
    let charged = size
        .checked_add(4 + count)
        .ok_or_else(|| invalid("RAR5 metadata overflow"))?;
    *budget = budget
        .checked_add(charged)
        .filter(|&n| n <= METADATA)
        .ok_or_else(|| invalid("RAR5 metadata limit"))?;
    let mut body = Vec::new();
    body.try_reserve_exact(size)
        .map_err(|_| invalid("RAR5 header allocation"))?;
    body.resize(size, 0);
    reader.read_exact_at(&mut body, body_at)?;
    let mut crc = crc32fast::Hasher::new();
    crc.update(&encoded[..count]);
    crc.update(&body);
    if crc.finalize() != u32::from_le_bytes(expected) {
        return Err(invalid("RAR5 header checksum mismatch"));
    }
    Ok((body, next))
}
fn extra_records(mut extra: &[u8], main: bool) -> Result<(), FormatError> {
    let mut saw_record = false;
    while !extra.is_empty() {
        let n = usize::try_from(vint(&mut extra)?).map_err(|_| invalid("RAR5 extra size"))?;
        let mut record = take(&mut extra, n)?;
        // At most one explicitly understood, inert record.
        if saw_record {
            return Err(invalid("RAR5 multiple extra records unsupported"));
        }
        saw_record = true;
        match (main, vint(&mut record)?) {
            (true, 1) => {
                // A preallocated locator with only zero offsets means no service
                // record; still scan every header and reject any service block.
                let flags = vint(&mut record)?;
                if flags & !3 != 0 {
                    return Err(invalid("RAR5 locator flags unsupported"));
                }
                for bit in [1, 2] {
                    if flags & bit != 0 && vint(&mut record)? != 0 {
                        return Err(invalid("RAR5 service locator unsupported"));
                    }
                }
            }
            (false, 3) => {
                // Checked timestamp metadata only; no time restoration.
                let flags = vint(&mut record)?;
                if flags & !0x1f != 0 || flags & 0x0e == 0 {
                    return Err(invalid("RAR5 time flags unsupported"));
                }
                let unix = flags & 1 != 0;
                if !unix && flags & 0x10 != 0 {
                    return Err(invalid("RAR5 subsecond time flags unsupported"));
                }
                let times = (flags & 0x0e).count_ones() as usize;
                take(&mut record, times * if unix { 4 } else { 8 })?;
                if flags & 0x10 != 0 {
                    for _ in 0..times {
                        // RAR stores nanosecond precision in uint32. Reserved
                        // upper bits and invalid nanosecond values are refused.
                        if u32_field(&mut record)? >= 1_000_000_000 {
                            return Err(invalid("RAR5 time precision unsupported"));
                        }
                    }
                }
            }
            _ => return Err(invalid("RAR5 unsupported extra metadata")),
        }
        end_fields(record)?;
    }
    Ok(())
}
fn ordinary_compression(compression: u64) -> Result<(u8, usize), FormatError> {
    // Version 0 only; solid, later algorithms, extended dict fields and
    // methods 6/7 are not admitted. A Store dict field is never allocated.
    if compression & !0x3f80 != 0 {
        return Err(invalid("RAR5 non-v0/solid compression unsupported"));
    }
    let method = ((compression >> 7) & 7) as u8;
    if method > 5 {
        return Err(invalid("RAR5 unsupported compression method"));
    }
    let exponent = ((compression >> 10) & 15) as u32;
    if method == 0 {
        return Ok((0, 0));
    }
    if exponent > 8 {
        return Err(invalid("RAR5 compressed dictionary exceeds policy"));
    }
    let dictionary = (128usize * 1024) << exponent;
    debug_assert!(dictionary <= MAX_DICTIONARY);
    Ok((method, dictionary))
}
fn ordinary_attributes(host: u64, attrs: u64, directory: bool) -> Result<(), FormatError> {
    match host {
        0 => {
            // Only ordinary DOS/Windows file flags, never sparse/reparse/ADS.
            let allowed = 0x01 | 0x02 | 0x04 | 0x10 | 0x20 | 0x80;
            if attrs & !allowed != 0 || (attrs & 0x10 != 0) != directory {
                return Err(invalid("RAR5 unsupported Windows attributes"));
            }
        }
        1 => {
            let expected_type = if directory { 0o040000 } else { 0o100000 };
            if attrs & !0o177777 != 0 || attrs & 0o170000 != expected_type {
                return Err(invalid("RAR5 nonordinary Unix file type"));
            }
        }
        _ => return Err(invalid("RAR5 unsupported host OS")),
    }
    Ok(())
}
fn parse(
    reader: &FileReader,
    source_len: u64,
    control: &dyn Fn(u64) -> bool,
) -> Result<Vec<RarEntry>, FormatError> {
    let mut signature = [0u8; 8];
    reader.read_exact_at(&mut signature, 0)?;
    if &signature != SIGNATURE {
        return Err(invalid("only ordinary version-0 RAR5 archives supported"));
    }
    let mut entries = Vec::<RarEntry>::new();
    // Fixed capacity, no geometric growth after parsing names. The header
    // scratch has its own <=2 MiB cap; retained entries+names have a separate
    // <=16 MiB allocator-capacity gate.
    entries
        .try_reserve_exact(ENTRIES)
        .map_err(|_| invalid("RAR5 entry allocation"))?;
    let entry_capacity = entries
        .capacity()
        .checked_mul(std::mem::size_of::<RarEntry>())
        .filter(|&n| n <= METADATA)
        .ok_or_else(|| invalid("RAR5 entry allocation limit"))?;
    let mut at = 8;
    let mut metadata = 0usize;
    let mut name_capacity = 0usize;
    let mut total = 0u64;
    let mut started = false;
    loop {
        poll(control, 0)?;
        let (body, next) = header(reader, at, source_len, &mut metadata)?;
        let mut fields = body.as_slice();
        let kind = vint(&mut fields)?;
        let flags = vint(&mut fields)?;
        // Common 0x4 occurs on actual RARLAB main/end headers. It is
        // meaningful for skipping *unknown* update records only; we never
        // skip any block, and permit it solely on mandatory known main/end.
        if flags & !(if matches!(kind, 1 | 5) { 7 } else { 3 }) != 0 {
            return Err(invalid("RAR5 split/dependent/unknown block unsupported"));
        }
        let extra_len = if flags & 1 != 0 {
            usize::try_from(vint(&mut fields)?).map_err(|_| invalid("RAR5 extra length"))?
        } else {
            0
        };
        let data_len = if flags & 2 != 0 {
            vint(&mut fields)?
        } else {
            0
        };
        let split = fields
            .len()
            .checked_sub(extra_len)
            .ok_or_else(|| invalid("RAR5 extra length"))?;
        let (main_fields, extra) = fields.split_at(split);
        let mut fields = main_fields;
        let after_data = checked_end(next, data_len, source_len)?;
        match kind {
            1 if !started => {
                if flags & 2 != 0 || vint(&mut fields)? != 0 {
                    return Err(invalid("RAR5 unsupported main archive flags"));
                }
                end_fields(fields)?;
                extra_records(extra, true)?;
                started = true;
            }
            2 if started => {
                let file_flags = vint(&mut fields)?;
                if file_flags & !7 != 0 {
                    return Err(invalid("RAR5 unsupported file flags"));
                }
                let directory = file_flags & 1 != 0;
                let size = vint(&mut fields)?;
                if size > MAX_FILE
                    || data_len > MAX_FILE
                    || (directory && (size != 0 || data_len != 0))
                {
                    return Err(invalid("RAR5 payload size limit"));
                }
                let attrs = vint(&mut fields)?;
                if file_flags & 2 != 0 {
                    u32_field(&mut fields)?;
                }
                let crc32 = if file_flags & 4 != 0 {
                    Some(u32_field(&mut fields)?)
                } else {
                    None
                };
                if (!directory && crc32.is_none()) || (directory && crc32.is_some_and(|c| c != 0)) {
                    return Err(invalid(
                        "RAR5 missing regular checksum or nonempty directory checksum",
                    ));
                }
                let compression = vint(&mut fields)?;
                let (method, dictionary) = ordinary_compression(compression)?;
                let invalid_extent = if method == 0 {
                    size != data_len
                } else {
                    directory || data_len == 0
                };
                if invalid_extent {
                    return Err(invalid("RAR5 Store size or compressed extent mismatch"));
                }
                let host = vint(&mut fields)?;
                ordinary_attributes(host, attrs, directory)?;
                let name_len =
                    usize::try_from(vint(&mut fields)?).map_err(|_| invalid("RAR5 name size"))?;
                if name_len == 0 || name_len > NAME || entries.len() >= ENTRIES {
                    return Err(invalid("RAR5 name or entries limit"));
                }
                let name = take(&mut fields, name_len)?;
                let decoded =
                    std::str::from_utf8(name).map_err(|_| invalid("RAR5 non-UTF8 name"))?;
                if decoded
                    .chars()
                    .any(|c| matches!(c, '\0' | '\u{fffe}' | '\\'))
                {
                    return Err(invalid("RAR5 nonportable name"));
                }
                end_fields(fields)?;
                extra_records(extra, false)?;
                total = total
                    .checked_add(size)
                    .filter(|&n| n <= MAX_TOTAL)
                    .ok_or_else(|| invalid("RAR5 total payload limit"))?;
                entry_capacity
                    .checked_add(name_capacity)
                    .and_then(|n| n.checked_add(name_len))
                    .filter(|&n| n <= METADATA)
                    .ok_or_else(|| invalid("RAR5 metadata allocation limit"))?;
                let mut raw_name = Vec::new();
                raw_name
                    .try_reserve_exact(name_len)
                    .map_err(|_| invalid("RAR5 name allocation"))?;
                raw_name.extend_from_slice(name);
                name_capacity = name_capacity
                    .checked_add(raw_name.capacity())
                    .ok_or_else(|| invalid("RAR5 metadata allocation limit"))?;
                let allocated = entry_capacity
                    .checked_add(name_capacity)
                    .ok_or_else(|| invalid("RAR5 metadata allocation overflow"))?;
                if allocated > METADATA {
                    return Err(invalid("RAR5 metadata allocation limit"));
                }
                entries.push(RarEntry {
                    id: EntryId(entries.len() as u64),
                    raw_name,
                    size,
                    kind: if directory {
                        EntryType::Directory
                    } else {
                        EntryType::Regular
                    },
                    crc32,
                    offset: next,
                    packed: data_len,
                    method,
                    dictionary,
                });
            }
            5 if started => {
                if flags & !4 != 0 || vint(&mut fields)? != 0 || after_data != source_len {
                    return Err(invalid(
                        "RAR5 volume continuation or trailing data unsupported",
                    ));
                }
                end_fields(fields)?;
                poll(control, 0)?;
                return Ok(entries);
            }
            _ => return Err(invalid("RAR5 service/encrypted/unknown block unsupported")),
        }
        at = after_data;
    }
}
/// A bounded absolute positioned view of the same held file the parser
/// already admitted. No sequential file cursor, no pathname reopen for data.
struct PackedRange<'a> {
    archive: &'a Rar5StoreArchive,
    start: u64,
    len: u64,
    read: u64,
}
impl Read for PackedRange<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = (self.len - self.read).min(out.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        let pos = self
            .start
            .checked_add(self.read)
            .ok_or_else(|| io::Error::other("RAR5 packed offset overflow"))?;
        self.archive.reader.read_exact_at(&mut out[..n], pos)?;
        self.read += n as u64;
        Ok(n)
    }
}
impl CheckedPackedRange for PackedRange<'_> {
    fn packed_len(&self) -> u64 {
        self.len
    }
    fn ensure_source_unchanged(&self) -> io::Result<()> {
        self.archive
            .ensure_source_unchanged()
            .map_err(io::Error::other)
    }
}
fn decoder_error(e: Rar5Error) -> FormatError {
    match e {
        Rar5Error::Cancelled => FormatError::Cancelled,
        Rar5Error::Source(_) => FormatError::SourceChanged,
        Rar5Error::Io(e) | Rar5Error::Primitive(DecodeError::Io(e)) => FormatError::Io(e),
        Rar5Error::UnsupportedFilter => invalid("RAR5 compressed filters unsupported"),
        Rar5Error::UnsupportedProfile => invalid("RAR5 compressed profile unsupported"),
        Rar5Error::Crc => invalid("RAR5 decoded CRC32 mismatch"),
        Rar5Error::Size => invalid("RAR5 decoded size mismatch"),
        Rar5Error::Terminal => invalid("RAR5 packed terminal or size mismatch"),
        Rar5Error::Limit
        | Rar5Error::Allocation
        | Rar5Error::Primitive(DecodeError::Limit | DecodeError::Allocation) => {
            invalid("RAR5 compressed decode limit")
        }
        Rar5Error::Header | Rar5Error::Table | Rar5Error::Token | Rar5Error::Primitive(_) => {
            invalid("RAR5 compressed data rejected")
        }
    }
}
/// Experimental alias for the expanded reader; Store remains its existing
/// branch and API. No global dispatch or format advertisement.
pub type Rar5Archive = Rar5StoreArchive;

impl Rar5StoreArchive {
    pub fn open(path: &Path, control: &dyn Fn(u64) -> bool) -> Result<Self, FormatError> {
        let source = CompressedSource::open(path, &|| control(0))?;
        let reader = FileReader::from(source.source_file().try_clone()?);
        source.ensure_source_unchanged()?;
        let parsed = parse(&reader, source.compressed_len(), control);
        source.ensure_source_unchanged()?;
        poll(control, 0)?;
        Ok(Self {
            source,
            reader,
            entries: parsed?,
        })
    }
    pub fn source_path(&self) -> &Path {
        self.source.path()
    }
    pub fn source_file(&self) -> &File {
        self.source.source_file()
    }
    pub fn source_size(&self) -> u64 {
        self.source.compressed_len()
    }
    /// Owned heap capacities only; the inline archive and transient decoder
    /// reservations are accounted separately. No decoded payload retained.
    pub fn retained_heap_bytes(&self) -> usize {
        self.source
            .retained_heap_bytes()
            .saturating_add(
                self.entries
                    .capacity()
                    .saturating_mul(std::mem::size_of::<RarEntry>()),
            )
            .saturating_add(self.entries.iter().fold(0usize, |sum, entry| {
                sum.saturating_add(entry.raw_name.capacity())
            }))
    }
    pub fn ensure_source_unchanged(&self) -> Result<(), FormatError> {
        self.source.ensure_source_unchanged()
    }
    /// Headers only; no regular payload checksum is claimed by listing.
    pub fn with_entries<T>(
        &self,
        visit: impl FnOnce(&[RarEntry]) -> Result<T, FormatError>,
    ) -> Result<T, FormatError> {
        self.ensure_source_unchanged()?;
        let result = visit(&self.entries);
        self.ensure_source_unchanged()?;
        result
    }
    /// Entire member streamed, exact size and CRC. No path publication; a
    /// receiver must discard any staged partial output if this returns error.
    pub fn copy_entry(
        &self,
        id: EntryId,
        output: &mut dyn Write,
        control: &dyn Fn(u64) -> bool,
    ) -> Result<u64, FormatError> {
        self.ensure_source_unchanged()?;
        let result = (|| {
            poll(control, 0)?;
            let entry = usize::try_from(id.0)
                .ok()
                .and_then(|n| self.entries.get(n))
                .ok_or_else(|| invalid("unknown RAR5 entry"))?;
            if entry.method != 0 {
                // Profile comes only from the admitted checked header. No caller
                // provided packed position, method, length or checksum.
                checked_end(entry.offset, entry.packed, self.source.compressed_len())?;
                let mut source = PackedRange {
                    archive: self,
                    start: entry.offset,
                    len: entry.packed,
                    read: 0,
                };
                let profile = Profile {
                    algorithm: 0,
                    method: entry.method,
                    dictionary: entry.dictionary,
                    packed: entry.packed,
                    unpacked: entry.size,
                    crc32: entry.crc32,
                    has_blake2sp: false,
                    solid: false,
                    encrypted: false,
                    split_volume: false,
                };
                let limits = DecoderLimits {
                    packed: MAX_FILE,
                    output: MAX_FILE,
                    block: MAX_PACKED_BLOCK,
                    reservation: MAX_DECODER_RESERVATION,
                };
                let (_, verified) =
                    rar5_decoder::decode(&mut source, profile, limits, output, control)
                        .map_err(decoder_error)?;
                if source.read != entry.packed
                    || verified.packed_bytes != entry.packed
                    || verified.output_bytes != entry.size
                    || Some(verified.crc32) != entry.crc32
                    || !verified.last_block
                {
                    return Err(invalid("RAR5 compressed receipt mismatch"));
                }
                return Ok(verified.output_bytes);
            }
            let mut buffer = [0u8; BLOCK];
            let mut crc = crc32fast::Hasher::new();
            let mut read = 0u64;
            while read < entry.size {
                poll(control, 0)?;
                let n = (entry.size - read).min(BLOCK as u64) as usize;
                self.reader
                    .read_exact_at(&mut buffer[..n], entry.offset + read)?;
                poll(control, n as u64)?;
                crc.update(&buffer[..n]);
                output.write_all(&buffer[..n])?;
                read += n as u64;
            }
            let actual = crc.finalize();
            if let Some(expected) = entry.crc32 {
                if actual != expected {
                    return Err(FormatError::CrcMismatch { expected, actual });
                }
            }
            poll(control, 0)?;
            Ok(read)
        })();
        self.ensure_source_unchanged()?;
        result
    }
    /// Return a bounded prefix only after verifying the complete member.
    pub fn preview_entry(
        &self,
        id: EntryId,
        max: usize,
        control: &dyn Fn(u64) -> bool,
    ) -> Result<Vec<u8>, FormatError> {
        struct Prefix {
            bytes: Vec<u8>,
            cap: usize,
        }
        impl Write for Prefix {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let n = bytes.len().min(self.cap - self.bytes.len());
                self.bytes.extend_from_slice(&bytes[..n]);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut prefix = Prefix {
            bytes: Vec::new(),
            cap: max.min(PREVIEW_MAX_BYTES),
        };
        prefix
            .bytes
            .try_reserve_exact(prefix.cap)
            .map_err(|_| invalid("RAR5 preview allocation"))?;
        self.copy_entry(id, &mut prefix, control)?;
        Ok(prefix.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    // Ordinary, independently readable spec-defined fixture only. No native
    // interoperability claim until external fixture tests on both hosts.
    fn integer(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let b = (value & 0x7f) as u8;
            value >>= 7;
            out.push(if value == 0 { b } else { b | 0x80 });
            if value == 0 {
                break;
            }
        }
    }
    fn append_header(out: &mut Vec<u8>, body: &[u8], payload: &[u8]) {
        let mut header = Vec::new();
        integer(body.len() as u64, &mut header);
        header.extend_from_slice(body);
        out.extend_from_slice(&crc32fast::hash(&header).to_le_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(payload);
    }
    fn member(out: &mut Vec<u8>, name: &str, data: &[u8], directory: bool) {
        let mut h = Vec::new();
        for value in [2, if data.is_empty() { 0 } else { 2 }] {
            integer(value, &mut h);
        }
        if !data.is_empty() {
            integer(data.len() as u64, &mut h);
        }
        integer(if directory { 1 } else { 4 }, &mut h);
        integer(data.len() as u64, &mut h);
        integer(if directory { 0o040755 } else { 0o100644 }, &mut h);
        if !directory {
            h.extend_from_slice(&crc32fast::hash(data).to_le_bytes());
        }
        for value in [0, 1, name.len() as u64] {
            integer(value, &mut h);
        }
        h.extend_from_slice(name.as_bytes());
        append_header(out, &h, data);
    }
    fn archive() -> Vec<u8> {
        let mut bytes = SIGNATURE.to_vec();
        append_header(&mut bytes, &[1, 0, 0], &[]);
        member(&mut bytes, "folder", b"", true);
        member(&mut bytes, "folder/café.txt", b"ordinary payload", false);
        member(&mut bytes, "empty.txt", b"", false);
        append_header(&mut bytes, &[5, 0, 0], &[]);
        bytes
    }
    #[test]
    fn version_zero_store_dictionary_information() {
        assert!(ordinary_compression(0).is_ok());
        assert!(ordinary_compression(1 << 10).is_ok());
        assert!(ordinary_compression(15 << 10).is_ok());
        assert!(ordinary_compression(16 << 10).is_err());
    }
    #[test]
    fn version_zero_compressed_policy() {
        assert_eq!(ordinary_compression(0xc80).unwrap(), (1, 1024 * 1024));
        assert_eq!(
            ordinary_compression((8 << 10) | (5 << 7)).unwrap(),
            (5, MAX_DICTIONARY)
        );
        assert!(ordinary_compression((9 << 10) | (5 << 7)).is_err());
        assert!(ordinary_compression(1 | (1 << 7)).is_err());
        assert!(ordinary_compression(0x40 | (1 << 7)).is_err());
        assert!(ordinary_compression(6 << 7).is_err());
    }
    #[test]
    fn ordinary_store_names_sizes_crc_and_preview() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ordinary.rar");
        fs::write(&path, archive()).unwrap();
        let a = Rar5StoreArchive::open(&path, &|_| true).unwrap();
        a.with_entries(|entries| {
            assert_eq!(entries.len(), 3);
            assert_eq!(entries[0].kind(), EntryType::Directory);
            assert_eq!(entries[1].raw_name(), "folder/café.txt".as_bytes());
            assert_eq!(entries[1].size(), 16);
            assert_eq!(entries[2].crc32(), Some(0));
            Ok(())
        })
        .unwrap();
        let mut data = Vec::new();
        assert_eq!(a.copy_entry(EntryId(1), &mut data, &|_| true).unwrap(), 16);
        assert_eq!(data, b"ordinary payload");
        assert_eq!(
            a.preview_entry(EntryId(1), 8, &|_| true).unwrap(),
            b"ordinary"
        );
        assert_eq!(
            a.copy_entry(EntryId(2), &mut io::sink(), &|_| true)
                .unwrap(),
            0
        );
        assert_eq!(
            a.copy_entry(EntryId(0), &mut io::sink(), &|_| true)
                .unwrap(),
            0
        );
        assert!(a
            .copy_entry(EntryId(1), &mut io::sink(), &|n| n == 0)
            .is_err());
        assert!(Rar5StoreArchive::open(&path, &|_| false).is_err());
        a.ensure_source_unchanged().unwrap();
        assert_eq!(fs::read(&path).unwrap(), archive());
    }
    #[test]
    #[ignore = "requires the exact independently checked native synthetic RAR5 fixture packet"]
    fn native_compressed_accept_and_positive_cancel() {
        use std::cell::Cell;
        let root = std::path::PathBuf::from(std::env::var_os("QUARK_RAR5_FIXTURE_DIR").unwrap());
        let expected = fs::read(root.join("payload.bin")).unwrap();
        assert_eq!(expected.len(), 4 * 1024 * 1024);
        for method in 1..=5 {
            let archive =
                Rar5Archive::open(&root.join(format!("method{method}.rar")), &|_| true).unwrap();
            let mut bytes = Vec::new();
            assert_eq!(
                archive
                    .copy_entry(EntryId(0), &mut bytes, &|_| true)
                    .unwrap(),
                expected.len() as u64
            );
            assert_eq!(bytes, expected);
            let offered = Cell::new(0u64);
            let mut cancelled = Vec::new();
            let result = archive.copy_entry(EntryId(0), &mut cancelled, &|n| {
                let before = offered.get();
                offered.set(before + n);
                n == 0 || before == 0
            });
            assert!(matches!(result, Err(FormatError::Cancelled)));
            assert_eq!(cancelled, expected[..BLOCK]);
            archive.ensure_source_unchanged().unwrap();
        }
    }
    #[test]
    fn incomplete_ordinary_file_is_not_accepted() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("partial.rar");
        let mut original = archive();
        original.pop();
        fs::write(&path, original).unwrap();
        assert!(Rar5StoreArchive::open(&path, &|_| true).is_err());
    }
}

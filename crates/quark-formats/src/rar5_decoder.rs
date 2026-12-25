//! Experimental sequential, filter-free RAR5 v0 compressed-member decoder.
//! No path opens, filesystem publication, or automatic format admission.
//! The format constants and grammar are informed by rarchive 0.1.2 MIT
//! reference (see third-party-notices/rarchive-0.1.2.md). Independent bounded
//! implementation; no upstream unsafe match loop or archive API is reused.
//! Explicit experimental format integration; no general/default RAR support.

#[path = "rar5_primitives_v2.rs"]
mod primitives;

pub(crate) use primitives::DecodeError;
use primitives::{Bits, Huffman, Window, MAX_DICTIONARY, OUTPUT_CHUNK};
use std::{
    cell::RefCell,
    fmt,
    io::{self, Read, Write},
};

const MAIN: usize = 306;
const DIST: usize = 64; // RAR5 v0 only
const ALIGN: usize = 16;
const LENGTH: usize = 44;
const TABLE_CODES: usize = MAIN + DIST + ALIGN + LENGTH;
const MAX_BLOCK: usize = (1 << 24) - 1;
const TABLE_RESERVATION: usize = 256 * 1024; // conservative fixed logical state allowance

#[derive(Debug)]
pub enum Rar5Error {
    UnsupportedProfile,
    UnsupportedFilter,
    Limit,
    Allocation,
    Header,
    Table,
    Token,
    Terminal,
    Size,
    Crc,
    Cancelled,
    Source(io::Error),
    Io(io::Error),
    Primitive(DecodeError),
}
// Keep typed causes for isolated diagnostics without displaying file paths or
// raw I/O messages. The integration still maps a source guard failure to
// FormatError::SourceChanged; no change to error precedence or decoding.
impl fmt::Display for Rar5Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(cause) => write!(
                f,
                "RAR5 checked source validation failed ({:?})",
                cause.kind()
            ),
            Self::Io(cause) | Self::Primitive(DecodeError::Io(cause)) => {
                write!(f, "RAR5 I/O failed ({:?})", cause.kind())
            }
            Self::UnsupportedProfile => f.write_str("RAR5 profile unsupported"),
            Self::UnsupportedFilter => f.write_str("RAR5 filter unsupported"),
            Self::Limit | Self::Primitive(DecodeError::Limit) => f.write_str("RAR5 decode limit"),
            Self::Allocation | Self::Primitive(DecodeError::Allocation) => {
                f.write_str("RAR5 allocation failed")
            }
            Self::Header => f.write_str("RAR5 block header rejected"),
            Self::Table => f.write_str("RAR5 block table rejected"),
            Self::Token => f.write_str("RAR5 token rejected"),
            Self::Terminal => f.write_str("RAR5 packed terminal rejected"),
            Self::Size | Self::Primitive(DecodeError::OutputSize) => {
                f.write_str("RAR5 decoded size mismatch")
            }
            Self::Crc => f.write_str("RAR5 decoded CRC mismatch"),
            Self::Cancelled | Self::Primitive(DecodeError::Cancelled) => {
                f.write_str("RAR5 decode cancelled")
            }
            Self::Primitive(_) => f.write_str("RAR5 decoding primitive rejected"),
        }
    }
}
impl From<DecodeError> for Rar5Error {
    fn from(e: DecodeError) -> Self {
        match e {
            DecodeError::Cancelled => Self::Cancelled,
            other => Self::Primitive(other),
        }
    }
}
type Result<T> = std::result::Result<T, Rar5Error>;

/// A view tied by the caller to its checked held archive. A production
/// implementation must use Quark's actual positioned source+identity guard,
/// not reopen the archive pathname or manufacture success.
pub trait CheckedPackedRange: Read {
    fn packed_len(&self) -> u64;
    fn ensure_source_unchanged(&self) -> io::Result<()>;
}

#[derive(Clone, Copy)]
pub struct Profile {
    pub algorithm: u8,
    pub method: u8,
    pub dictionary: usize,
    pub packed: u64,
    pub unpacked: u64,
    pub crc32: Option<u32>,
    pub has_blake2sp: bool,
    pub solid: bool,
    pub encrypted: bool,
    pub split_volume: bool,
}
#[derive(Clone, Copy)]
pub struct Limits {
    pub packed: u64,
    pub output: u64,
    pub block: usize,
    pub reservation: usize,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Verified {
    pub packed_bytes: u64,
    pub output_bytes: u64,
    pub crc32: u32,
    pub last_block: bool,
}

struct Packed<'a, R: Read> {
    input: &'a mut R,
    remaining: u64,
}
impl<R: Read> Packed<'_, R> {
    fn read_exact_checked<C: FnMut(u64) -> bool>(
        &mut self,
        dst: &mut [u8],
        control: &RefCell<C>,
    ) -> Result<()> {
        if dst.len() as u64 > self.remaining {
            return Err(Rar5Error::Terminal);
        }
        let mut pos = 0;
        while pos < dst.len() {
            if !(control.borrow_mut())(0) {
                return Err(Rar5Error::Cancelled);
            }
            let end = (pos + OUTPUT_CHUNK).min(dst.len());
            let n = match self.input.read(&mut dst[pos..end]) {
                Ok(0) => return Err(Rar5Error::Terminal),
                Ok(n) if n <= end - pos => n,
                Ok(_) => return Err(Rar5Error::Terminal),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(Rar5Error::Io(e)),
            };
            pos += n;
            self.remaining -= n as u64;
        }
        Ok(())
    }
}

struct Header {
    last: bool,
    new_table: bool,
    valid_bits: usize,
}
fn block<R: Read, C: FnMut(u64) -> bool>(
    source: &mut Packed<'_, R>,
    payload: &mut Vec<u8>,
    limit: usize,
    control: &RefCell<C>,
) -> Result<Header> {
    let mut head = [0u8; 2];
    source.read_exact_checked(&mut head, control)?;
    let flags = head[0];
    let width = usize::from((flags >> 3) & 3) + 1;
    // Scope: RAR5 v0 block flags, no reserved-bit extension.
    if width > 3 || flags & 0x20 != 0 {
        return Err(Rar5Error::Header);
    }
    let mut len = [0u8; 3];
    source.read_exact_checked(&mut len[..width], control)?;
    let mut verified = flags ^ head[1];
    let mut size = 0usize;
    for (i, &byte) in len[..width].iter().enumerate() {
        verified ^= byte;
        size |= usize::from(byte) << (8 * i);
    }
    if verified != 0x5a {
        return Err(Rar5Error::Header);
    }
    if size > limit {
        return Err(Rar5Error::Limit);
    }
    if size as u64 > source.remaining {
        return Err(Rar5Error::Terminal);
    }
    let last = flags & 0x40 != 0;
    let new_table = flags & 0x80 != 0;
    if size == 0 && (!last || new_table) {
        return Err(Rar5Error::Header);
    }
    payload.clear();
    if payload.capacity() < size {
        return Err(Rar5Error::Limit);
    }
    payload.resize(size, 0);
    source.read_exact_checked(payload, control)?;
    let valid_bits = if size == 0 {
        0
    } else {
        (size - 1)
            .checked_mul(8)
            .and_then(|n| n.checked_add(usize::from(flags & 7) + 1))
            .ok_or(Rar5Error::Limit)?
    };
    Ok(Header {
        last,
        new_table,
        valid_bits,
    })
}

struct Tables {
    main: Huffman,
    dist: Huffman,
    align: Huffman,
    len: Huffman,
    coded_align: bool,
}

/// Parse the actual RAR5 v0 level alphabet and all four code-length tables.
/// Runs must fit exactly; an escaped range is never truncated to make a table.
fn tables(b: &mut Bits<'_>) -> Result<Tables> {
    let mut level = [0u8; 20];
    let mut pos = 0usize;
    while pos < level.len() {
        let x = b.read(4)? as u8;
        if x == 15 {
            let extra = b.read(4)? as usize;
            if extra > 0 {
                let end = pos.checked_add(extra + 2).ok_or(Rar5Error::Table)?;
                if end > level.len() {
                    return Err(Rar5Error::Table);
                }
                pos = end;
                continue;
            }
        }
        level[pos] = x;
        pos += 1;
    }
    let lengths = Huffman::new(&level)?;
    let mut lens = [0u8; TABLE_CODES];
    let mut i = 0usize;
    while i < lens.len() {
        let token = lengths.decode(b)?;
        match token {
            0..=15 => {
                lens[i] = token as u8;
                i += 1;
            }
            16..=19 => {
                let count = if token == 16 || token == 18 {
                    3 + b.read(3)? as usize
                } else {
                    11 + b.read(7)? as usize
                };
                let value = if token <= 17 {
                    *lens
                        .get(i.checked_sub(1).ok_or(Rar5Error::Table)?)
                        .ok_or(Rar5Error::Table)?
                } else {
                    0
                };
                let end = i.checked_add(count).ok_or(Rar5Error::Table)?;
                lens.get_mut(i..end).ok_or(Rar5Error::Table)?.fill(value);
                i = end;
            }
            _ => return Err(Rar5Error::Table),
        }
    }
    let align = &lens[MAIN + DIST..MAIN + DIST + ALIGN];
    Ok(Tables {
        main: Huffman::new(&lens[..MAIN])?,
        dist: Huffman::new(&lens[MAIN..MAIN + DIST])?,
        align: Huffman::new(align)?,
        len: Huffman::new(&lens[MAIN + DIST + ALIGN..])?,
        coded_align: align.iter().any(|&n| n != 0 && n != 4),
    })
}

fn length(slot: usize, bits: &mut Bits<'_>) -> Result<usize> {
    if slot >= LENGTH {
        return Err(Rar5Error::Token);
    }
    if slot < 8 {
        return Ok(slot + 2);
    }
    let extra = slot / 4 - 1;
    let base = (4 + slot % 4)
        .checked_shl(extra as u32)
        .ok_or(Rar5Error::Limit)?;
    Ok(base + 2 + bits.read(extra)? as usize)
}
fn wide(b: &mut Bits<'_>, count: usize) -> Result<u64> {
    if count <= 24 {
        return Ok(u64::from(b.read(count)?));
    }
    if count > 30 {
        return Err(Rar5Error::Token);
    }
    Ok((u64::from(b.read(count - 16)?) << 16) | u64::from(b.read(16)?))
}
fn distance(t: &Tables, b: &mut Bits<'_>) -> Result<usize> {
    let slot = usize::from(t.dist.decode(b)?);
    if slot >= DIST {
        return Err(Rar5Error::Token);
    }
    if slot < 4 {
        return Ok(slot + 1);
    }
    let extra = (slot - 2) / 2;
    let base = ((2 + slot as u64 % 2) << extra) + 1;
    let suffix = if extra >= 4 && t.coded_align {
        let hi = wide(b, extra - 4)?;
        let lo = u64::from(t.align.decode(b)?);
        if lo >= 16 {
            return Err(Rar5Error::Token);
        }
        (hi << 4) | lo
    } else {
        wide(b, extra)?
    };
    usize::try_from(base + suffix).map_err(|_| Rar5Error::Limit)
}

struct Repeats {
    recent: [usize; 4],
    last_len: usize,
}
impl Repeats {
    fn new() -> Self {
        Self {
            recent: [0; 4],
            last_len: 0,
        }
    }
    fn fresh(&mut self, d: usize, n: usize) {
        self.recent.rotate_right(1);
        self.recent[0] = d;
        self.last_len = n;
    }
    fn old(&mut self, index: usize, n: usize) -> Result<usize> {
        let d = *self.recent.get(index).ok_or(Rar5Error::Token)?;
        if d == 0 {
            return Err(Rar5Error::Token);
        }
        self.recent[..=index].rotate_right(1);
        self.last_len = n;
        Ok(d)
    }
}

fn tokens<W: Write, C: FnMut(u64) -> bool>(
    tables: &Tables,
    b: &mut Bits<'_>,
    w: &mut Window<W, C>,
    repeats: &mut Repeats,
) -> Result<()> {
    while b.remaining() != 0 {
        let t = usize::from(tables.main.decode(b)?);
        match t {
            0..=255 => w.literals(&[t as u8])?,
            256 => return Err(Rar5Error::UnsupportedFilter),
            257 => {
                if repeats.last_len == 0 || repeats.recent[0] == 0 {
                    return Err(Rar5Error::Token);
                }
                w.repeat(repeats.recent[0], repeats.last_len)?;
            }
            258..=261 => {
                let n = length(usize::from(tables.len.decode(b)?), b)?;
                let d = repeats.old(t - 258, n)?;
                w.repeat(d, n)?;
            }
            262..=305 => {
                let mut n = length(t - 262, b)?;
                let d = distance(tables, b)?;
                n += (d > 256) as usize + (d > 8192) as usize + (d > 262144) as usize;
                w.repeat(d, n)?;
                repeats.fresh(d, n);
            }
            _ => return Err(Rar5Error::Token),
        }
    }
    Ok(())
}

struct Checksum<W> {
    output: W,
    crc: crc32fast::Hasher,
    n: u64,
}
impl<W: Write> Write for Checksum<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.output.write(data)?;
        if n > data.len() {
            return Err(io::Error::other("invalid sink count"));
        }
        self.n = self
            .n
            .checked_add(n as u64)
            .ok_or_else(|| io::Error::other("output count overflow"))?;
        self.crc.update(&data[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

/// Produce strict bounded member output only into caller-owned disposable
/// staging. On any error the caller discards staging. The actual filesystem
/// transaction/provenance/identity authority belongs to Quark, not this codec.
/// No successful result is returned without exact CRC/packed/logical size,
/// actual last block, and source guard before/after. No BLAKE-only or
/// multi-checksum archive is accepted until BLAKE2sp support is independently
/// implemented; no recorded checksum is silently ignored.
pub fn decode<R: CheckedPackedRange, W: Write, C: FnMut(u64) -> bool>(
    source: &mut R,
    profile: Profile,
    limits: Limits,
    output: W,
    control: C,
) -> Result<(W, Verified)> {
    if profile.algorithm != 0
        || !(1..=5).contains(&profile.method)
        || profile.solid
        || profile.encrypted
        || profile.split_volume
        || profile.has_blake2sp
        || profile.crc32.is_none()
    {
        return Err(Rar5Error::UnsupportedProfile);
    }
    if limits.block == 0
        || limits.block > MAX_BLOCK
        || profile.dictionary < 128 * 1024
        || !profile.dictionary.is_power_of_two()
        || profile.dictionary > MAX_DICTIONARY
        || profile.packed > limits.packed
        || profile.unpacked > limits.output
        || source.packed_len() != profile.packed
    {
        return Err(Rar5Error::Limit);
    }
    let packed_usize =
        usize::try_from(profile.packed.min(limits.block as u64)).map_err(|_| Rar5Error::Limit)?;
    let reservation = profile
        .dictionary
        .checked_add(packed_usize)
        .and_then(|x| x.checked_add(OUTPUT_CHUNK))
        .and_then(|x| x.checked_add(TABLE_RESERVATION))
        .ok_or(Rar5Error::Limit)?;
    if reservation > limits.reservation {
        return Err(Rar5Error::Limit);
    }
    source
        .ensure_source_unchanged()
        .map_err(Rar5Error::Source)?;
    let result = (|| {
        let control = RefCell::new(control);
        // Cancel after the pre-source guard but before any codec allocation.
        if !(control.borrow_mut())(0) {
            return Err(Rar5Error::Cancelled);
        }
        let mut packed = Packed {
            input: &mut *source,
            remaining: profile.packed,
        };
        let checksum = Checksum {
            output,
            crc: crc32fast::Hasher::new(),
            n: 0,
        };
        let mut window = Window::new(
            profile.dictionary,
            profile.unpacked,
            limits.output,
            checksum,
            |n| (control.borrow_mut())(n),
        )?;
        let mut current: Option<Tables> = None;
        let mut repeats = Repeats::new();
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(packed_usize)
            .map_err(|_| Rar5Error::Allocation)?;
        loop {
            // Missing terminal is an error even if the logical count happens
            // to match. A declared last block cannot leave packed data unseen.
            if packed.remaining == 0 {
                return Err(Rar5Error::Terminal);
            }
            let header = block(&mut packed, &mut payload, limits.block, &control)?;
            let mut bits = Bits::new(&payload, header.valid_bits)?;
            if header.new_table {
                current = Some(tables(&mut bits)?);
            }
            if bits.remaining() != 0 {
                let t = current.as_ref().ok_or(Rar5Error::Table)?;
                tokens(t, &mut bits, &mut window, &mut repeats)?;
            }
            if bits.remaining() != 0 {
                return Err(Rar5Error::Terminal);
            }
            if header.last {
                if packed.remaining != 0 {
                    return Err(Rar5Error::Terminal);
                }
                break;
            }
        }
        let checksum = window.finish()?;
        let crc = checksum.crc.finalize();
        if checksum.n != profile.unpacked {
            return Err(Rar5Error::Size);
        }
        if Some(crc) != profile.crc32 {
            return Err(Rar5Error::Crc);
        }
        let mut sink = checksum.output;
        sink.flush().map_err(Rar5Error::Io)?;
        if !(control.borrow_mut())(0) {
            return Err(Rar5Error::Cancelled);
        }
        Ok((
            sink,
            Verified {
                packed_bytes: profile.packed,
                output_bytes: checksum.n,
                crc32: crc,
                last_block: true,
            },
        ))
    })();
    // Same order as Quark checked copies: source observation can override a
    // prior decode error, never convert an error to success.
    source
        .ensure_source_unchanged()
        .map_err(Rar5Error::Source)?;
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn source_diagnostic_retains_kind_without_raw_path() {
        let cause = io::Error::new(io::ErrorKind::PermissionDenied, "synthetic private path");
        let display = Rar5Error::Source(cause).to_string();
        assert_eq!(
            display,
            "RAR5 checked source validation failed (PermissionDenied)"
        );
        assert!(!display.contains("synthetic private path"));
    }

    use super::*;
    use std::{cell::Cell, io::Cursor};
    struct Source {
        input: Cursor<Vec<u8>>,
        guard: Cell<u32>,
    }
    impl Read for Source {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.input.read(buf)
        }
    }
    impl CheckedPackedRange for Source {
        fn packed_len(&self) -> u64 {
            self.input.get_ref().len() as u64
        }
        fn ensure_source_unchanged(&self) -> io::Result<()> {
            self.guard.set(self.guard.get() + 1);
            Ok(())
        }
    }
    // Ordinary deterministic codec fixture; independent canonical bit writer.
    struct Builder {
        bytes: Vec<u8>,
        bits: usize,
    }
    impl Builder {
        fn new() -> Self {
            Self {
                bytes: Vec::new(),
                bits: 0,
            }
        }
        fn put(&mut self, value: u32, width: usize) {
            for i in (0..width).rev() {
                if self.bits % 8 == 0 {
                    self.bytes.push(0);
                }
                let byte = self.bytes.last_mut().unwrap();
                *byte |= (((value >> i) & 1) as u8) << (7 - self.bits % 8);
                self.bits += 1;
            }
        }
        fn framed(self, new_table: bool, last: bool) -> Vec<u8> {
            assert!(!self.bytes.is_empty());
            let flags = ((self.bits - 1) % 8) as u8
                | (if new_table { 0x80 } else { 0 })
                | (if last { 0x40 } else { 0 })
                | 8;
            let len = u16::try_from(self.bytes.len()).unwrap().to_le_bytes();
            let check = 0x5a ^ flags ^ len[0] ^ len[1];
            let mut v = vec![flags, check, len[0], len[1]];
            v.extend(self.bytes);
            v
        }
    }
    fn literal_match_fixture() -> Vec<u8> {
        let mut a = Builder::new();
        // Level alphabet: every one of 20 symbols has length5, so its
        // canonical code is exactly its ordinal. Build the real table sizes.
        for _ in 0..20 {
            a.put(5, 4);
        }
        for i in 0..TABLE_CODES {
            let value = if matches!(i, 65 | 66 | 67 | 257 | 258 | 263) {
                3
            } else if i == MAIN + 2 || i == MAIN + DIST + ALIGN {
                1
            } else {
                0
            };
            a.put(value, 5);
        }
        // A/B/C then new length3 distance3; ordinal codes in the main table.
        a.put(0, 3);
        a.put(1, 3);
        a.put(2, 3);
        a.put(5, 3);
        a.put(0, 1);
        // Second block inherits the exact previous tables and distance state.
        let mut out = a.framed(true, false);
        let mut b = Builder::new();
        b.put(3, 3); // last length/distance repeat
        b.put(4, 3);
        b.put(0, 1); // recent distance, length slot0 = 2
        out.extend(b.framed(false, true));
        out
    }
    fn profile(source: &Source, expected: &[u8]) -> Profile {
        Profile {
            algorithm: 0,
            method: 3,
            dictionary: 128 * 1024,
            packed: source.packed_len(),
            unpacked: expected.len() as u64,
            crc32: Some(crc32fast::hash(expected)),
            has_blake2sp: false,
            solid: false,
            encrypted: false,
            split_volume: false,
        }
    }
    fn limits() -> Limits {
        Limits {
            packed: 1 << 20,
            output: 1 << 20,
            block: 1 << 20,
            reservation: 2 << 20,
        }
    }

    #[test]
    fn tables_inherit_and_repeats_roundtrip_actual_tokens() {
        let data = literal_match_fixture();
        let n = data.len() as u64;
        let mut source = Source {
            input: Cursor::new(data),
            guard: Cell::new(0),
        };
        let expected = b"ABCABCABCAB";
        let p = profile(&source, expected);
        let (output, receipt) = decode(&mut source, p, limits(), Vec::new(), |_| true).unwrap();
        assert_eq!(output, expected);
        assert_eq!(receipt.packed_bytes, n);
        assert_eq!(receipt.output_bytes, 11);
        assert!(receipt.last_block);
        assert_eq!(source.guard.get(), 2);
        assert_eq!(source.input.position(), n);
    }
    #[test]
    fn actual_checksum_and_cancellation_gate() {
        let data = literal_match_fixture();
        let mut s = Source {
            input: Cursor::new(data.clone()),
            guard: Cell::new(0),
        };
        let mut p = profile(&s, b"ABCABCABCAB");
        p.crc32 = Some(0);
        assert!(matches!(
            decode(&mut s, p, limits(), Vec::new(), |_| true),
            Err(Rar5Error::Crc)
        ));
        assert_eq!(s.guard.get(), 2);
        let mut s = Source {
            input: Cursor::new(data),
            guard: Cell::new(0),
        };
        let p = profile(&s, b"ABCABCABCAB");
        assert!(matches!(
            decode(&mut s, p, limits(), Vec::new(), |_| false),
            Err(Rar5Error::Cancelled)
        ));
        assert_eq!(s.guard.get(), 2);
    }
    struct FlushFailure(Vec<u8>);
    impl Write for FlushFailure {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("test flush failure"))
        }
    }
    #[test]
    fn flush_failure_and_preallocated_cancel_are_fatal() {
        let data = literal_match_fixture();
        let mut s = Source {
            input: Cursor::new(data.clone()),
            guard: Cell::new(0),
        };
        let p = profile(&s, b"ABCABCABCAB");
        assert!(matches!(
            decode(&mut s, p, limits(), FlushFailure(Vec::new()), |_| true),
            Err(Rar5Error::Io(_))
        ));
        assert_eq!(s.guard.get(), 2);
        let mut s = Source {
            input: Cursor::new(data),
            guard: Cell::new(0),
        };
        let p = profile(&s, b"ABCABCABCAB");
        let mut polls = 0;
        assert!(matches!(
            decode(&mut s, p, limits(), Vec::new(), |n| {
                assert_eq!(n, 0);
                polls += 1;
                false
            }),
            Err(Rar5Error::Cancelled)
        ));
        assert_eq!(polls, 1);
        assert_eq!(s.input.position(), 0);
        assert_eq!(s.guard.get(), 2);
    }

    #[test]
    fn complete_logical_prefix_is_not_terminal_proof() {
        // The first ordinary block of the fixture yields ABCABC but is
        // explicitly nonterminal. The strict reader must not accept it as
        // an entire file even when its output size and CRC would match.
        let mut data = literal_match_fixture();
        let first = u16::from_le_bytes([data[2], data[3]]) as usize + 4;
        data.truncate(first);
        let mut s = Source {
            input: Cursor::new(data),
            guard: Cell::new(0),
        };
        let p = profile(&s, b"ABCABC");
        assert!(matches!(
            decode(&mut s, p, limits(), Vec::new(), |_| true),
            Err(Rar5Error::Terminal)
        ));
        assert_eq!(s.guard.get(), 2);
    }

    #[test]
    fn unsupported_profile_is_not_a_decode() {
        let mut s = Source {
            input: Cursor::new(literal_match_fixture()),
            guard: Cell::new(0),
        };
        let mut p = profile(&s, b"ABCABCABCAB");
        p.has_blake2sp = true;
        assert!(matches!(
            decode(&mut s, p, limits(), Vec::new(), |_| true),
            Err(Rar5Error::UnsupportedProfile)
        ));
        assert_eq!(s.input.position(), 0);
    }
}

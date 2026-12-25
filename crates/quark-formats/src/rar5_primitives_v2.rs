//! Original, bounded decoding primitives for a future Quark RAR5 reader.
//!
//! These routines operate on already-admitted token/bit ranges. They do NOT
//! parse RAR headers, interpret the RAR5 token grammar, apply filters, verify
//! archive checksums, or establish compressed-stream termination. A caller must
//! implement and review those separately before accepting any archive.
//! Generic canonical Huffman and LZ history operations written independently;
//! Reference provenance and MIT notice: third-party-notices/rarchive-0.1.2.md.

use std::io::{self, Write};

const MAX_CODE_BITS: usize = 15;
const MAX_ALPHABET: usize = 306;
const FAST_BITS: usize = 10;
const FAST_SIZE: usize = 1 << FAST_BITS;
pub const MAX_DICTIONARY: usize = 32 * 1024 * 1024;
pub const OUTPUT_CHUNK: usize = 64 * 1024;
const MAX_MATCH: usize = 4100;

#[derive(Debug)]
pub enum DecodeError {
    Input,
    InvalidTree,
    InvalidCode,
    InvalidMatch,
    Limit,
    OutputSize,
    Cancelled,
    Poisoned,
    Allocation,
    Io(io::Error),
}
pub type DecodeResult<T> = Result<T, DecodeError>;

/// MSB-first bit slice with a caller-specified exact bit limit.
pub struct Bits<'a> {
    bytes: &'a [u8],
    bit_limit: usize,
    position: usize,
}
impl<'a> Bits<'a> {
    pub fn new(bytes: &'a [u8], bit_limit: usize) -> DecodeResult<Self> {
        if bit_limit > bytes.len().checked_mul(8).ok_or(DecodeError::Limit)? {
            return Err(DecodeError::Input);
        }
        Ok(Self {
            bytes,
            bit_limit,
            position: 0,
        })
    }

    pub fn remaining(&self) -> usize {
        self.bit_limit - self.position
    }

    #[cfg(test)]
    pub fn position(&self) -> usize {
        self.position
    }

    /// Never indexes a padded byte beyond the admitted bit range.
    pub fn peek(&self, n: usize) -> DecodeResult<u32> {
        if n > 24 || n > self.remaining() {
            return Err(DecodeError::Input);
        }
        let mut value = 0u32;
        let mut at = self.position;
        let mut left = n;
        while left != 0 {
            let shift = at % 8;
            let take = left.min(8 - shift);
            let byte = u32::from(*self.bytes.get(at / 8).ok_or(DecodeError::Input)?);
            let mask = (1u32 << take) - 1;
            value = (value << take) | ((byte >> (8 - shift - take)) & mask);
            at += take;
            left -= take;
        }
        Ok(value)
    }

    pub fn read(&mut self, n: usize) -> DecodeResult<u32> {
        let value = self.peek(n)?;
        self.position += n;
        Ok(value)
    }
}

#[derive(Clone, Copy)]
struct Quick {
    symbol: u16,
    bits: u8,
}
const EMPTY_QUICK: Quick = Quick { symbol: 0, bits: 0 };

/// Canonical Huffman table, fixed upper bound for RAR5's largest alphabet.
/// A sparse or empty table may exist, but absent codes never decode.
pub struct Huffman {
    count: [u16; MAX_CODE_BITS + 1],
    first_code: [u32; MAX_CODE_BITS + 1],
    first_symbol: [usize; MAX_CODE_BITS + 1],
    symbols: [u16; MAX_ALPHABET],
    quick: [Quick; FAST_SIZE],
}
impl Huffman {
    pub fn new(lengths: &[u8]) -> DecodeResult<Self> {
        if lengths.len() > MAX_ALPHABET {
            return Err(DecodeError::Limit);
        }
        let mut table = Self {
            count: [0; MAX_CODE_BITS + 1],
            first_code: [0; MAX_CODE_BITS + 1],
            first_symbol: [0; MAX_CODE_BITS + 1],
            symbols: [0; MAX_ALPHABET],
            quick: [EMPTY_QUICK; FAST_SIZE],
        };
        for &len in lengths {
            let len = usize::from(len);
            if len > MAX_CODE_BITS {
                return Err(DecodeError::InvalidTree);
            }
            if len != 0 {
                table.count[len] += 1;
            }
        }
        let mut code = 0u32;
        let mut index = 0usize;
        for len in 1..=MAX_CODE_BITS {
            code = (code + u32::from(table.count[len - 1])) << 1;
            if code + u32::from(table.count[len]) > (1u32 << len) {
                return Err(DecodeError::InvalidTree);
            }
            table.first_code[len] = code;
            table.first_symbol[len] = index;
            index += usize::from(table.count[len]);
        }
        let mut next = table.first_symbol;
        for (symbol, &len) in lengths.iter().enumerate() {
            let len = usize::from(len);
            if len == 0 {
                continue;
            }
            let i = next[len];
            *table.symbols.get_mut(i).ok_or(DecodeError::InvalidTree)? = symbol as u16;
            next[len] += 1;
            if len <= FAST_BITS {
                let canonical = table.first_code[len] + (i - table.first_symbol[len]) as u32;
                let start = (canonical as usize) << (FAST_BITS - len);
                let span = 1usize << (FAST_BITS - len);
                for q in table
                    .quick
                    .get_mut(start..start + span)
                    .ok_or(DecodeError::InvalidTree)?
                {
                    *q = Quick {
                        symbol: symbol as u16,
                        bits: len as u8,
                    };
                }
            }
        }
        Ok(table)
    }

    pub fn decode(&self, bits: &mut Bits<'_>) -> DecodeResult<u16> {
        if bits.remaining() >= FAST_BITS {
            let q = self.quick[bits.peek(FAST_BITS)? as usize];
            if q.bits != 0 {
                bits.read(usize::from(q.bits))?;
                return Ok(q.symbol);
            }
        }
        let mut code = 0u32;
        for len in 1..=MAX_CODE_BITS {
            code = (code << 1) | bits.read(1)?;
            let first = self.first_code[len];
            if let Some(delta) = code.checked_sub(first) {
                if delta < u32::from(self.count[len]) {
                    return self
                        .symbols
                        .get(self.first_symbol[len] + delta as usize)
                        .copied()
                        .ok_or(DecodeError::InvalidCode);
                }
            }
        }
        Err(DecodeError::InvalidCode)
    }
}

/// One non-solid LZ token stream. No shared dictionary or path authority.
/// The allocation request is dictionary + OUTPUT_CHUNK, both bounded. The
/// caller owns the staging output and must discard it on every error.
/// `control(0)` polls cancellation; positive length must be accepted before
/// the corresponding write. This deliberately does not assert RAR checksum
/// or EOS verification.
pub struct Window<W: Write, C: FnMut(u64) -> bool> {
    ring: Vec<u8>,
    pending: Vec<u8>,
    output: W,
    control: C,
    cursor: usize,
    produced: u64,
    expected: u64,
    poisoned: bool,
}
impl<W: Write, C: FnMut(u64) -> bool> Window<W, C> {
    pub fn new(
        dictionary: usize,
        expected: u64,
        output_limit: u64,
        output: W,
        control: C,
    ) -> DecodeResult<Self> {
        if dictionary == 0 || dictionary > MAX_DICTIONARY || expected > output_limit {
            return Err(DecodeError::Limit);
        }
        let mut ring = Vec::new();
        ring.try_reserve_exact(dictionary)
            .map_err(|_| DecodeError::Allocation)?;
        ring.resize(dictionary, 0);
        let mut pending = Vec::new();
        pending
            .try_reserve_exact(OUTPUT_CHUNK)
            .map_err(|_| DecodeError::Allocation)?;
        Ok(Self {
            ring,
            pending,
            output,
            control,
            cursor: 0,
            produced: 0,
            expected,
            poisoned: false,
        })
    }

    fn poll(&mut self) -> DecodeResult<()> {
        if self.poisoned {
            return Err(DecodeError::Poisoned);
        }
        if !(self.control)(0) {
            self.poisoned = true;
            return Err(DecodeError::Cancelled);
        }
        Ok(())
    }

    fn check_length(&mut self, n: usize) -> DecodeResult<()> {
        self.poll()?;
        if self
            .produced
            .checked_add(n as u64)
            .is_none_or(|x| x > self.expected)
        {
            self.poisoned = true;
            return Err(DecodeError::OutputSize);
        }
        Ok(())
    }

    fn flush_pending(&mut self) -> DecodeResult<()> {
        self.poll()?;
        if self.pending.is_empty() {
            return Ok(());
        }
        if !(self.control)(self.pending.len() as u64) {
            self.poisoned = true;
            return Err(DecodeError::Cancelled);
        }
        if let Err(e) = self.output.write_all(&self.pending) {
            self.poisoned = true;
            return Err(DecodeError::Io(e));
        }
        self.pending.clear();
        Ok(())
    }

    fn advance(&mut self, n: usize) -> DecodeResult<()> {
        self.pending
            .extend_from_slice(&self.ring[self.cursor..self.cursor + n]);
        self.cursor = (self.cursor + n) % self.ring.len();
        self.produced += n as u64;
        if self.pending.len() == OUTPUT_CHUNK {
            self.flush_pending()?;
        }
        Ok(())
    }

    pub fn literals(&mut self, mut bytes: &[u8]) -> DecodeResult<()> {
        self.check_length(bytes.len())?;
        while !bytes.is_empty() {
            self.poll()?;
            let n = bytes
                .len()
                .min(self.ring.len() - self.cursor)
                .min(OUTPUT_CHUNK - self.pending.len());
            self.ring[self.cursor..self.cursor + n].copy_from_slice(&bytes[..n]);
            self.advance(n)?;
            bytes = &bytes[n..];
        }
        Ok(())
    }

    /// Expands one ordinary RAR5 LZ match, including overlap and ring wrap.
    /// Each copy reads only history that has already been produced.
    pub fn repeat(&mut self, distance: usize, length: usize) -> DecodeResult<()> {
        self.check_length(length)?;
        if distance == 0
            || distance > self.ring.len()
            || distance as u64 > self.produced
            || !(2..=MAX_MATCH).contains(&length)
        {
            self.poisoned = true;
            return Err(DecodeError::InvalidMatch);
        }
        let mut left = length;
        while left > 0 {
            self.poll()?;
            let src = if self.cursor >= distance {
                self.cursor - distance
            } else {
                self.ring.len() - (distance - self.cursor)
            };
            let room = (self.ring.len() - self.cursor)
                .min(OUTPUT_CHUNK - self.pending.len())
                .min(left);
            let n = if distance == 1 {
                let value = self.ring[src];
                self.ring[self.cursor..self.cursor + room].fill(value);
                room
            } else {
                let n = room.min(distance).min(self.ring.len() - src);
                self.ring.copy_within(src..src + n, self.cursor);
                n
            };
            self.advance(n)?;
            left -= n;
        }
        Ok(())
    }

    /// Finishes the checked logical output, not the destination transaction.
    /// The owning codec must explicitly flush the returned sink and treat a
    /// flush error as fatal; Quark's staged durability/publication remains
    /// outside this primitive.
    pub fn finish(mut self) -> DecodeResult<W> {
        self.poll()?;
        if self.produced != self.expected {
            return Err(DecodeError::OutputSize);
        }
        self.flush_pending()?;
        self.poll()?;
        Ok(self.output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_short_and_exact_end() {
        // Canonical codes: 0, 10, 110, 111. Two repetitions (18 bits)
        // exercise both the quick table and the exact short-tail decoder.
        let table = Huffman::new(&[1, 2, 3, 3]).unwrap();
        let bytes = [0b01011011, 0b10101101, 0b11000000];
        let mut b = Bits::new(&bytes, 18).unwrap();
        for expected in [0, 1, 2, 3, 0, 1, 2, 3] {
            assert_eq!(table.decode(&mut b).unwrap(), expected);
        }
        assert_eq!(b.position(), 18);
        assert!(matches!(b.read(1), Err(DecodeError::Input)));
    }

    #[test]
    fn long_and_sparse_codes() {
        let table = Huffman::new(&[1, 11]).unwrap();
        // second symbol's canonical code is 10000000000.
        let mut b = Bits::new(&[0x80, 0], 11).unwrap();
        assert_eq!(table.decode(&mut b).unwrap(), 1);
        assert_eq!(b.remaining(), 0);
        assert!(matches!(
            Huffman::new(&[1, 1, 1]),
            Err(DecodeError::InvalidTree)
        ));
        assert!(matches!(Huffman::new(&[16]), Err(DecodeError::InvalidTree)));
        let mut short = Bits::new(&[0x80], 8).unwrap();
        assert!(matches!(table.decode(&mut short), Err(DecodeError::Input)));
    }

    #[test]
    fn overlapping_match_and_ring_wrap() {
        let mut w = Window::new(5, 15, 15, Vec::new(), |_| true).unwrap();
        w.literals(b"abc").unwrap();
        w.repeat(3, 9).unwrap();
        w.repeat(1, 3).unwrap();
        assert_eq!(w.finish().unwrap(), b"abcabcabcabcccc");
    }

    #[test]
    fn chunk_budget_and_cancellation() {
        let mut accepted = 0u64;
        let initial = vec![b'x'; OUTPUT_CHUNK + 1];
        let mut w = Window::new(
            64,
            initial.len() as u64,
            initial.len() as u64,
            Vec::new(),
            |n| {
                accepted += n;
                accepted <= OUTPUT_CHUNK as u64
            },
        )
        .unwrap();
        w.literals(&initial).unwrap();
        assert!(matches!(w.finish(), Err(DecodeError::Cancelled)));
        assert_eq!(accepted, initial.len() as u64);
    }

    #[test]
    fn distance_equals_dictionary_and_crosses_output_chunk() {
        let first: Vec<u8> = (0..16).collect();
        let expected: Vec<u8> = first
            .iter()
            .copied()
            .cycle()
            .take(OUTPUT_CHUNK + 16)
            .collect();
        let mut w = Window::new(
            16,
            expected.len() as u64,
            expected.len() as u64,
            Vec::new(),
            |_| true,
        )
        .unwrap();
        w.literals(&first).unwrap();
        for _ in 0..16 {
            w.repeat(16, 4096).unwrap();
        }
        assert_eq!(w.finish().unwrap(), expected);
    }

    #[test]
    fn empty_and_short_expected_output() {
        let w = Window::new(8, 0, 0, Vec::new(), |_| true).unwrap();
        assert!(w.finish().unwrap().is_empty());
        let mut w = Window::new(8, 2, 2, Vec::new(), |_| true).unwrap();
        w.literals(b"x").unwrap();
        assert!(matches!(w.finish(), Err(DecodeError::OutputSize)));
    }

    use std::{cell::RefCell, rc::Rc};
    struct ShortSink {
        written: Rc<RefCell<Vec<u8>>>,
        max: usize,
        fail_after: Option<usize>,
        zero: bool,
    }
    impl Write for ShortSink {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            let mut out = self.written.borrow_mut();
            if self.fail_after.is_some_and(|n| out.len() >= n) {
                return if self.zero {
                    Ok(0)
                } else {
                    Err(io::Error::other("test sink error"))
                };
            }
            let room = self.fail_after.map_or(usize::MAX, |n| n - out.len());
            let n = self.max.min(room).min(b.len());
            out.extend_from_slice(&b[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn short_writer_and_sticky_partial_failure() {
        let data = vec![b'z'; OUTPUT_CHUNK];
        let bytes = Rc::new(RefCell::new(Vec::new()));
        let sink = ShortSink {
            written: bytes.clone(),
            max: 7,
            fail_after: None,
            zero: false,
        };
        let mut w = Window::new(8, data.len() as u64, data.len() as u64, sink, |_| true).unwrap();
        w.literals(&data).unwrap();
        let mut sink = w.finish().unwrap();
        sink.flush().unwrap();
        assert_eq!(*bytes.borrow(), data);
        for zero in [true, false] {
            let bytes = Rc::new(RefCell::new(Vec::new()));
            let sink = ShortSink {
                written: bytes.clone(),
                max: 7,
                fail_after: Some(19),
                zero,
            };
            let mut w =
                Window::new(8, data.len() as u64, data.len() as u64, sink, |_| true).unwrap();
            assert!(matches!(w.literals(&data), Err(DecodeError::Io(_))));
            assert_eq!(*bytes.borrow(), vec![b'z'; 19]);
            assert!(matches!(w.literals(b"x"), Err(DecodeError::Poisoned)));
            assert!(matches!(w.finish(), Err(DecodeError::Poisoned)));
        }
    }

    #[test]
    fn cancel_after_one_accepted_chunk_is_sticky() {
        let data = vec![b'q'; OUTPUT_CHUNK * 2];
        let out = Rc::new(RefCell::new(Vec::new()));
        let sink = ShortSink {
            written: out.clone(),
            max: OUTPUT_CHUNK,
            fail_after: None,
            zero: false,
        };
        let mut granted = 0;
        let mut w = Window::new(64, data.len() as u64, data.len() as u64, sink, |n| {
            if n == 0 {
                return true;
            }
            if granted == 0 {
                granted += n;
                true
            } else {
                false
            }
        })
        .unwrap();
        assert!(matches!(w.literals(&data), Err(DecodeError::Cancelled)));
        assert_eq!(out.borrow().len(), OUTPUT_CHUNK);
        assert!(matches!(w.finish(), Err(DecodeError::Poisoned)));
        assert_eq!(granted, OUTPUT_CHUNK as u64);
    }

    #[test]
    fn maximum_alphabet_and_fifteen_bit_tail() {
        let table = Huffman::new(&[15; 306]).unwrap();
        let code = (305u16 << 1).to_be_bytes();
        let mut bits = Bits::new(&code, 15).unwrap();
        assert_eq!(table.decode(&mut bits).unwrap(), 305);
        assert_eq!(bits.remaining(), 0);
        let mut unused = Bits::new(&[0xff, 0xfe], 15).unwrap();
        assert!(matches!(
            table.decode(&mut unused),
            Err(DecodeError::InvalidCode)
        ));
        let mut short = Bits::new(&code, 14).unwrap();
        assert!(matches!(table.decode(&mut short), Err(DecodeError::Input)));
    }

    #[test]
    fn distance_and_length_fail_closed() {
        let mut w = Window::new(4, 6, 6, Vec::new(), |_| true).unwrap();
        w.literals(b"ab").unwrap();
        assert!(matches!(w.repeat(3, 2), Err(DecodeError::InvalidMatch)));
        assert!(matches!(w.literals(b"c"), Err(DecodeError::Poisoned)));
        let mut w = Window::new(4, 2, 2, Vec::new(), |_| true).unwrap();
        assert!(matches!(w.literals(b"abc"), Err(DecodeError::OutputSize)));
        assert!(matches!(
            Window::new(MAX_DICTIONARY + 1, 1, 1, Vec::new(), |_| true),
            Err(DecodeError::Limit)
        ));
    }
}

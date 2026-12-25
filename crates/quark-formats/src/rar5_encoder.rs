//! Experimental independent RAR5 algorithm-0 method-1 encoder.
//! This module owns only the ordinary compressed payload. Archive framing,
//! identity, no-overwrite and staging remain with the application writer.
//! Complete canonical Huffman tables re-emitted every block; fresh LZ matches inside 56 KiB
//! blocks; no filters, encryption, solid history, or proprietary code.
//! Format grammar is described by the independently reviewed Quark decoder
//! and the public RAR5 format references.
use std::io::{self, Read, Write};

// Keep the complete literal-dominated bit bound below the two-byte block
// payload-size ceiling. The former 64 KiB profile produced a compressed
// random member with 3-byte sizes that one native interoperability oracle
// rejected. RAR5 grammar permits 3-byte sizes; narrower blocks are a
// deliberately conservative encoding profile, not a decoder relaxation.
const BLOCK: usize = 56 * 1024;
const INDEX_SIZE: usize = 1 << 16;
const MAIN: usize = 306;
const DIST: usize = 64;
const ALIGN: usize = 16;
const LENGTH: usize = 44;
const MAX_MEMBER: u64 = 64 * 1024 * 1024 * 1024;
const MAX_BITS: usize = (BLOCK * 9) + 2048;
const NONE: u32 = u32::MAX;

fn invalid(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}
fn check(cancelled: &impl Fn() -> bool) -> io::Result<()> {
    if cancelled() {
        Err(io::Error::other("operation cancelled"))
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy, Default)]
struct Code {
    bits: u8,
    value: u16,
}

fn canonical<const N: usize>(lengths: &[u8; N]) -> [Code; N] {
    let mut count = [0u16; 16];
    for &len in lengths {
        if len != 0 {
            count[usize::from(len)] += 1;
        }
    }
    let mut next = [0u16; 16];
    for len in 1..16 {
        next[len] = (next[len - 1] + count[len - 1]) << 1;
    }
    let mut result = [Code::default(); N];
    for (index, &bits) in lengths.iter().enumerate() {
        if bits != 0 {
            let n = usize::from(bits);
            result[index] = Code {
                bits,
                value: next[n],
            };
            next[n] += 1;
        }
    }
    result
}

struct Tables {
    main: [Code; MAIN],
    dist: [Code; DIST],
    level: [Code; 20],
    level_lens: [u8; 20],
    lens: [u8; MAIN + DIST + ALIGN + LENGTH],
}

impl Tables {
    fn new() -> Self {
        let mut main = [9; MAIN];
        main[..206].fill(8); // 206*2 + 100 == 512
        let dist = [6; DIST];
        let align = [4; ALIGN];
        let mut length = [6; LENGTH];
        length[..20].fill(5); // 20*2 + 24 == 64
        let mut level_lens = [0u8; 20];
        level_lens[4] = 2;
        level_lens[5] = 2;
        level_lens[6] = 2;
        level_lens[8] = 3;
        level_lens[9] = 3;
        let mut lens = [0u8; MAIN + DIST + ALIGN + LENGTH];
        lens[..MAIN].copy_from_slice(&main);
        lens[MAIN..MAIN + DIST].copy_from_slice(&dist);
        lens[MAIN + DIST..MAIN + DIST + ALIGN].copy_from_slice(&align);
        lens[MAIN + DIST + ALIGN..].copy_from_slice(&length);
        Self {
            main: canonical(&main),
            dist: canonical(&dist),
            level: canonical(&level_lens),
            level_lens,
            lens,
        }
    }
    fn encode(&self, bits: &mut Bits) -> io::Result<()> {
        for &n in &self.level_lens {
            bits.push(u32::from(n), 4)?;
        }
        for &n in &self.lens {
            bits.code(self.level[usize::from(n)])?;
        }
        Ok(())
    }
}

struct Bits {
    out: Vec<u8>,
    partial: u32,
    used: usize,
    count: usize,
}
impl Bits {
    fn new() -> io::Result<Self> {
        let mut out = Vec::new();
        out.try_reserve_exact(MAX_BITS.div_ceil(8))
            .map_err(|_| io::Error::other("RAR output allocation"))?;
        Ok(Self {
            out,
            partial: 0,
            used: 0,
            count: 0,
        })
    }
    fn reset(&mut self) {
        self.out.clear();
        self.partial = 0;
        self.used = 0;
        self.count = 0;
    }
    fn push(&mut self, value: u32, n: usize) -> io::Result<()> {
        if n > 16 || value >= (1u32 << n) || self.count + n > MAX_BITS {
            return Err(invalid("RAR bit range"));
        }
        self.count += n;
        self.partial = (self.partial << n) | value;
        self.used += n;
        while self.used >= 8 {
            self.used -= 8;
            self.out.push((self.partial >> self.used) as u8);
        }
        self.partial &= (1u32 << self.used) - 1;
        Ok(())
    }
    fn code(&mut self, code: Code) -> io::Result<()> {
        if code.bits == 0 {
            return Err(invalid("RAR empty code"));
        }
        self.push(u32::from(code.value), usize::from(code.bits))
    }
    fn finish(&mut self, output: &mut impl Write, last: bool) -> io::Result<u64> {
        if self.count == 0 {
            return Err(invalid("RAR empty compressed block"));
        }
        if self.used != 0 {
            self.out.push((self.partial << (8 - self.used)) as u8);
        }
        let n = self.out.len();
        if n > usize::from(u16::MAX) {
            return Err(invalid("RAR conservative block payload limit"));
        }
        let width = if n <= 255 { 1 } else { 2 };
        let flags = ((self.count - 1) % 8) as u8
            | (((width - 1) as u8) << 3)
            | 0x80
            | (if last { 0x40 } else { 0 });
        let len = (n as u32).to_le_bytes();
        let checksum = len[..width]
            .iter()
            .fold(0x5a ^ flags, |check, &byte| check ^ byte);
        output.write_all(&[flags, checksum])?;
        output.write_all(&len[..width])?;
        output.write_all(&self.out)?;
        Ok((2 + width + n) as u64)
    }
}

fn length_code(length: usize) -> io::Result<(usize, usize, u32)> {
    if (2..10).contains(&length) {
        return Ok((length - 2, 0, 0));
    }
    for slot in 8..LENGTH {
        let width = slot / 4 - 1;
        let start = ((4 + slot % 4) << width) + 2;
        if (start..start + (1usize << width)).contains(&length) {
            return Ok((slot, width, (length - start) as u32));
        }
    }
    Err(invalid("RAR match length"))
}
fn distance_code(distance: usize) -> io::Result<(usize, usize, u32)> {
    if (1..5).contains(&distance) {
        return Ok((distance - 1, 0, 0));
    }
    // The local block index cannot yield a distance beyond the input block.
    for slot in 4..34 {
        let width = (slot - 2) / 2;
        let start = ((2 + slot % 2) << width) + 1;
        if (start..start + (1usize << width)).contains(&distance) {
            return Ok((slot, width, (distance - start) as u32));
        }
    }
    Err(invalid("RAR match distance"))
}
fn hash(bytes: &[u8], pos: usize) -> usize {
    let v = u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
    (v.wrapping_mul(0x9e37_79b1) >> 16) as usize
}
fn tokens(
    bytes: &[u8],
    index: &mut [u32],
    bits: &mut Bits,
    tables: &Tables,
    cancelled: &impl Fn() -> bool,
) -> io::Result<()> {
    index.fill(NONE);
    let mut pos = 0;
    let mut next_poll = 0;
    while pos < bytes.len() {
        if pos >= next_poll {
            check(cancelled)?;
            next_poll = pos + 1024;
        }
        let mut matched = 0;
        let mut distance = 0;
        if pos + 4 <= bytes.len() {
            let h = hash(bytes, pos);
            let prior = index[h];
            index[h] = pos as u32;
            if prior != NONE {
                let prior = prior as usize;
                let limit = (bytes.len() - pos).min(4097);
                if prior < pos && bytes[prior..prior + 4] == bytes[pos..pos + 4] {
                    matched = 4;
                    while matched < limit && bytes[pos + matched] == bytes[prior + matched] {
                        matched += 1;
                    }
                    distance = pos - prior;
                }
            }
        }
        if matched >= 4 {
            let adjustment = usize::from(distance > 256) + usize::from(distance > 8192);
            let (length_slot, length_bits, length_value) = length_code(matched - adjustment)?;
            let (distance_slot, distance_bits, distance_value) = distance_code(distance)?;
            bits.code(tables.main[262 + length_slot])?;
            bits.push(length_value, length_bits)?;
            bits.code(tables.dist[distance_slot])?;
            bits.push(distance_value, distance_bits)?;
            // Refresh only the tail; skipped positions are never required to
            // reconstruct bytes and never introduce out-of-range references.
            let tail = pos + matched - 1;
            if tail + 4 <= bytes.len() {
                index[hash(bytes, tail)] = tail as u32;
            }
            pos += matched;
        } else {
            bits.code(tables.main[usize::from(bytes[pos])])?;
            pos += 1;
        }
    }
    Ok(())
}
fn read_chunk(
    input: &mut impl Read,
    buf: &mut [u8],
    cancelled: &impl Fn() -> bool,
) -> io::Result<()> {
    let mut pos = 0;
    while pos < buf.len() {
        check(cancelled)?;
        match input.read(&mut buf[pos..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "RAR input shrank",
                ))
            }
            Ok(n) if n <= buf.len() - pos => pos += n,
            Ok(_) => return Err(invalid("RAR read count")),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct Encoded {
    pub packed: u64,
    pub crc32: u32,
}

/// Encode one nonempty member, exact known input length. On error the caller
/// must discard its unpublished staging; output may have been partly written.
/// Fixed bounded memory: input 56 KiB, index 256 KiB, bits <=64 KiB.
pub(crate) fn encode(
    input: &mut impl Read,
    size: u64,
    output: &mut impl Write,
    cancelled: &impl Fn() -> bool,
) -> io::Result<Encoded> {
    if size == 0 || size > MAX_MEMBER {
        return Err(invalid("RAR compression size"));
    }
    check(cancelled)?;
    let tables = Tables::new();
    let mut index = Vec::new();
    index
        .try_reserve_exact(INDEX_SIZE)
        .map_err(|_| io::Error::other("RAR index allocation"))?;
    index.resize(INDEX_SIZE, NONE);
    let mut buf = [0u8; BLOCK];
    let mut bits = Bits::new()?;
    let mut crc = crc32fast::Hasher::new();
    let mut remaining = size;
    let mut packed = 0u64;
    while remaining != 0 {
        let n = remaining.min(BLOCK as u64) as usize;
        read_chunk(input, &mut buf[..n], cancelled)?;
        crc.update(&buf[..n]);
        bits.reset();
        // Independent standalone block tables; avoid inter-block table reuse.
        tables.encode(&mut bits)?;
        tokens(&buf[..n], &mut index, &mut bits, &tables, cancelled)?;
        remaining -= n as u64;
        check(cancelled)?;
        packed = packed
            .checked_add(bits.finish(output, remaining == 0)?)
            .filter(|&n| n <= MAX_MEMBER)
            .ok_or_else(|| invalid("RAR packed size limit"))?;
    }
    let mut extra = [0u8; 1];
    loop {
        check(cancelled)?;
        match input.read(&mut extra) {
            Ok(0) => break,
            Ok(_) => return Err(invalid("RAR input grew")),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    check(cancelled)?;
    Ok(Encoded {
        packed,
        crc32: crc.finalize(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rar5_decoder::{self, CheckedPackedRange, Limits, Profile};
    use std::io::Cursor;
    struct Input(Cursor<Vec<u8>>);
    impl Read for Input {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            self.0.read(out)
        }
    }
    impl CheckedPackedRange for Input {
        fn packed_len(&self) -> u64 {
            self.0.get_ref().len() as u64
        }
        fn ensure_source_unchanged(&self) -> io::Result<()> {
            Ok(())
        }
    }
    fn roundtrip(bytes: &[u8]) -> usize {
        let mut packed = Vec::new();
        let mut source = bytes;
        let written = encode(&mut source, bytes.len() as u64, &mut packed, &|| false).unwrap();
        assert_eq!(written.packed, packed.len() as u64);
        assert_eq!(written.crc32, crc32fast::hash(bytes));
        let size = packed.len();
        let mut input = Input(Cursor::new(packed));
        let profile = Profile {
            algorithm: 0,
            method: 1,
            dictionary: 128 * 1024,
            packed: written.packed,
            unpacked: bytes.len() as u64,
            crc32: Some(written.crc32),
            has_blake2sp: false,
            solid: false,
            encrypted: false,
            split_volume: false,
        };
        let limits = Limits {
            packed: 1 << 20,
            output: 1 << 20,
            block: 1 << 20,
            reservation: 2 << 20,
        };
        let (out, receipt) =
            rar5_decoder::decode(&mut input, profile, limits, Vec::new(), |_| true).unwrap();
        assert_eq!(out, bytes);
        assert!(receipt.last_block);
        size
    }
    #[test]
    fn actual_literals_and_matches_roundtrip() {
        for bytes in [
            vec![1],
            (0..=255).collect(),
            vec![7; BLOCK - 1],
            vec![7; BLOCK],
            vec![9; BLOCK + 1],
            b"ordinary repeated text ".repeat(7000),
        ] {
            let packed = roundtrip(&bytes);
            if bytes.len() >= BLOCK - 1 {
                assert!(packed < bytes.len() / 3);
            }
        }
    }
    #[test]
    fn exact_noncompressible_and_far_match_roundtrip() {
        let mut state = 0xf1d2c3b4u32;
        let mut bytes = Vec::with_capacity(BLOCK);
        for _ in 0..BLOCK {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            bytes.push(state as u8);
        }
        roundtrip(&bytes);
        let sample = bytes[..16384].to_vec();
        bytes[32000..32000 + sample.len()].copy_from_slice(&sample);
        roundtrip(&bytes);
    }
    #[test]
    fn all_representable_local_matches_invert_slot_grammar() {
        for length in 2..=4097 {
            let (slot, width, value) = length_code(length).unwrap();
            let expected = if slot < 8 {
                assert_eq!(width, 0);
                slot + 2
            } else {
                assert_eq!(width, slot / 4 - 1);
                ((4 + slot % 4) << width) + 2 + value as usize
            };
            assert_eq!(length, expected);
        }
        for distance in 1..BLOCK {
            let (slot, width, value) = distance_code(distance).unwrap();
            let expected = if slot < 4 {
                assert_eq!(width, 0);
                slot + 1
            } else {
                assert_eq!(width, (slot - 2) / 2);
                ((2 + slot % 2) << width) + 1 + value as usize
            };
            assert_eq!(distance, expected);
        }
    }

    #[test]
    fn threshold_distance_match_and_multiblock_noise_roundtrip() {
        // Deterministic low-collision source plus copies spanning distance
        // adjustment boundaries. Packed bytes are never used as sole oracle.
        let mut state = 0x7f4102a5u32;
        let mut original = Vec::with_capacity(BLOCK * 2 + 3);
        for _ in 0..BLOCK * 2 + 3 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            original.push(state as u8);
        }
        for distance in [4, 255, 256, 257, 8191, 8192, 8193, 32767, 32768] {
            let mut bytes = original.clone();
            let copy = bytes[..64.min(distance)].to_vec();
            bytes[distance..distance + copy.len()].copy_from_slice(&copy);
            roundtrip(&bytes);
        }
    }

    #[test]
    fn conservative_payload_width_and_forced_random_roundtrip() {
        assert_eq!(MAX_BITS.div_ceil(8), 64768);
        let mut state = 0x536de8a1u32;
        let mut source = Vec::new();
        for _ in 0..(3 * BLOCK + 5) {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            source.push(state as u8);
        }
        for size in [
            BLOCK - 1,
            BLOCK,
            BLOCK + 1,
            65535,
            65536,
            65537,
            131077,
            source.len(),
        ] {
            let bytes = &source[..size];
            let mut packed = Vec::new();
            encode(&mut &bytes[..], size as u64, &mut packed, &|| false).unwrap();
            let mut offset = 0;
            let mut count = 0;
            while offset < packed.len() {
                let flags = packed[offset];
                let width = usize::from((flags >> 3) & 3) + 1;
                assert!(width <= 2);
                let payload = usize::from(packed[offset + 2])
                    + if width == 2 {
                        usize::from(packed[offset + 3]) << 8
                    } else {
                        0
                    };
                let end = offset + 2 + width + payload;
                assert!(end <= packed.len());
                assert_eq!(flags & 0x40 != 0, end == packed.len());
                assert_ne!(flags & 0x80, 0);
                offset = end;
                count += 1;
            }
            assert_eq!(count, size.div_ceil(BLOCK));
            assert_eq!(offset, packed.len());
            assert_eq!(roundtrip(bytes), packed.len());
        }
    }
    #[test]
    fn failed_lengths_and_cancel() {
        assert!(encode(&mut &b"x"[..], 2, &mut Vec::new(), &|| false).is_err());
        assert!(encode(&mut &b"xx"[..], 1, &mut Vec::new(), &|| false).is_err());
        assert!(encode(&mut io::repeat(0), 2, &mut Vec::new(), &|| true).is_err());
        assert!(encode(&mut io::empty(), 0, &mut Vec::new(), &|| false).is_err());
    }
}

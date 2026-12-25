//! Own bounded RAR5 Store and method-1 writer, based on RARLAB's public format note.
//! The caller must own the seekable unpublished staging sink and entry plan.
//! No encrypted/solid/multivolume or metadata-extension modes.
#[cfg(feature = "experimental-rar5-compressed")]
use super::rar5_encoder;
use std::io::{self, Read, Seek, SeekFrom, Write};

const SIGNATURE: &[u8; 8] = b"Rar!\x1a\x07\x01\x00";
const CHUNK: usize = 64 * 1024;
const MAX_NAME: usize = 4096;
const MAX_MEMBER: u64 = 64 * 1024 * 1024 * 1024;
const MAX_TOTAL: u64 = 256 * 1024 * 1024 * 1024;
// Keep the generated archive inside the companion reader's stricter limits.
const MAX_ENTRIES: usize = 100_000;
const MAX_HEADER_BYTES: usize = 16 * 1024 * 1024;
// Conservative portable name budget: the reader reserves its entry table
// before charging retained names to its separate 16 MiB allocation budget.
const MAX_NAME_BYTES: usize = 6 * 1024 * 1024;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn vint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 128 {
        out.push((value as u8 & 127) | 128);
        value >>= 7;
    }
    out.push(value as u8);
}

fn frame(body: &[u8]) -> Vec<u8> {
    // This private encoder emits only fixed small bodies and <=4096-byte names.
    let mut payload = Vec::with_capacity(body.len() + 3);
    vint(body.len() as u64, &mut payload);
    payload.extend_from_slice(body);
    let mut frame = Vec::with_capacity(payload.len() + 4);
    frame.extend_from_slice(&crc32fast::hash(&payload).to_le_bytes());
    frame.extend_from_slice(&payload);
    frame
}

fn file_header(name: &str, dir: bool, size: u64, crc: u32) -> io::Result<Vec<u8>> {
    member_header(name, dir, size, size, crc, 0)
}
fn member_header(
    name: &str,
    dir: bool,
    size: u64,
    packed: u64,
    crc: u32,
    method: u8,
) -> io::Result<Vec<u8>> {
    if (method == 0 && packed != size)
        || (dir && (size != 0 || packed != 0 || method != 0))
        || (method > 1)
        || packed > MAX_MEMBER
    {
        return Err(invalid("RAR member header extent"));
    }
    let name = if dir {
        name.strip_suffix('/').unwrap_or(name)
    } else {
        name
    };
    if name.is_empty()
        || name.len() > MAX_NAME
        || name.split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || part
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\\' | ':' | '\u{fffe}'))
        })
    {
        return Err(invalid("Unsupported RAR entry name"));
    }
    let mut body = Vec::with_capacity(name.len() + 40);
    vint(2, &mut body); // File header.

    // Encode the explicit data-size field even for an empty directory.
    // RARLAB permits zero packed bytes; libarchive's ordinary file parser
    // requires the field to be present. This retains directory semantics.
    vint(2, &mut body);
    if method == 0 {
        vint(packed, &mut body);
    } else {
        // RARLAB's public format permits reserving a wider VINT. Six bytes
        // represent every admitted 64-GiB packed size, keeping the final
        // seek-patched header exactly the same size as the preliminary one.
        for i in 0..6 {
            let byte = ((packed >> (7 * i)) & 127) as u8;
            body.push(byte | if i < 5 { 128 } else { 0 });
        }
    }
    vint(if dir { 1 } else { 4 }, &mut body); // Directory or CRC32 present.
    vint(size, &mut body);
    // Portable safe fixed Unix attributes, as with the initial archive formats.
    // This subset does not preserve source permissions, owner or timestamps.
    vint(if dir { 0o040755 } else { 0o100644 }, &mut body);
    if !dir {
        body.extend_from_slice(&crc.to_le_bytes());
    }
    vint(u64::from(method) << 7, &mut body); // Version 0, non-solid, 128 KiB dictionary.
    vint(1, &mut body); // Host attribute encoding: Unix.
    vint(name.len() as u64, &mut body);
    body.extend_from_slice(name.as_bytes());
    Ok(frame(&body))
}

/// A fresh, empty, unpublished, seekable single-volume ordinary RAR5 archive.
/// Any failed entry permanently poisons the writer; finish then refuses.
pub struct RarStoreWriter<W> {
    out: W,
    failed: bool,
    entries: usize,
    source_bytes: u64,
    header_bytes: usize,
    name_bytes: usize,
}

impl<W: Write + Seek> RarStoreWriter<W> {
    pub fn new(mut out: W) -> io::Result<Self> {
        if out.stream_position()? != 0 || out.seek(SeekFrom::End(0))? != 0 {
            return Err(invalid("RAR output must start at zero"));
        }
        out.write_all(SIGNATURE)?;
        out.write_all(&frame(&[1, 0, 0]))?; // Main, no flags.
        Ok(Self {
            out,
            failed: false,
            entries: 0,
            source_bytes: 0,
            // Both fixed framing headers are reserved up front.
            header_bytes: 2 * frame(&[1, 0, 0]).len(),
            name_bytes: 0,
        })
    }

    fn begin(&mut self) -> io::Result<()> {
        let already_failed = self.failed;
        self.failed = true;
        if already_failed || self.entries >= MAX_ENTRIES {
            return Err(invalid("RAR write failed or entry budget exceeded"));
        }
        Ok(())
    }

    fn charge_header(&mut self, header: &[u8], name: &str, dir: bool) -> io::Result<()> {
        self.header_bytes = self
            .header_bytes
            .checked_add(header.len())
            .filter(|&n| n <= MAX_HEADER_BYTES)
            .ok_or_else(|| invalid("RAR header budget exceeded"))?;
        let name = if dir {
            name.strip_suffix('/').unwrap_or(name)
        } else {
            name
        };
        self.name_bytes = self
            .name_bytes
            .checked_add(name.len())
            .filter(|&n| n <= MAX_NAME_BYTES)
            .ok_or_else(|| invalid("RAR name budget exceeded"))?;
        Ok(())
    }

    pub fn add_directory(&mut self, name: &str, cancelled: &impl Fn() -> bool) -> io::Result<()> {
        self.begin()?;
        check_cancel(cancelled)?;
        let header = file_header(name, true, 0, 0)?;
        self.charge_header(&header, name, true)?;
        self.out.write_all(&header)?;
        self.entries += 1;
        self.failed = false;
        Ok(())
    }

    pub fn add_file(
        &mut self,
        name: &str,
        size: u64,
        source: &mut impl Read,
        cancelled: &impl Fn() -> bool,
    ) -> io::Result<u64> {
        self.begin()?;
        check_cancel(cancelled)?;
        let total = self
            .source_bytes
            .checked_add(size)
            .ok_or_else(|| invalid("RAR size overflow"))?;
        if size > MAX_MEMBER || total > MAX_TOTAL {
            return Err(invalid("RAR input size budget exceeded"));
        }
        let header = file_header(name, false, size, 0)?;
        self.charge_header(&header, name, false)?;
        let mut buf = [0u8; CHUNK];
        // Small members need no patch / flush / seek. A single checked read
        // fills a fixed-size buffer, so we know the CRC before writing.
        if size <= CHUNK as u64 {
            let mut n = 0;
            let expected = size as usize;
            while n < expected {
                let got = read_retry(source, &mut buf[n..expected], cancelled)?;
                if got == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "RAR input shrank",
                    ));
                }
                n += got;
            }
            let mut extra = [0u8; 1];
            if read_retry(source, &mut extra, cancelled)? != 0 {
                return Err(invalid("RAR input grew"));
            }
            check_cancel(cancelled)?;
            let final_header = file_header(name, false, size, crc32fast::hash(&buf[..n]))?;
            self.out.write_all(&final_header)?;
            self.out.write_all(&buf[..n])?;
            check_cancel(cancelled)?;
            self.source_bytes = total;
            self.entries += 1;
            self.failed = false;
            return Ok(size);
        }
        // Large members use a bounded copy and a fixed-length stage-only patch.
        let offset = self.out.stream_position()?;
        self.out.write_all(&header)?;
        let mut remaining = size;
        let mut crc = crc32fast::Hasher::new();
        while remaining != 0 {
            check_cancel(cancelled)?;
            let cap = remaining.min(CHUNK as u64) as usize;
            let read = read_retry(source, &mut buf[..cap], cancelled)?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "RAR input shrank",
                ));
            }
            self.out.write_all(&buf[..read])?;
            crc.update(&buf[..read]);
            remaining -= read as u64;
        }
        // The caller's BoundedReader also probes the held original for growth.
        if read_retry(source, &mut buf[..1], cancelled)? != 0 {
            return Err(invalid("RAR input grew"));
        }
        check_cancel(cancelled)?;
        let end = self.out.stream_position()?;
        let expected = offset
            .checked_add(header.len() as u64)
            .and_then(|n| n.checked_add(size))
            .ok_or_else(|| invalid("RAR position overflow"))?;
        if end != expected {
            return Err(invalid("Unexpected RAR output position"));
        }
        let patched = file_header(name, false, size, crc.finalize())?;
        if patched.len() != header.len() {
            return Err(invalid("RAR header length changed"));
        }
        if self.out.seek(SeekFrom::Start(offset))? != offset {
            return Err(invalid("RAR header seek failed"));
        }
        self.out.write_all(&patched)?;
        if self.out.seek(SeekFrom::Start(end))? != end {
            return Err(invalid("RAR end seek failed"));
        }
        check_cancel(cancelled)?;
        self.source_bytes = total;
        self.entries += 1;
        self.failed = false;
        Ok(size)
    }

    /// Experimental non-solid method-1 compressed entry. Input stays
    /// streaming; packed size and CRC are patched only in disposable staging.
    /// Empty files are represented with the existing method-0 route.
    #[cfg(feature = "experimental-rar5-compressed")]
    pub fn add_compressed_file(
        &mut self,
        name: &str,
        size: u64,
        source: &mut impl Read,
        cancelled: &impl Fn() -> bool,
    ) -> io::Result<u64> {
        if size == 0 {
            return self.add_file(name, size, source, cancelled);
        }
        self.begin()?;
        check_cancel(cancelled)?;
        let total = self
            .source_bytes
            .checked_add(size)
            .filter(|&n| n <= MAX_TOTAL)
            .ok_or_else(|| invalid("RAR size limit"))?;
        if size > MAX_MEMBER {
            return Err(invalid("RAR input size budget exceeded"));
        }
        let header = member_header(name, false, size, 0, 0, 1)?;
        self.charge_header(&header, name, false)?;
        let offset = self.out.stream_position()?;
        self.out.write_all(&header)?;
        let encoded = rar5_encoder::encode(source, size, &mut self.out, cancelled)?;
        let end = self.out.stream_position()?;
        let expected = offset
            .checked_add(header.len() as u64)
            .and_then(|n| n.checked_add(encoded.packed))
            .ok_or_else(|| invalid("RAR position overflow"))?;
        if encoded.packed == 0 || end != expected {
            return Err(invalid("Unexpected RAR compressed extent"));
        }
        let patched = member_header(name, false, size, encoded.packed, encoded.crc32, 1)?;
        if patched.len() != header.len() || self.out.seek(SeekFrom::Start(offset))? != offset {
            return Err(invalid("RAR compressed header seek failed"));
        }
        self.out.write_all(&patched)?;
        if self.out.seek(SeekFrom::Start(end))? != end {
            return Err(invalid("RAR compressed end seek failed"));
        }
        check_cancel(cancelled)?;
        self.source_bytes = total;
        self.entries += 1;
        self.failed = false;
        Ok(size)
    }

    pub fn finish(mut self, cancelled: &impl Fn() -> bool) -> io::Result<W> {
        if self.failed || self.entries == 0 {
            return Err(invalid("Incomplete or empty RAR write"));
        }
        check_cancel(cancelled)?;
        self.out.write_all(&frame(&[5, 0, 0]))?; // End, final single volume.
        self.out.flush()?;
        check_cancel(cancelled)?;
        Ok(self.out)
    }
}

fn check_cancel(cancelled: &impl Fn() -> bool) -> io::Result<()> {
    if cancelled() {
        Err(io::Error::other("operation cancelled"))
    } else {
        Ok(())
    }
}

fn read_retry(
    source: &mut impl Read,
    buf: &mut [u8],
    cancelled: &impl Fn() -> bool,
) -> io::Result<usize> {
    loop {
        check_cancel(cancelled)?;
        match source.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Ok(n) if n > buf.len() => return Err(invalid("Invalid read count")),
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    // Test-only ordinary archive inspection, independent fixed header expectations.
    fn header<'a>(bytes: &'a [u8], pos: &mut usize) -> &'a [u8] {
        let start = *pos;
        let mut count = 0usize;
        let mut next = start + 4;
        for shift in [0, 7, 14] {
            let byte = bytes[next];
            next += 1;
            count |= usize::from(byte & 127) << shift;
            if byte < 128 {
                break;
            }
        }
        let end = next + count;
        let crc = u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap());
        assert_eq!(crc, crc32fast::hash(&bytes[start + 4..end]));
        *pos = end;
        &bytes[next..end]
    }

    #[test]
    fn ordinary_archive_headers_and_payloads_are_exact() {
        let mut writer = RarStoreWriter::new(Cursor::new(Vec::new())).unwrap();
        writer.add_directory("root/", &|| false).unwrap();
        writer
            .add_file("root/a.txt", 3, &mut &b"abc"[..], &|| false)
            .unwrap();
        writer
            .add_file("root/empty", 0, &mut io::empty(), &|| false)
            .unwrap();
        let bytes = writer.finish(&|| false).unwrap().into_inner();
        assert_eq!(&bytes[..8], SIGNATURE);
        let mut pos = 8;
        assert_eq!(header(&bytes, &mut pos), &[1, 0, 0]);
        assert_eq!(
            header(&bytes, &mut pos),
            &[2, 2, 0, 1, 0, 0xed, 0x83, 1, 0, 1, 4, b'r', b'o', b'o', b't']
        );
        let body = header(&bytes, &mut pos);
        assert_eq!(&body[..8], &[2, 2, 3, 4, 3, 0xa4, 0x83, 2]);
        assert_eq!(&body[8..12], &0x352441c2u32.to_le_bytes());
        assert_eq!(&body[12..15], &[0, 1, 10]);
        assert_eq!(&body[15..], b"root/a.txt");
        assert_eq!(&bytes[pos..pos + 3], b"abc");
        pos += 3;
        let empty = header(&bytes, &mut pos);
        assert_eq!(&empty[..8], &[2, 2, 0, 4, 0, 0xa4, 0x83, 2]);
        assert_eq!(&empty[8..12], &[0; 4]);
        assert_eq!(&empty[12..15], &[0, 1, 10]);
        assert_eq!(&empty[15..], b"root/empty");
        assert_eq!(header(&bytes, &mut pos), &[5, 0, 0]);
        assert_eq!(pos, bytes.len());
    }

    #[test]
    fn boundary_and_large_header_patch_preserve_payload_and_crc() {
        let mut writer = RarStoreWriter::new(Cursor::new(Vec::new())).unwrap();
        let name = "a".repeat(200);
        let mut expected = Vec::new();
        for size in [0usize, 127, 128, CHUNK, CHUNK + 1, 2 * CHUNK + 3] {
            let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            writer
                .add_file(
                    &format!("{name}-{size}"),
                    size as u64,
                    &mut bytes.as_slice(),
                    &|| false,
                )
                .unwrap();
            expected.push(bytes);
        }
        let archive = writer.finish(&|| false).unwrap().into_inner();
        let mut pos = 8;
        assert_eq!(header(&archive, &mut pos), &[1, 0, 0]);
        for bytes in expected {
            let body = header(&archive, &mut pos);
            assert_eq!(&body[..2], &[2, 2]);
            let mut data = &body[2..];
            fn decode_value(input: &mut &[u8]) -> u64 {
                let mut value = 0u64;
                for shift in (0..70).step_by(7) {
                    let byte = input[0];
                    *input = &input[1..];
                    value |= u64::from(byte & 127) << shift;
                    if byte < 128 {
                        return value;
                    }
                }
                panic!("test invalid integer");
            }
            assert_eq!(decode_value(&mut data), bytes.len() as u64);
            assert_eq!(decode_value(&mut data), 4);
            assert_eq!(decode_value(&mut data), bytes.len() as u64);
            assert_eq!(decode_value(&mut data), 0o100644);
            assert_eq!(&data[..4], &crc32fast::hash(&bytes).to_le_bytes());
            assert_eq!(&archive[pos..pos + bytes.len()], bytes.as_slice());
            pos += bytes.len();
        }
        assert_eq!(header(&archive, &mut pos), &[5, 0, 0]);
        assert_eq!(pos, archive.len());
    }

    #[test]
    fn existing_sink_and_disallowed_name_are_rejected() {
        assert!(RarStoreWriter::new(Cursor::new(vec![1, 2, 3])).is_err());
        for name in ["", "..", "../a", "/a", "a//b", "a\\b", "a:b", "a\u{fffe}"] {
            let mut writer = RarStoreWriter::new(Cursor::new(Vec::new())).unwrap();
            assert!(writer
                .add_file(name, 0, &mut io::empty(), &|| false)
                .is_err());
            assert!(writer.finish(&|| false).is_err());
        }
    }

    #[test]
    fn cancelled_large_write_and_io_failure_poison_writer() {
        use std::cell::Cell;
        struct ErrorAfterFirstBlock {
            calls: u32,
        }
        impl Read for ErrorAfterFirstBlock {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.calls += 1;
                if self.calls > 1 {
                    return Err(io::Error::other("injected source error"));
                }
                buf.fill(7);
                Ok(buf.len())
            }
        }
        let mut writer = RarStoreWriter::new(Cursor::new(Vec::new())).unwrap();
        let mut input = ErrorAfterFirstBlock { calls: 0 };
        assert!(writer
            .add_file("a", CHUNK as u64 + 1, &mut input, &|| false)
            .is_err());
        assert!(writer.finish(&|| false).is_err());
        let mut writer = RarStoreWriter::new(Cursor::new(Vec::new())).unwrap();
        let checks = Cell::new(0);
        let stopped = || {
            checks.set(checks.get() + 1);
            checks.get() > 4
        };
        assert!(writer
            .add_file("a", 2 * CHUNK as u64, &mut io::repeat(1), &stopped)
            .is_err());
        assert!(writer.finish(&|| false).is_err());
    }

    #[test]
    fn failed_length_or_cancel_never_finishes() {
        let mut short = RarStoreWriter::new(Cursor::new(Vec::new())).unwrap();
        assert!(short.add_file("a", 4, &mut &b"abc"[..], &|| false).is_err());
        assert!(short.finish(&|| false).is_err());
        let mut grown = RarStoreWriter::new(Cursor::new(Vec::new())).unwrap();
        assert!(grown.add_file("a", 2, &mut &b"abc"[..], &|| false).is_err());
        assert!(grown.finish(&|| false).is_err());
        let mut stopped = RarStoreWriter::new(Cursor::new(Vec::new())).unwrap();
        assert!(stopped.add_directory("root/", &|| true).is_err());
        assert!(stopped.finish(&|| false).is_err());
    }
}

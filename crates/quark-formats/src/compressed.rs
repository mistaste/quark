//! Strict, bounded compression streams for single files and archive containers.
//! No extraction to paths: the caller owns staging, names, provenance and
//! publication. A stream is only verified after consuming its checked EOS.
#[cfg(feature = "zstd-streams")]
mod zstd;
use super::{open_regular_input, FormatError, Stamp};
use flate2::{write::GzEncoder, Compression, Decompress, FlushDecompress, GzBuilder, Status};
use rawzip::{FileReader, ReaderAt};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Take, Write},
    path::{Path, PathBuf},
};
#[cfg(feature = "zstd-streams")]
pub use zstd::{ZstdIntegrity, ZstdWriter};

const BLOCK: usize = 64 * 1024;
const MAX_BYTES: u64 = 256 * 1024 * 1024 * 1024;
const HEADER_LIMIT: usize = BLOCK;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn cancelled() -> io::Error {
    io::Error::other("operation cancelled")
}
fn poll(control: &dyn Fn() -> bool) -> io::Result<()> {
    if control() {
        Ok(())
    } else {
        Err(cancelled())
    }
}
fn bounds(input: u64, output: u64) -> io::Result<()> {
    if input > MAX_BYTES || output > MAX_BYTES {
        Err(invalid("compressed stream size budget exceeded"))
    } else {
        Ok(())
    }
}
fn read_exact_retry(r: &mut dyn Read, b: &mut [u8]) -> io::Result<()> {
    r.read_exact(b)
}

/// One held regular file for the whole operation, with the same freshness and
/// identity observations as the ZIP reader. A path-based name/provenance check
/// must still be bound to this source by the caller before publication.
pub struct CompressedSource {
    path: PathBuf,
    handle: File,
    stamp: Stamp,
    #[cfg(windows)]
    identity: same_file::Handle,
}
impl CompressedSource {
    pub fn open(path: &Path, control: &dyn Fn() -> bool) -> Result<Self, FormatError> {
        if !control() {
            return Err(FormatError::Cancelled);
        }
        let path = std::path::absolute(path)?;
        if !fs::metadata(&path)?.is_file() {
            return Err(FormatError::Io(invalid("source is not a regular file")));
        }
        let handle = open_regular_input(&path)?;
        let meta = handle.metadata()?;
        if !meta.is_file() {
            return Err(FormatError::Io(invalid("source is not a regular file")));
        }
        bounds(meta.len(), 0)?;
        #[cfg(windows)]
        let identity = same_file::Handle::from_file(handle.try_clone()?)?;
        let source = Self {
            path,
            handle,
            stamp: Stamp::from_meta(&meta),
            #[cfg(windows)]
            identity,
        };
        source.ensure_source_unchanged()?;
        if !control() {
            return Err(FormatError::Cancelled);
        }
        Ok(source)
    }
    pub fn source_file(&self) -> &File {
        &self.handle
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn compressed_len(&self) -> u64 {
        self.stamp.len
    }
    /// No decoded payload is retained by the single-stream source.
    pub fn retained_heap_bytes(&self) -> usize {
        self.path.capacity()
    }
    pub fn ensure_source_unchanged(&self) -> Result<(), FormatError> {
        let held = self
            .handle
            .metadata()
            .map_err(|_| FormatError::SourceChanged)?;
        #[cfg(not(windows))]
        let named = fs::metadata(&self.path).map_err(|_| FormatError::SourceChanged)?;
        #[cfg(windows)]
        let named = {
            let path_handle =
                open_regular_input(&self.path).map_err(|_| FormatError::SourceChanged)?;
            let metadata = path_handle
                .metadata()
                .map_err(|_| FormatError::SourceChanged)?;
            if same_file::Handle::from_file(path_handle).map_err(|_| FormatError::SourceChanged)?
                != self.identity
            {
                return Err(FormatError::SourceChanged);
            }
            metadata
        };
        if !named.is_file()
            || Stamp::from_meta(&held) != self.stamp
            || Stamp::from_meta(&named) != self.stamp
        {
            return Err(FormatError::SourceChanged);
        }
        Ok(())
    }
    /// Validate a bounded GZIP header, not the body/trailer or logical size.
    pub fn probe_gzip(&self, control: &dyn Fn() -> bool) -> Result<(), FormatError> {
        self.ensure_source_unchanged()?;
        let result = (|| -> io::Result<()> {
            let input = Positioned {
                reader: self.handle.try_clone()?.into(),
                pos: 0,
            };
            let _reader = GzipReader::new(input, self.stamp.len, 0, control)?;
            Ok(())
        })();
        self.ensure_source_unchanged()?;
        if !control() {
            return Err(FormatError::Cancelled);
        }
        result.map_err(FormatError::Io)
    }
    /// The consumer must read every decompressed byte; the wrapper checks
    /// completion, trailer, and freshness before it can return success.
    pub fn with_gzip<T>(
        &self,
        max_decoded: u64,
        control: &dyn Fn() -> bool,
        consume: impl FnOnce(&mut dyn Read) -> io::Result<T>,
    ) -> Result<(T, u64), FormatError> {
        self.ensure_source_unchanged()?;
        let result = (|| -> io::Result<(T, u64)> {
            let input = Positioned {
                reader: self.handle.try_clone()?.into(),
                pos: 0,
            };
            let mut reader = GzipReader::new(input, self.stamp.len, max_decoded, control)?;
            let result = consume(&mut reader)?;
            // Do not silently drain bytes the inner format did not validate.
            let mut one = [0];
            if reader.read(&mut one)? != 0 {
                return Err(invalid(
                    "consumer did not validate the complete gzip stream",
                ));
            }
            if !reader.finished {
                return Err(invalid("gzip stream not complete"));
            }
            Ok((result, reader.decoded))
        })();
        self.ensure_source_unchanged()?;
        if !control() {
            return Err(FormatError::Cancelled);
        }
        result.map_err(FormatError::Io)
    }
    /// Full single-file verification/extraction stream. The caller is still
    /// required to use the checked staged publisher for file output.
    pub fn copy_gzip(
        &self,
        max_decoded: u64,
        output: &mut dyn Write,
        control: &dyn Fn() -> bool,
        accept: &dyn Fn(u64) -> bool,
    ) -> Result<u64, FormatError> {
        let (_, n) = self.with_gzip(max_decoded, control, |reader| {
            copy_complete(reader, output, control, accept)
        })?;
        Ok(n)
    }
}
struct Positioned {
    reader: FileReader,
    pos: u64,
}
impl Read for Positioned {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.reader.read_at(b, self.pos)?;
        self.pos = self
            .pos
            .checked_add(n as u64)
            .ok_or_else(|| invalid("source position overflow"))?;
        Ok(n)
    }
}

/// Strict single-member GZIP decoder, including optional bounded RFC1952
/// header fields and header CRC. Names/comments are never used as paths.
/// Only a completed single member is supported; concatenation and trailing
/// bytes are explicitly rejected rather than silently ignored.
struct GzipReader<'a, R: Read> {
    input: BufReader<Take<R>>,
    decoder: Decompress,
    crc: crc32fast::Hasher,
    decoded: u64,
    limit: u64,
    control: &'a dyn Fn() -> bool,
    finished: bool,
    failed: bool,
}
impl<'a, R: Read> GzipReader<'a, R> {
    fn new(
        input: R,
        input_len: u64,
        max_decoded: u64,
        control: &'a dyn Fn() -> bool,
    ) -> io::Result<Self> {
        poll(control)?;
        bounds(input_len, max_decoded)?;
        if input_len < 18 {
            return Err(invalid("incomplete gzip stream"));
        }
        let mut input = BufReader::with_capacity(BLOCK, input.take(input_len));
        parse_header(&mut input, control)?;
        Ok(Self {
            input,
            decoder: Decompress::new(false),
            crc: crc32fast::Hasher::new(),
            decoded: 0,
            limit: max_decoded,
            control,
            finished: false,
            failed: false,
        })
    }
    #[cfg(test)]
    fn verified_len(&self) -> Option<u64> {
        (self.finished && !self.failed).then_some(self.decoded)
    }
    fn trailer(&mut self) -> io::Result<()> {
        poll(self.control)?;
        let mut trailer = [0; 8];
        read_exact_retry(&mut self.input, &mut trailer)?;
        let crc = u32::from_le_bytes(trailer[..4].try_into().expect("fixed trailer"));
        let size = u32::from_le_bytes(trailer[4..].try_into().expect("fixed trailer"));
        if crc != self.crc.clone().finalize() || size != self.decoded as u32 {
            return Err(invalid("gzip trailer checksum or size mismatch"));
        }
        if !self.input.fill_buf()?.is_empty() {
            return Err(invalid(
                "additional gzip members or trailing bytes are unsupported",
            ));
        }
        if self.input.get_ref().limit() != 0 {
            return Err(invalid("compressed source ended early"));
        }
        poll(self.control)?;
        self.finished = true;
        Ok(())
    }
    fn read_checked(&mut self, b: &mut [u8]) -> io::Result<usize> {
        poll(self.control)?;
        if b.is_empty() || self.finished {
            return Ok(0);
        }
        loop {
            poll(self.control)?;
            let remaining = self.limit - self.decoded;
            let mut overflow = [0u8; 1];
            let output_len = b.len().min(BLOCK).min(remaining.min(BLOCK as u64) as usize);
            let output = if remaining == 0 {
                &mut overflow[..]
            } else {
                &mut b[..output_len]
            };
            let before_in = self.decoder.total_in();
            let before_out = self.decoder.total_out();
            let status = self
                .decoder
                .decompress(self.input.fill_buf()?, output, FlushDecompress::None)
                .map_err(|_| invalid("invalid gzip Deflate stream"))?;
            let used = (self.decoder.total_in() - before_in) as usize;
            let n = (self.decoder.total_out() - before_out) as usize;
            if n as u64 > remaining {
                return Err(invalid("gzip decoded size budget exceeded"));
            }
            self.input.consume(used);
            poll(self.control)?;
            self.decoded += n as u64;
            self.crc.update(&output[..n]);
            if status == Status::StreamEnd {
                self.trailer()?;
                return Ok(n);
            }
            if used == 0 && n == 0 {
                return Err(invalid("truncated or stalled gzip stream"));
            }
            if n != 0 {
                return Ok(n);
            }
        }
    }
}
impl<R: Read> Read for GzipReader<'_, R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.failed {
            return Err(invalid("gzip reader failed"));
        }
        let result = self.read_checked(b);
        if result.is_err() {
            self.failed = true;
        }
        result
    }
}
fn parse_header(input: &mut dyn Read, control: &dyn Fn() -> bool) -> io::Result<()> {
    let mut fixed = [0; 10];
    read_exact_retry(input, &mut fixed)?;
    if fixed[..3] != [0x1f, 0x8b, 8] || fixed[3] & 0xe0 != 0 {
        return Err(invalid("invalid gzip header"));
    }
    let flags = fixed[3];
    let mut total = fixed.len();
    let mut crc = crc32fast::Hasher::new();
    crc.update(&fixed);
    let mut take = |bytes: &mut [u8]| -> io::Result<()> {
        poll(control)?;
        total = total
            .checked_add(bytes.len())
            .filter(|&v| v <= HEADER_LIMIT)
            .ok_or_else(|| invalid("gzip header metadata budget exceeded"))?;
        read_exact_retry(input, bytes)?;
        crc.update(bytes);
        Ok(())
    };
    if flags & 4 != 0 {
        let mut xlen = [0; 2];
        take(&mut xlen)?;
        let n = u16::from_le_bytes(xlen) as usize;
        let mut extra = [0; 4096];
        let mut left = n;
        while left > 0 {
            let count = left.min(extra.len());
            take(&mut extra[..count])?;
            left -= count;
        }
    }
    for flag in [8, 16] {
        if flags & flag != 0 {
            let mut byte = [0];
            loop {
                take(&mut byte)?;
                if byte[0] == 0 {
                    break;
                }
            }
        }
    }
    if flags & 2 != 0 {
        poll(control)?;
        if total + 2 > HEADER_LIMIT {
            return Err(invalid("gzip header metadata budget exceeded"));
        }
        let mut expected = [0; 2];
        read_exact_retry(input, &mut expected)?;
        if crc.finalize() as u16 != u16::from_le_bytes(expected) {
            return Err(invalid("gzip header checksum mismatch"));
        }
    }
    Ok(())
}

fn copy_complete(
    reader: &mut dyn Read,
    output: &mut dyn Write,
    control: &dyn Fn() -> bool,
    accept: &dyn Fn(u64) -> bool,
) -> io::Result<()> {
    let mut buffer = vec![0u8; BLOCK];
    loop {
        poll(control)?;
        let n = match reader.read(&mut buffer) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if n == 0 {
            return Ok(());
        }
        if !accept(n as u64) {
            return Err(cancelled());
        }
        output.write_all(&buffer[..n])?;
    }
}

struct BoundedOutput<'a, W: Write> {
    writer: W,
    count: u64,
    control: &'a dyn Fn() -> bool,
}
impl<'a, W: Write> BoundedOutput<'a, W> {
    fn new(writer: W, control: &'a dyn Fn() -> bool) -> Self {
        Self {
            writer,
            count: 0,
            control,
        }
    }
    fn finish(mut self) -> io::Result<W> {
        poll(self.control)?;
        self.writer.flush()?;
        poll(self.control)?;
        Ok(self.writer)
    }
}
impl<W: Write> Write for BoundedOutput<'_, W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        poll(self.control)?;
        if b.len() as u64 > MAX_BYTES - self.count {
            return Err(invalid("compressed output exceeds size budget"));
        }
        let n = self.writer.write(b)?;
        if n > b.len() {
            return Err(invalid("invalid compressed output sink count"));
        }
        self.count = self
            .count
            .checked_add(n as u64)
            .ok_or_else(|| invalid("compressed output count overflow"))?;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        poll(self.control)?;
        self.writer.flush()
    }
}

/// Deterministic single-member GZIP writer. Caller owns output staging and
/// must discard it on every error (the codec may attempt final writes on drop).
/// No filename or date from the input path.
pub struct GzipWriter<'a, W: Write> {
    inner: GzEncoder<BoundedOutput<'a, W>>,
    decoded: u64,
    limit: u64,
    control: &'a dyn Fn() -> bool,
    failed: bool,
}
impl<'a, W: Write> GzipWriter<'a, W> {
    pub fn new(output: W, max_decoded: u64, control: &'a dyn Fn() -> bool) -> io::Result<Self> {
        poll(control)?;
        bounds(0, max_decoded)?;
        Ok(Self {
            inner: GzBuilder::new()
                .mtime(0)
                .write(BoundedOutput::new(output, control), Compression::default()),
            decoded: 0,
            limit: max_decoded,
            control,
            failed: false,
        })
    }
    pub fn finish(self) -> io::Result<W> {
        if self.failed {
            return Err(invalid("gzip writer failed"));
        }
        poll(self.control)?;
        self.inner.finish()?.finish()
    }
}
impl<W: Write> Write for GzipWriter<'_, W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.failed {
            return Err(invalid("gzip writer failed"));
        }
        let result = (|| {
            poll(self.control)?;
            let n = b.len().min(BLOCK);
            if n as u64 > self.limit - self.decoded {
                return Err(invalid("gzip input size budget exceeded"));
            }
            let n = self.inner.write(&b[..n])?;
            self.decoded += n as u64;
            Ok(n)
        })();
        if result.is_err() {
            self.failed = true;
        }
        result
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.failed {
            return Err(invalid("gzip writer failed"));
        }
        let result = poll(self.control).and_then(|()| self.inner.flush());
        if result.is_err() {
            self.failed = true;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, io::Cursor};
    fn fixture(bytes: &[u8]) -> Vec<u8> {
        let mut writer = GzipWriter::new(Vec::new(), bytes.len() as u64, &|| true).unwrap();
        writer.write_all(bytes).unwrap();
        writer.finish().unwrap()
    }
    #[test]
    fn ordinary_roundtrip_and_zero_output() {
        for bytes in [
            Vec::new(),
            b"small ordinary data".to_vec(),
            (0..190000).map(|i| (i % 251) as u8).collect(),
        ] {
            let gz = fixture(&bytes);
            // Independent flate2 wrapper checks bytes written by our writer.
            let mut reference = flate2::read::GzDecoder::new(gz.as_slice());
            let mut expected = Vec::new();
            reference.read_to_end(&mut expected).unwrap();
            assert_eq!(expected, bytes);
            let mut reader = GzipReader::new(
                Cursor::new(&gz),
                gz.len() as u64,
                bytes.len() as u64,
                &|| true,
            )
            .unwrap();
            let mut actual = Vec::new();
            reader.read_to_end(&mut actual).unwrap();
            assert_eq!(actual, bytes);
            assert_eq!(reader.verified_len(), Some(bytes.len() as u64));
        }
    }
    #[test]
    fn bounded_metadata_and_input() {
        let data = b"external gzip fixture";
        let mut w = GzBuilder::new()
            .filename("ordinary.txt")
            .comment("note")
            .extra([1, 2, 3])
            .write(Vec::new(), Compression::default());
        w.write_all(data).unwrap();
        let gz = w.finish().unwrap();
        let mut r =
            GzipReader::new(gz.as_slice(), gz.len() as u64, data.len() as u64, &|| true).unwrap();
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        assert_eq!(out, data);
        let mut r = GzipReader::new(gz.as_slice(), gz.len() as u64, 1, &|| true).unwrap();
        assert!(r.read_to_end(&mut Vec::new()).is_err());
        assert_eq!(r.verified_len(), None);
    }
    #[test]
    fn additional_members_are_explicitly_unsupported() {
        let a = fixture(b"first");
        let b = fixture(b"second");
        let gz = [a, b].concat();
        let mut r = GzipReader::new(gz.as_slice(), gz.len() as u64, 100, &|| true).unwrap();
        assert!(r.read_to_end(&mut Vec::new()).is_err());
        assert_eq!(r.verified_len(), None);
    }
    #[test]
    fn incomplete_stream_and_source_guard_fail() {
        let bytes = b"ordinary fixture";
        let gz = fixture(bytes);
        let incomplete = &gz[..gz.len() - 1];
        let mut reader =
            GzipReader::new(incomplete, incomplete.len() as u64, 100, &|| true).unwrap();
        assert!(reader.read_to_end(&mut Vec::new()).is_err());
        assert_eq!(reader.verified_len(), None);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source.gz");
        fs::write(&path, &gz).unwrap();
        let source = CompressedSource::open(&path, &|| true).unwrap();
        #[cfg(unix)]
        {
            // Ordinary external modification must invalidate the held source.
            fs::write(&path, fixture(b"different source content")).unwrap();
            assert!(source.ensure_source_unchanged().is_err());
            assert!(source
                .copy_gzip(100, &mut io::sink(), &|| true, &|_| true)
                .is_err());
        }
        #[cfg(windows)]
        {
            assert!(fs::write(&path, fixture(b"different source content")).is_err());
            assert!(source.ensure_source_unchanged().is_ok());
        }
    }
    #[test]
    fn caller_output_gate_and_writer_budget() {
        let data = b"ordinary gate fixture";
        let gz = fixture(data);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source.gz");
        fs::write(&path, &gz).unwrap();
        let source = CompressedSource::open(&path, &|| true).unwrap();
        let mut rejected = Vec::new();
        assert!(source
            .copy_gzip(100, &mut rejected, &|| true, &|_| false)
            .is_err());
        assert!(rejected.is_empty());
        let mut writer = GzipWriter::new(Vec::new(), 1, &|| true).unwrap();
        assert!(writer.write_all(data).is_err());
        assert!(writer.finish().is_err());
    }
    #[test]
    fn cancellation_poisoned_and_incomplete_consumer() {
        let gz = fixture(b"ordinary data for cancellation");
        let live = Cell::new(true);
        let control = || live.get();
        let mut r = GzipReader::new(gz.as_slice(), gz.len() as u64, 100, &control).unwrap();
        live.set(false);
        assert!(r.read(&mut [0u8; 1]).is_err());
        live.set(true);
        assert!(r.read(&mut [0u8; 1]).is_err());
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.gz");
        fs::write(&path, &gz).unwrap();
        let source = CompressedSource::open(&path, &|| true).unwrap();
        assert!(source.with_gzip(100, &|| true, |_| Ok(())).is_err());
        let (bytes, n) = source
            .with_gzip(100, &|| true, |reader| {
                let mut v = Vec::new();
                reader.read_to_end(&mut v)?;
                Ok(v)
            })
            .unwrap();
        assert_eq!(bytes, b"ordinary data for cancellation");
        assert_eq!(n, bytes.len() as u64);
    }
}

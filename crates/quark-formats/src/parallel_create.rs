use super::*;

/// Fixed eligibility limit; no large-file buffering.
pub const SMALL_PARALLEL_MAX: u64 = CHUNK as u64;
const MAX_COMPRESSED: usize = 2 * CHUNK + 1024;

/// Locally encoded data only. No public constructor or raw payload access.
pub struct PreparedSmallEntry {
    encoded: Vec<u8>,
    crc: u32,
    size: u64,
    sync_end: usize,
}

struct CappedOutput {
    encoded: Vec<u8>,
    sync_end: Option<usize>,
}
impl Write for CappedOutput {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        if input.len() > MAX_COMPRESSED - self.encoded.len() {
            return Err(io::Error::other("parallel compression output limit"));
        }
        self.encoded
            .try_reserve_exact(input.len())
            .map_err(io::Error::other)?;
        self.encoded.extend_from_slice(input);
        Ok(input.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sync_end = Some(self.encoded.len());
        Ok(())
    }
}

/// Account only bytes the encoder successfully accepted.
struct Accepted<W> {
    inner: W,
    crc: crc32fast::Hasher,
    size: u64,
    expected: u64,
}
impl<W: Write> Write for Accepted<W> {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        if input.len() as u64 > self.expected - self.size {
            return Err(io::Error::other("parallel compression input limit"));
        }
        let n = self.inner.write(input)?;
        if n > input.len() {
            return Err(io::Error::other("invalid encoder output count"));
        }
        self.size += n as u64;
        self.crc.update(&input[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Reusable bounded buffer owned by one worker. The original default writer
/// never calls this path.
pub struct SmallEntryPreparer {
    buffer: Vec<u8>,
}
impl SmallEntryPreparer {
    pub fn new() -> Self {
        Self {
            buffer: vec![0; CHUNK],
        }
    }

    pub fn prepare(
        &mut self,
        input: &mut dyn Read,
        expected: u64,
        control: &dyn Fn(u64) -> bool,
    ) -> Result<PreparedSmallEntry, FormatError> {
        if expected > SMALL_PARALLEL_MAX {
            return Err(FormatError::LimitExceeded("parallel compression input"));
        }
        if !control(0) {
            return Err(FormatError::Cancelled);
        }
        let sink = CappedOutput {
            encoded: Vec::new(),
            sync_end: None,
        };
        #[cfg(not(feature = "experimental-zlib-writer"))]
        let inner = DeflateEncoder::new(sink, Compression::default());
        #[cfg(feature = "experimental-zlib-writer")]
        let inner = zlib_writer::Encoder::new(sink, 6);
        let mut writer = Accepted {
            inner,
            crc: crc32fast::Hasher::new(),
            size: 0,
            expected,
        };
        let size = transfer(input, &mut writer, control, &mut self.buffer)?;
        if size != expected || writer.size != expected {
            return Err(FormatError::Io(io::Error::other(
                "parallel compression input size changed",
            )));
        }
        if !control(0) {
            return Err(FormatError::Cancelled);
        }
        writer.flush()?;
        if !control(0) {
            return Err(FormatError::Cancelled);
        }
        let output = writer.inner.finish()?;
        if !control(0) {
            return Err(FormatError::Cancelled);
        }
        Ok(PreparedSmallEntry {
            sync_end: output
                .sync_end
                .ok_or_else(|| FormatError::Io(io::Error::other("missing compression sync")))?,
            encoded: output.encoded,
            crc: writer.crc.finalize(),
            size,
        })
    }
}

impl Default for SmallEntryPreparer {
    fn default() -> Self {
        Self::new()
    }
}

impl<W: Write> ArchiveWriter<W> {
    /// Append an opaque result created by SmallEntryPreparer. Name limits,
    /// actual compressed byte counts and descriptors remain in the ZIP writer.
    pub fn add_prepared_small(
        &mut self,
        name: &str,
        prepared: PreparedSmallEntry,
        control: &dyn Fn(u64) -> bool,
    ) -> Result<u64, FormatError> {
        if self.failed {
            return Err(FormatError::WriterFailed);
        }
        let result = (|| {
            if !control(0) {
                return Err(FormatError::Cancelled);
            }
            let name = self.reserve_name(name, false)?;
            let (mut entry, _) = self
                .inner
                .new_file(name.as_str())
                .compression_method(CompressionMethod::DEFLATE)
                .unix_permissions(0o100644)
                .start()?;
            let (prefix, ending) = prepared.encoded.split_at(prepared.sync_end);
            for chunk in prefix.chunks(CHUNK) {
                if !control(0) {
                    return Err(FormatError::Cancelled);
                }
                entry.write_all(chunk)?;
            }
            // Preserve the real underlying sink flush at the same codec
            // byte boundary, before the terminal DEFLATE bytes/descriptor.
            entry.flush()?;
            for chunk in ending.chunks(CHUNK) {
                if !control(0) {
                    return Err(FormatError::Cancelled);
                }
                entry.write_all(chunk)?;
            }
            if !control(0) {
                return Err(FormatError::Cancelled);
            }
            entry.finish(rawzip::DataDescriptorOutput::new(
                prepared.crc,
                prepared.size,
            ))?;
            Ok(prepared.size)
        })();
        if result.is_err() {
            self.failed = true;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prepared_payloads_match_original_and_limits() {
        let mut preparer = SmallEntryPreparer::new();
        for size in [0, 1, 4096, 65535, 65536] {
            let data = (0..size).map(|i| (i % 251) as u8).collect::<Vec<_>>();
            let mut ordinary = ArchiveWriter::new(Vec::new());
            ordinary
                .add_entry("file", WriteMethod::Deflate, &mut data.as_slice(), &|_| {
                    true
                })
                .unwrap();
            let mut parallel = ArchiveWriter::new(Vec::new());
            let prepared = preparer
                .prepare(&mut data.as_slice(), size as u64, &|_| true)
                .unwrap();
            parallel
                .add_prepared_small("file", prepared, &|_| true)
                .unwrap();
            assert_eq!(ordinary.finish().unwrap(), parallel.finish().unwrap());
        }
        assert!(preparer
            .prepare(&mut &[0u8; 1][..], 65537, &|_| true)
            .is_err());
        assert!(preparer.prepare(&mut &[0u8; 2][..], 1, &|_| true).is_err());
        assert!(preparer.prepare(&mut &[0u8; 1][..], 2, &|_| true).is_err());
        assert!(matches!(
            preparer.prepare(&mut &[0u8; 1][..], 1, &|_| false),
            Err(FormatError::Cancelled)
        ));
        let prepared = preparer.prepare(&mut &[0u8; 1][..], 1, &|_| true).unwrap();
        let mut writer = ArchiveWriter::new(Vec::new());
        assert!(matches!(
            writer.add_prepared_small("file", prepared, &|_| false),
            Err(FormatError::Cancelled)
        ));
        assert!(matches!(writer.finish(), Err(FormatError::WriterFailed)));
    }
}

#[cfg(test)]
mod flush_tests {
    use super::*;
    struct BadFlush;
    impl Write for BadFlush {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("real sink flush failed"))
        }
    }
    #[test]
    fn prepared_write_propagates_real_sink_flush_failure_and_poison() {
        let mut encoder = SmallEntryPreparer::new();
        let data = b"ordinary test bytes";
        let prepared = encoder
            .prepare(&mut data.as_slice(), data.len() as u64, &|_| true)
            .unwrap();
        assert!(prepared.sync_end > 0 && prepared.sync_end < prepared.encoded.len());
        let mut writer = ArchiveWriter::new(BadFlush);
        let error = writer
            .add_prepared_small("file", prepared, &|_| true)
            .unwrap_err();
        assert!(error.to_string().contains("real sink flush failed"));
        assert!(matches!(writer.finish(), Err(FormatError::WriterFailed)));
    }
}

#[cfg(test)]
mod fragmented_tests {
    use super::*;
    struct OneByte<'a>(&'a [u8]);
    impl Read for OneByte<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.0[0];
            self.0 = &self.0[1..];
            Ok(1)
        }
    }
    #[test]
    fn fragmented_incompressible_unicode_entry_matches_ordinary() {
        let mut state = 0x51EF_2830u32;
        let data = (0..4097)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect::<Vec<_>>();
        let name = "dossier/źródło-文.bin";
        let mut ordinary = ArchiveWriter::new(Vec::new());
        ordinary
            .add_entry(name, WriteMethod::Deflate, &mut OneByte(&data), &|_| true)
            .unwrap();
        let mut encoder = SmallEntryPreparer::new();
        let prepared = encoder
            .prepare(&mut OneByte(&data), data.len() as u64, &|_| true)
            .unwrap();
        let mut parallel = ArchiveWriter::new(Vec::new());
        parallel
            .add_prepared_small(name, prepared, &|_| true)
            .unwrap();
        assert_eq!(ordinary.finish().unwrap(), parallel.finish().unwrap());
    }
}

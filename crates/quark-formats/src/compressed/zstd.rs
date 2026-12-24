//! Opt-in strict Zstandard streams. Exact dependency graph is pinned; native
//! compatibility and full staged application integration are separate gates.
use super::*;
use ::zstd::stream::raw::{DParameter, Decoder, Operation};
use std::io::{Chain, Cursor};

/// A Zstandard frame checksum is optional. Never report one as verified
/// when the source frame does not actually carry it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ZstdIntegrity {
    FrameChecksumVerified,
    CompleteFrameNoChecksum,
}
const WINDOW_LOG_MAX: u32 = 27;

type ZInput<R> = BufReader<Take<Chain<Cursor<[u8; 5]>, R>>>;
/// Strict ordinary single-frame Zstandard reader. Additional frames,
/// skippable/legacy formats and external dictionaries are unsupported.
struct ZstdReader<'a, R: Read> {
    input: ZInput<R>,
    decoder: Decoder<'static>,
    checksum: bool,
    decoded: u64,
    limit: u64,
    control: &'a dyn Fn() -> bool,
    finished: bool,
    failed: bool,
}
impl<'a, R: Read> ZstdReader<'a, R> {
    pub fn new(
        mut input: R,
        input_len: u64,
        max_decoded: u64,
        control: &'a dyn Fn() -> bool,
    ) -> io::Result<Self> {
        poll(control)?;
        bounds(input_len, max_decoded)?;
        if input_len < 5 {
            return Err(invalid("incomplete zstd frame"));
        }
        let mut prefix = [0; 5];
        input.read_exact(&mut prefix)?;
        // Only standard Zstandard frames. The decoder validates the full
        // frame header and stream, not this initial identification alone.
        if prefix[..4] != [0x28, 0xb5, 0x2f, 0xfd] {
            return Err(invalid("unsupported zstd frame type"));
        }
        if prefix[4] & 3 != 0 {
            return Err(invalid("zstd dictionary ID fields are unsupported"));
        }
        let checksum = prefix[4] & 4 != 0;
        let mut decoder = Decoder::new()?;
        decoder.set_parameter(DParameter::WindowLogMax(WINDOW_LOG_MAX))?;
        let input =
            BufReader::with_capacity(BLOCK, Cursor::new(prefix).chain(input).take(input_len));
        Ok(Self {
            input,
            decoder,
            checksum,
            decoded: 0,
            limit: max_decoded,
            control,
            finished: false,
            failed: false,
        })
    }
    pub fn verified(&self) -> Option<(u64, ZstdIntegrity)> {
        if !self.finished || self.failed {
            return None;
        }
        Some((
            self.decoded,
            if self.checksum {
                ZstdIntegrity::FrameChecksumVerified
            } else {
                ZstdIntegrity::CompleteFrameNoChecksum
            },
        ))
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
            let status = self
                .decoder
                .run_on_buffers(self.input.fill_buf()?, output)?;
            if status.bytes_written as u64 > remaining {
                return Err(invalid("zstd decoded size budget exceeded"));
            }
            self.input.consume(status.bytes_read);
            poll(self.control)?;
            self.decoded += status.bytes_written as u64;
            if status.remaining == 0 {
                if !self.input.fill_buf()?.is_empty() {
                    return Err(invalid(
                        "additional zstd frames or trailing bytes are unsupported",
                    ));
                }
                if self.input.get_ref().limit() != 0 {
                    return Err(invalid("compressed source ended early"));
                }
                poll(self.control)?;
                self.finished = true;
                return Ok(status.bytes_written);
            }
            if status.bytes_read == 0 && status.bytes_written == 0 {
                return Err(invalid("truncated or stalled zstd stream"));
            }
            if status.bytes_written > 0 {
                return Ok(status.bytes_written);
            }
        }
    }
}
impl<R: Read> Read for ZstdReader<'_, R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.failed {
            return Err(invalid("zstd reader failed"));
        }
        let result = self.read_checked(b);
        if result.is_err() {
            self.failed = true;
        }
        result
    }
}
impl CompressedSource {
    /// Recognize and bound an ordinary complete frame header with the pinned
    /// reference parser. Header claims are not verified logical output size.
    pub fn probe_zstd(
        &self,
        max_decoded: u64,
        control: &dyn Fn() -> bool,
    ) -> Result<(), FormatError> {
        self.ensure_source_unchanged()?;
        let result = (|| -> io::Result<()> {
            poll(control)?;
            bounds(self.stamp.len, max_decoded)?;
            let mut input = Positioned {
                reader: self.handle.try_clone()?.into(),
                pos: 0,
            };
            let mut prefix = [0u8; 18];
            let n = self.stamp.len.min(prefix.len() as u64) as usize;
            if n < 5 {
                return Err(invalid("incomplete zstd frame header"));
            }
            input.read_exact(&mut prefix[..n])?;
            if prefix[..4] != [0x28, 0xb5, 0x2f, 0xfd] || prefix[4] & 3 != 0 {
                return Err(invalid("unsupported zstd frame profile"));
            }
            use ::zstd::zstd_safe::{get_frame_content_size, get_frame_header, FrameHeaderStatus};
            let header = match get_frame_header(&prefix[..n])
                .map_err(|_| invalid("invalid zstd frame header"))?
            {
                FrameHeaderStatus::Complete(h) => h,
                FrameHeaderStatus::Incomplete { .. } => {
                    return Err(invalid("incomplete zstd frame header"))
                }
            };
            if header.dictID != 0 || header.windowSize > (1u64 << WINDOW_LOG_MAX) {
                return Err(invalid("zstd dictionary or window exceeds policy"));
            }
            if get_frame_content_size(&prefix[..n])
                .map_err(|_| invalid("invalid zstd frame size field"))?
                .is_some_and(|size| size > max_decoded)
            {
                return Err(invalid("zstd claimed decoded size exceeds budget"));
            }
            poll(control)
        })();
        self.ensure_source_unchanged()?;
        if !control() {
            return Err(FormatError::Cancelled);
        }
        result.map_err(FormatError::Io)
    }

    pub fn with_zstd<T>(
        &self,
        max_decoded: u64,
        control: &dyn Fn() -> bool,
        consume: impl FnOnce(&mut dyn Read) -> io::Result<T>,
    ) -> Result<(T, u64, ZstdIntegrity), FormatError> {
        self.ensure_source_unchanged()?;
        let result = (|| -> io::Result<(T, u64, ZstdIntegrity)> {
            let input = Positioned {
                reader: self.handle.try_clone()?.into(),
                pos: 0,
            };
            let mut reader = ZstdReader::new(input, self.stamp.len, max_decoded, control)?;
            let value = consume(&mut reader)?;
            let mut one = [0];
            if reader.read(&mut one)? != 0 {
                return Err(invalid(
                    "consumer did not validate the complete zstd stream",
                ));
            }
            let (len, integrity) = reader
                .verified()
                .ok_or_else(|| invalid("zstd stream not complete"))?;
            Ok((value, len, integrity))
        })();
        self.ensure_source_unchanged()?;
        if !control() {
            return Err(FormatError::Cancelled);
        }
        result.map_err(FormatError::Io)
    }
    pub fn copy_zstd(
        &self,
        max_decoded: u64,
        output: &mut dyn Write,
        control: &dyn Fn() -> bool,
        accept: &dyn Fn(u64) -> bool,
    ) -> Result<(u64, ZstdIntegrity), FormatError> {
        let (_, n, integrity) = self.with_zstd(max_decoded, control, |reader| {
            copy_complete(reader, output, control, accept)
        })?;
        Ok((n, integrity))
    }
}
/// Checksummed deterministic single-frame writer at level3. Outer staging and
/// exact source observations remain the responsibility of the caller.
pub struct ZstdWriter<'a, W: Write> {
    inner: ::zstd::stream::write::Encoder<'static, BoundedOutput<'a, W>>,
    decoded: u64,
    limit: u64,
    control: &'a dyn Fn() -> bool,
    failed: bool,
}
impl<'a, W: Write> ZstdWriter<'a, W> {
    pub fn new(output: W, max_decoded: u64, control: &'a dyn Fn() -> bool) -> io::Result<Self> {
        poll(control)?;
        bounds(0, max_decoded)?;
        let mut inner =
            ::zstd::stream::write::Encoder::new(BoundedOutput::new(output, control), 3)?;
        inner.include_checksum(true)?;
        inner.window_log(23)?;
        Ok(Self {
            inner,
            decoded: 0,
            limit: max_decoded,
            control,
            failed: false,
        })
    }
    pub fn finish(self) -> io::Result<W> {
        if self.failed {
            return Err(invalid("zstd writer failed"));
        }
        poll(self.control)?;
        self.inner.finish()?.finish()
    }
}
impl<W: Write> Write for ZstdWriter<'_, W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.failed {
            return Err(invalid("zstd writer failed"));
        }
        let result = (|| {
            poll(self.control)?;
            let n = b.len().min(BLOCK);
            if n as u64 > self.limit - self.decoded {
                return Err(invalid("zstd input size budget exceeded"));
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
            return Err(invalid("zstd writer failed"));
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
    #[test]
    fn bounded_cancelled_incomplete_and_additional_frame() {
        use std::cell::Cell;
        let data = b"ordinary zstandard fixture";
        let mut writer = ZstdWriter::new(Vec::new(), data.len() as u64, &|| true).unwrap();
        writer.write_all(data).unwrap();
        let frame = writer.finish().unwrap();
        let mut reader =
            ZstdReader::new(frame.as_slice(), frame.len() as u64, 1, &|| true).unwrap();
        assert!(reader.read_to_end(&mut Vec::new()).is_err());
        assert!(reader.verified().is_none());
        let truncated = &frame[..frame.len() - 1];
        let mut reader = ZstdReader::new(truncated, truncated.len() as u64, 100, &|| true).unwrap();
        assert!(reader.read_to_end(&mut Vec::new()).is_err());
        assert!(reader.verified().is_none());
        let multi = [frame.as_slice(), frame.as_slice()].concat();
        let mut reader =
            ZstdReader::new(multi.as_slice(), multi.len() as u64, 100, &|| true).unwrap();
        assert!(reader.read_to_end(&mut Vec::new()).is_err());
        assert!(reader.verified().is_none());
        let live = Cell::new(true);
        let control = || live.get();
        let mut reader =
            ZstdReader::new(frame.as_slice(), frame.len() as u64, 100, &control).unwrap();
        live.set(false);
        assert!(reader.read(&mut [0u8; 1]).is_err());
        assert!(reader.verified().is_none());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ordinary.zst");
        fs::write(&path, &frame).unwrap();
        let source = CompressedSource::open(&path, &|| true).unwrap();
        let mut rejected = Vec::new();
        assert!(source
            .copy_zstd(100, &mut rejected, &|| true, &|_| false)
            .is_err());
        assert!(rejected.is_empty());
        assert!(source.with_zstd(100, &|| true, |_| Ok(())).is_err());
        let mut writer = ZstdWriter::new(Vec::new(), 1, &|| true).unwrap();
        assert!(writer.write_all(data).is_err());
        assert!(writer.finish().is_err());
    }
    #[test]
    fn ordinary_roundtrip_and_checksum_label() {
        for data in [
            Vec::new(),
            b"ordinary zstd".to_vec(),
            (0..190000).map(|n| (n % 251) as u8).collect(),
        ] {
            let mut writer = ZstdWriter::new(Vec::new(), data.len() as u64, &|| true).unwrap();
            writer.write_all(&data).unwrap();
            let frame = writer.finish().unwrap();
            assert_eq!(::zstd::stream::decode_all(frame.as_slice()).unwrap(), data);
            let mut reader = ZstdReader::new(
                frame.as_slice(),
                frame.len() as u64,
                data.len() as u64,
                &|| true,
            )
            .unwrap();
            let mut out = Vec::new();
            reader.read_to_end(&mut out).unwrap();
            assert_eq!(out, data);
            assert_eq!(
                reader.verified(),
                Some((data.len() as u64, ZstdIntegrity::FrameChecksumVerified))
            );
            let mut encoder = ::zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
            encoder.include_checksum(false).unwrap();
            encoder.write_all(&data).unwrap();
            let frame = encoder.finish().unwrap();
            let mut reader = ZstdReader::new(
                frame.as_slice(),
                frame.len() as u64,
                data.len() as u64,
                &|| true,
            )
            .unwrap();
            let mut out = Vec::new();
            reader.read_to_end(&mut out).unwrap();
            assert_eq!(out, data);
            assert_eq!(
                reader.verified(),
                Some((data.len() as u64, ZstdIntegrity::CompleteFrameNoChecksum))
            );
        }
    }
}

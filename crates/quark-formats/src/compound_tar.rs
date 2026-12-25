//! Ordinary compound TAR containers. Decode exactly once into bounded,
//! immutable private memory only after the complete outer frame is verified.
//! No temporary plaintext files, no path extraction and no per-file CRC claims.
use super::{
    compressed::{CompressedSource, GzipWriter},
    tar::{MemoryTar, TarEntry, MAX_COMPOUND_DECODED},
    EntryId, FormatError,
};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

const BLOCK: usize = 64 * 1024;
pub const MAX_DECODED_TAR: u64 = MAX_COMPOUND_DECODED as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompoundFormat {
    TarGzip,
    TarZstd,
}
impl CompoundFormat {
    pub fn available(self) -> bool {
        match self {
            Self::TarGzip => true,
            Self::TarZstd => cfg!(feature = "zstd-streams"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompoundIntegrity {
    /// CRC and ISIZE of the entire gzip member were checked, not individual
    /// TAR files. Plain TAR is structural only.
    GzipCrcAndSize,
    /// The entire Zstandard frame checksum was present and checked.
    ZstdFrameChecksum,
    /// Complete Zstandard frame, with no frame checksum in the source.
    ZstdFrameNoChecksum,
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
fn collect_bounded(
    reader: &mut dyn Read,
    limit: usize,
    control: &dyn Fn() -> bool,
) -> io::Result<Vec<u8>> {
    if limit > MAX_COMPOUND_DECODED {
        return Err(invalid("compound TAR memory limit"));
    }
    let mut output = Vec::new();
    let mut buffer = [0u8; BLOCK];
    loop {
        if !control() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "operation cancelled",
            ));
        }
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        let next = output
            .len()
            .checked_add(n)
            .filter(|&n| n <= limit)
            .ok_or_else(|| invalid("compound TAR decoded limit exceeded"))?;
        if next > output.capacity() {
            // Geometric growth, but never request capacity beyond the explicit
            // cap. This bounds allocation rather than trusting input hints.
            let target = output.capacity().saturating_mul(2).max(next).min(limit);
            output
                .try_reserve_exact(target - output.len())
                .map_err(|_| invalid("compound TAR memory allocation"))?;
            if output.capacity() > limit {
                return Err(invalid("compound TAR memory allocation exceeds limit"));
            }
        }
        if !control() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "operation cancelled",
            ));
        }
        output.extend_from_slice(&buffer[..n]);
    }
    if !control() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "operation cancelled",
        ));
    }
    Ok(output)
}

/// Retains the original compressed file for the session lifetime. The decoded
/// archive is private, immutable, and never passed to a destination/provenance
/// routine. Every operation must observe original source freshness.
pub struct CompoundTarArchive {
    source: CompressedSource,
    inner: MemoryTar,
    integrity: CompoundIntegrity,
}
impl CompoundTarArchive {
    pub fn open(
        path: &Path,
        format: CompoundFormat,
        control: &dyn Fn() -> bool,
    ) -> Result<Self, FormatError> {
        Self::open_bounded(path, format, MAX_COMPOUND_DECODED, control)
    }
    fn open_bounded(
        path: &Path,
        format: CompoundFormat,
        limit: usize,
        control: &dyn Fn() -> bool,
    ) -> Result<Self, FormatError> {
        if limit > MAX_COMPOUND_DECODED {
            return Err(FormatError::Io(invalid("compound TAR memory limit")));
        }
        if !format.available() {
            return Err(FormatError::Io(io::Error::new(
                io::ErrorKind::Unsupported,
                "Zstandard compound TAR support is not enabled",
            )));
        }
        let source = CompressedSource::open(path, control)?;
        let (bytes, count, integrity) = match format {
            CompoundFormat::TarGzip => {
                let (bytes, count) = source.with_gzip(limit as u64, control, |reader| {
                    collect_bounded(reader, limit, control)
                })?;
                (bytes, count, CompoundIntegrity::GzipCrcAndSize)
            }
            CompoundFormat::TarZstd => {
                #[cfg(feature = "zstd-streams")]
                {
                    use super::compressed::ZstdIntegrity;
                    let (bytes, count, verified) =
                        source.with_zstd(limit as u64, control, |reader| {
                            collect_bounded(reader, limit, control)
                        })?;
                    let integrity = match verified {
                        ZstdIntegrity::FrameChecksumVerified => {
                            CompoundIntegrity::ZstdFrameChecksum
                        }
                        ZstdIntegrity::CompleteFrameNoChecksum => {
                            CompoundIntegrity::ZstdFrameNoChecksum
                        }
                    };
                    (bytes, count, integrity)
                }
                #[cfg(not(feature = "zstd-streams"))]
                return Err(FormatError::Io(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Zstandard compound TAR support is not enabled",
                )));
            }
        };
        // The outer decoder verified complete exact terminal consumption before
        // returning bytes. Now and only now parse the entire inner TAR stream.
        if bytes.len() as u64 != count {
            return Err(FormatError::Io(invalid(
                "compound TAR decoded size mismatch",
            )));
        }
        source.ensure_source_unchanged()?;
        let inner = MemoryTar::from_decoded(bytes, &|_| control());
        source.ensure_source_unchanged()?;
        if !control() {
            return Err(FormatError::Cancelled);
        }
        Ok(Self {
            source,
            inner: inner?,
            integrity,
        })
    }

    /// The original held compressed source, solely for provenance handling by
    /// the core. Caller must bracket use with ensure_source_unchanged.
    pub fn source_file(&self) -> &File {
        self.source.source_file()
    }
    pub fn source_path(&self) -> &Path {
        self.source.path()
    }
    pub fn source_size(&self) -> u64 {
        self.source.compressed_len()
    }
    /// Counts the full retained decoded buffer and parsed entry capacity.
    pub fn retained_heap_bytes(&self) -> usize {
        self.source
            .retained_heap_bytes()
            .saturating_add(self.inner.retained_heap_bytes())
    }
    /// Immediate guarded view; includes actual outer integrity, never an
    /// independent per-file checksum. Freshness checked on both exit paths.
    pub fn with_entries_and_integrity<T>(
        &self,
        visit: impl FnOnce(&[TarEntry], CompoundIntegrity) -> io::Result<T>,
    ) -> Result<T, FormatError> {
        self.ensure_source_unchanged()?;
        let result = visit(self.inner.entries(), self.integrity);
        self.ensure_source_unchanged()?;
        result.map_err(FormatError::Io)
    }
    pub fn ensure_source_unchanged(&self) -> Result<(), FormatError> {
        self.source.ensure_source_unchanged()
    }
    pub fn integrity(&self) -> Result<CompoundIntegrity, FormatError> {
        self.ensure_source_unchanged()?;
        let integrity = self.integrity;
        self.ensure_source_unchanged()?;
        Ok(integrity)
    }
    /// The borrow cannot leave the callback. A freshness check happens after
    /// the callback even if it returned a failure.
    pub fn with_entries<T>(
        &self,
        visit: impl FnOnce(&[TarEntry]) -> io::Result<T>,
    ) -> Result<T, FormatError> {
        self.ensure_source_unchanged()?;
        let result = visit(self.inner.entries());
        self.ensure_source_unchanged()?;
        result.map_err(FormatError::Io)
    }
    pub fn copy_entry(
        &self,
        id: EntryId,
        out: &mut dyn Write,
        control: &dyn Fn(u64) -> bool,
    ) -> Result<u64, FormatError> {
        self.ensure_source_unchanged()?;
        let result = self.inner.copy_entry(id, out, control);
        self.ensure_source_unchanged()?;
        result.map_err(FormatError::Io)
    }
    pub fn preview_entry(
        &self,
        id: EntryId,
        max: usize,
        control: &dyn Fn(u64) -> bool,
    ) -> Result<Vec<u8>, FormatError> {
        self.ensure_source_unchanged()?;
        let result = self.inner.preview_entry(id, max, control);
        self.ensure_source_unchanged()?;
        result.map_err(FormatError::Io)
    }
}

enum OutputCodec<'a, W: Write> {
    Gzip(GzipWriter<'a, W>),
    #[cfg(feature = "zstd-streams")]
    Zstd(super::compressed::ZstdWriter<'a, W>),
}
/// Bounded output of a complete, ordinary TAR stream. The caller must finish
/// the inner TarWriter before finishing this outer compression stream, then
/// use the existing exclusively staged publisher. The cap matches the reader.
pub struct CompoundTarWriter<'a, W: Write> {
    codec: OutputCodec<'a, W>,
}
impl<'a, W: Write> CompoundTarWriter<'a, W> {
    pub fn new(out: W, format: CompoundFormat, control: &'a dyn Fn() -> bool) -> io::Result<Self> {
        let codec = match format {
            CompoundFormat::TarGzip => {
                OutputCodec::Gzip(GzipWriter::new(out, MAX_DECODED_TAR, control)?)
            }
            CompoundFormat::TarZstd => {
                #[cfg(feature = "zstd-streams")]
                {
                    OutputCodec::Zstd(super::compressed::ZstdWriter::new(
                        out,
                        MAX_DECODED_TAR,
                        control,
                    )?)
                }
                #[cfg(not(feature = "zstd-streams"))]
                {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "Zstandard compound TAR support is not enabled",
                    ));
                }
            }
        };
        Ok(Self { codec })
    }
    pub fn finish(self) -> io::Result<W> {
        match self.codec {
            OutputCodec::Gzip(writer) => writer.finish(),
            #[cfg(feature = "zstd-streams")]
            OutputCodec::Zstd(writer) => writer.finish(),
        }
    }
}
impl<W: Write> Write for CompoundTarWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match &mut self.codec {
            OutputCodec::Gzip(writer) => writer.write(buf),
            #[cfg(feature = "zstd-streams")]
            OutputCodec::Zstd(writer) => writer.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match &mut self.codec {
            OutputCodec::Gzip(writer) => writer.flush(),
            #[cfg(feature = "zstd-streams")]
            OutputCodec::Zstd(writer) => writer.flush(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tar::{EntryType, TarWriter};

    fn ordinary_tar() -> Vec<u8> {
        let mut tar = TarWriter::new_pax(Vec::new());
        tar.add(
            "folder/",
            EntryType::Directory,
            0,
            &mut io::empty(),
            &|_| true,
        )
        .unwrap();
        tar.add(
            "folder/café.txt",
            EntryType::Regular,
            5,
            &mut &b"hello"[..],
            &|_| true,
        )
        .unwrap();
        tar.finish().unwrap()
    }
    #[test]
    fn bounded_unknown_actual_size() {
        let data = [b'x'; 128];
        assert_eq!(
            collect_bounded(&mut &data[..127], 128, &|| true)
                .unwrap()
                .len(),
            127
        );
        assert_eq!(
            collect_bounded(&mut &data[..], 128, &|| true)
                .unwrap()
                .len(),
            128
        );
        assert!(collect_bounded(&mut &data[..], 127, &|| true).is_err());
        assert!(collect_bounded(&mut &data[..], 128, &|| false).is_err());
    }

    fn verify_ordinary(path: &Path, format: CompoundFormat, integrity: CompoundIntegrity) {
        let archive = CompoundTarArchive::open(path, format, &|| true).unwrap();
        assert_eq!(archive.integrity().unwrap(), integrity);
        archive
            .with_entries(|entries| {
                assert_eq!(entries.len(), 2);
                assert_eq!(entries[1].raw_name, "folder/café.txt".as_bytes());
                Ok(())
            })
            .unwrap();
        assert_eq!(
            archive.preview_entry(EntryId(1), 2, &|_| true).unwrap(),
            b"he"
        );
        let mut restored = Vec::new();
        assert_eq!(
            archive
                .copy_entry(EntryId(1), &mut restored, &|_| true)
                .unwrap(),
            5
        );
        assert_eq!(restored, b"hello");
        assert!(archive
            .copy_entry(EntryId(1), &mut io::sink(), &|_| false)
            .is_err());
    }
    #[test]
    fn ordinary_gzip_compound() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("ordinary.tar.gz");
        let mut writer = CompoundTarWriter::new(
            File::create(&path).unwrap(),
            CompoundFormat::TarGzip,
            &|| true,
        )
        .unwrap();
        writer.write_all(&ordinary_tar()).unwrap();
        writer.finish().unwrap();
        verify_ordinary(
            &path,
            CompoundFormat::TarGzip,
            CompoundIntegrity::GzipCrcAndSize,
        );
        assert!(CompoundTarArchive::open(&path, CompoundFormat::TarGzip, &|| false).is_err());
        let full_size = ordinary_tar().len();
        assert!(CompoundTarArchive::open_bounded(
            &path,
            CompoundFormat::TarGzip,
            full_size,
            &|| true
        )
        .is_ok());
        assert!(CompoundTarArchive::open_bounded(
            &path,
            CompoundFormat::TarGzip,
            full_size - 1,
            &|| true
        )
        .is_err());
        let incomplete = d.path().join("incomplete.tar.gz");
        let mut frame = std::fs::read(&path).unwrap();
        frame.pop();
        std::fs::write(&incomplete, frame).unwrap();
        assert!(CompoundTarArchive::open(&incomplete, CompoundFormat::TarGzip, &|| true).is_err());
        let not_tar = d.path().join("ordinary-text.gz");
        let mut writer = CompoundTarWriter::new(
            File::create(&not_tar).unwrap(),
            CompoundFormat::TarGzip,
            &|| true,
        )
        .unwrap();
        writer
            .write_all(b"ordinary text, not a TAR archive")
            .unwrap();
        writer.finish().unwrap();
        assert!(CompoundTarArchive::open(&not_tar, CompoundFormat::TarGzip, &|| true).is_err());
    }
    #[cfg(feature = "zstd-streams")]
    #[test]
    fn ordinary_zstd_compound() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("ordinary.tar.zst");
        let mut writer = CompoundTarWriter::new(
            File::create(&path).unwrap(),
            CompoundFormat::TarZstd,
            &|| true,
        )
        .unwrap();
        writer.write_all(&ordinary_tar()).unwrap();
        writer.finish().unwrap();
        verify_ordinary(
            &path,
            CompoundFormat::TarZstd,
            CompoundIntegrity::ZstdFrameChecksum,
        );
    }
    #[cfg(feature = "zstd-streams")]
    #[test]
    fn ordinary_zstd_without_frame_checksum() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("ordinary-no-checksum.tar.zst");
        let mut writer =
            ::zstd::stream::write::Encoder::new(File::create(&path).unwrap(), 3).unwrap();
        writer.include_checksum(false).unwrap();
        writer.write_all(&ordinary_tar()).unwrap();
        writer.finish().unwrap();
        verify_ordinary(
            &path,
            CompoundFormat::TarZstd,
            CompoundIntegrity::ZstdFrameNoChecksum,
        );
    }
}

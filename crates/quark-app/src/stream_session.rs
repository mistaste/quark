//! Single-file GZIP/Zstandard service. The existing ZIP and TAR sessions retain
//! their own semantics. A stream header does not prove a decoded length or CRC.
use super::*;
use quark_formats::compressed::{CompressedSource, GzipWriter};
#[cfg(feature = "zstd-streams")]
use quark_formats::compressed::{ZstdIntegrity, ZstdWriter};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamFormat {
    Gzip,
    Zstd,
}
impl StreamFormat {
    pub fn is_available(self) -> bool {
        match self {
            Self::Gzip => true,
            Self::Zstd => cfg!(feature = "zstd-streams"),
        }
    }
    fn suffixes(self) -> &'static [&'static str] {
        match self {
            Self::Gzip => &[".gz", ".gzip"],
            Self::Zstd => &[".zst", ".zstd"],
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamEntry {
    pub id: u64,
    pub raw_name: Vec<u8>,
    pub compressed_size: u64,
    pub logical_size: Option<u64>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamIntegrity {
    GzipChecksumAndSizeVerified,
    ZstdFrameChecksumVerified,
    ZstdCompleteFrameNoChecksum,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamVerification {
    pub bytes: u64,
    pub integrity: StreamIntegrity,
}
#[derive(Debug)]
pub struct StreamExtraction {
    pub publication: quark_core::FilePublication,
    pub integrity: StreamIntegrity,
}
pub struct StreamSession {
    source: CompressedSource,
    format: StreamFormat,
    entry: StreamEntry,
}
fn payload_name(path: &Path, format: StreamFormat) -> Result<Vec<u8>> {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| err("Compressed source needs a UTF-8 file name"))?;
    let lower = filename.to_ascii_lowercase();
    if [
        ".tar.gz",
        ".tar.gzip",
        ".tgz",
        ".tar.zst",
        ".tar.zstd",
        ".tzst",
    ]
    .iter()
    .any(|suffix| lower.ends_with(*suffix))
    {
        return Err(err(
            "Compound TAR compression is not supported by the single-stream service",
        ));
    }
    let suffix = format
        .suffixes()
        .iter()
        .find(|suffix| lower.ends_with(**suffix))
        .ok_or_else(|| err("Source extension does not match single-stream format"))?;
    let name = &filename[..filename.len() - suffix.len()];
    if name.is_empty() {
        return Err(err("Compressed source needs a nonempty payload name"));
    }
    let raw_name = name.as_bytes().to_vec();
    quark_core::plan(
        &[InputEntry {
            id: 0,
            raw_name: raw_name.clone(),
            size: 0,
            kind: EntryKind::File,
        }],
        Limits::default(),
    )
    .map_err(err)?;
    Ok(raw_name)
}
impl StreamSession {
    pub fn open(path: &Path, format: StreamFormat, control: &Control) -> Result<Self> {
        control.check()?;
        if !format.is_available() {
            return Err(err("Zstandard support is not enabled"));
        }
        let raw_name = payload_name(path, format)?;
        let source = CompressedSource::open(path, &|| control.ready()).map_err(err)?;
        match format {
            StreamFormat::Gzip => source.probe_gzip(&|| control.ready()).map_err(err)?,
            StreamFormat::Zstd => {
                #[cfg(feature = "zstd-streams")]
                source
                    .probe_zstd(Limits::default().max_file_bytes, &|| control.ready())
                    .map_err(err)?;
                #[cfg(not(feature = "zstd-streams"))]
                return Err(err("Zstandard support is not enabled"));
            }
        }
        control.check()?;
        let entry = StreamEntry {
            id: 0,
            raw_name,
            compressed_size: source.compressed_len(),
            logical_size: None,
        };
        Ok(Self {
            source,
            format,
            entry,
        })
    }
    pub fn source(&self) -> &Path {
        self.source.path()
    }
    pub fn format(&self) -> StreamFormat {
        self.format
    }
    pub fn entry(&self) -> &StreamEntry {
        &self.entry
    }
    pub(super) fn check_source(&self, control: &Control) -> Result<()> {
        control.check()?;
        self.source.ensure_source_unchanged().map_err(err)?;
        control.check()
    }
    pub(super) fn retained_heap_bytes(&self) -> usize {
        self.source
            .retained_heap_bytes()
            .saturating_add(self.entry.raw_name.capacity())
    }
    fn copy(
        &self,
        out: &mut dyn Write,
        control: &Control,
        accept: &dyn Fn(u64) -> bool,
    ) -> Result<StreamVerification> {
        let cap = Limits::default().max_file_bytes;
        control.note_plan(1, None);
        let member = control.begin_member(&self.entry.raw_name, None);
        let mut counted = CountWriter {
            sink: out,
            control,
            member: Some(&member),
        };
        let result = match self.format {
            StreamFormat::Gzip => {
                let bytes = self
                    .source
                    .copy_gzip(cap, &mut counted, &|| control.ready(), accept)
                    .map_err(err)?;
                Ok(StreamVerification {
                    bytes,
                    integrity: StreamIntegrity::GzipChecksumAndSizeVerified,
                })
            }
            StreamFormat::Zstd => {
                #[cfg(feature = "zstd-streams")]
                {
                    let (bytes, integrity) = self
                        .source
                        .copy_zstd(cap, &mut counted, &|| control.ready(), accept)
                        .map_err(err)?;
                    let integrity = match integrity {
                        ZstdIntegrity::FrameChecksumVerified => {
                            StreamIntegrity::ZstdFrameChecksumVerified
                        }
                        ZstdIntegrity::CompleteFrameNoChecksum => {
                            StreamIntegrity::ZstdCompleteFrameNoChecksum
                        }
                    };
                    Ok(StreamVerification { bytes, integrity })
                }
                #[cfg(not(feature = "zstd-streams"))]
                Err(err("Zstandard support is not enabled"))
            }
        };
        if result.is_ok() {
            member.finish();
        }
        result
    }
    pub fn verify(&self, control: &Control) -> Result<StreamVerification> {
        control.check()?;
        self.copy(&mut io::sink(), control, &|_| control.ready())
    }
    pub fn extract_file(
        &self,
        id: u64,
        destination: &Path,
        control: &Control,
    ) -> Result<StreamExtraction> {
        if id != 0 {
            return Err(err("Unknown stream entry ID"));
        }
        control.check()?;
        self.source.ensure_source_unchanged().map_err(err)?;
        let (publication, integrity) = quark_core::extract_new_stream(
            quark_core::StreamInput {
                id,
                raw_name: &self.entry.raw_name,
                max_bytes: Limits::default().max_file_bytes,
            },
            &std::path::absolute(destination).map_err(err)?,
            control.cancellation(),
            Some((self.source.path(), self.source.source_file())),
            || {
                self.source
                    .ensure_source_unchanged()
                    .map_err(|e| e.to_string())
            },
            |_, out, gate| {
                let result = self.copy(out, control, gate).map_err(|e| e.to_string())?;
                Ok((result.bytes, result.integrity))
            },
        )
        .map_err(err)?;
        Ok(StreamExtraction {
            publication,
            integrity,
        })
    }
}
/// Create a single compressed regular file through the existing staged creation
/// transaction, not the extraction publisher. No archive-internal path metadata.
pub fn create_stream(
    input: &Path,
    destination: &Path,
    format: StreamFormat,
    control: &Control,
) -> Result<CreateResult> {
    control.check()?;
    if !format.is_available() {
        return Err(err("Zstandard support is not enabled"));
    }
    let output = std::path::absolute(destination).map_err(err)?;
    // The selected format must describe the created file; do not create a
    // misleading compound extension for an unvalidated raw payload.
    payload_name(&output, format)?;
    match fs::symlink_metadata(&output) {
        Ok(_) => return Err(err("Output already exists; choose a new file name")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(err(e)),
    };
    // Plan exactly the selected regular file; never recurse a directory
    // that might have replaced it between checks.
    let path = std::path::absolute(input).map_err(err)?;
    let meta = fs::symlink_metadata(&path).map_err(err)?;
    reject_link(&meta)?;
    if !meta.is_file() {
        return Err(err("Select one regular input file"));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| err("Input needs a UTF-8 file name"))?
        .to_owned();
    if name.len() > Limits::default().max_path_bytes
        || meta.len() > Limits::default().max_file_bytes
    {
        return Err(err("Input exceeds stream name or size budget"));
    }
    #[cfg(windows)]
    let identity = {
        let held = open_input_handle(&path)?;
        if !same_file(&meta, &held.metadata().map_err(err)?) {
            return Err(err("Input changed during planning"));
        }
        Some(file_identity(&held)?)
    };
    let source = Source {
        path,
        name,
        meta,
        #[cfg(windows)]
        identity,
    };
    let s = &source;
    let size = s.meta.len();
    let publication = quark_core::publish_new_file(&output, control.cancellation(), |file| {
        let result = (|| -> Result<()> {
            control.note_plan(1, Some(size));
            let member = control.begin_member(s.name.as_bytes(), Some(size));
            let mut src = open_regular(s)?;
            let mut bounded = BoundedReader {
                source: &mut src,
                control,
                remaining: size,
                member: Some(&member),
            };
            let keep = || control.ready();
            let n = match format {
                StreamFormat::Gzip => {
                    let mut writer =
                        GzipWriter::new(BufWriter::with_capacity(128 * 1024, file), size, &keep)
                            .map_err(err)?;
                    let n = io::copy(&mut bounded, &mut writer).map_err(err)?;
                    writer.finish().map_err(err)?;
                    n
                }
                StreamFormat::Zstd => {
                    #[cfg(feature = "zstd-streams")]
                    {
                        let mut writer = ZstdWriter::new(
                            BufWriter::with_capacity(128 * 1024, file),
                            size,
                            &keep,
                        )
                        .map_err(err)?;
                        let n = io::copy(&mut bounded, &mut writer).map_err(err)?;
                        writer.finish().map_err(err)?;
                        n
                    }
                    #[cfg(not(feature = "zstd-streams"))]
                    {
                        return Err(err("Zstandard support is not enabled"));
                    }
                }
            };
            if bounded.remaining != 0
                || n != size
                || !same_file(&s.meta, &src.metadata().map_err(err)?)
            {
                return Err(err("Input changed during compression"));
            }
            // Repeat the checked named-file observation before finishing the
            // creation callback, while the original regular handle is held.
            drop(open_regular(s)?);
            control.check()?;
            member.finish();
            Ok(())
        })();
        result.map_err(|e| e.to_string())
    })
    .map_err(err)?;
    Ok(CreateResult {
        destination: publication.destination,
        entries: 1,
        source_bytes: size,
        cleanup_warning: publication.cleanup_warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().canonicalize().unwrap();
        (d, p)
    }
    fn roundtrip(format: StreamFormat, extension: &str) {
        let (_d, root) = fixture();
        for (i, data) in [
            Vec::new(),
            b"ordinary stream bytes".to_vec(),
            (0..190000).map(|n| (n % 251) as u8).collect(),
        ]
        .into_iter()
        .enumerate()
        {
            let input = root.join(format!("data-{i}.bin"));
            let arc = root.join(format!("data-{i}.bin.{extension}"));
            fs::write(&input, &data).unwrap();
            let c = Control::default();
            let created = create_stream(&input, &arc, format, &c).unwrap();
            assert_eq!(created.source_bytes, data.len() as u64);
            assert_eq!(created.entries, 1);
            let session = StreamSession::open(&arc, format, &Control::default()).unwrap();
            assert_eq!(session.entry().raw_name, format!("data-{i}.bin").as_bytes());
            assert_eq!(session.entry().logical_size, None);
            assert_eq!(
                session.entry().compressed_size,
                fs::metadata(&arc).unwrap().len()
            );
            let c = Control::default();
            let checked = session.verify(&c).unwrap();
            assert_eq!(checked.bytes, data.len() as u64);
            assert_eq!(c.bytes(), data.len() as u64);
            assert_eq!(
                checked.integrity,
                match format {
                    StreamFormat::Gzip => StreamIntegrity::GzipChecksumAndSizeVerified,
                    StreamFormat::Zstd => StreamIntegrity::ZstdFrameChecksumVerified,
                }
            );
            let out = root.join(format!("out-{i}"));
            let c = Control::default();
            let result = session.extract_file(0, &out, &c).unwrap();
            assert_eq!(result.publication.bytes, data.len() as u64);
            assert_eq!(result.integrity, checked.integrity);
            assert_eq!(c.bytes(), data.len() as u64);
            assert_eq!(fs::read(&out).unwrap(), data);
            assert!(session.extract_file(0, &out, &Control::default()).is_err());
            assert_eq!(fs::read(&out).unwrap(), data);
            assert!(session
                .extract_file(1, &root.join("unknown"), &Control::default())
                .is_err());
        }
    }
    #[test]
    fn gzip_one_pass_and_unknown_size() {
        roundtrip(StreamFormat::Gzip, "gz");
    }
    #[cfg(feature = "zstd-streams")]
    #[test]
    fn zstd_one_pass_and_unknown_size() {
        roundtrip(StreamFormat::Zstd, "zst");
    }
    #[test]
    fn stream_wrong_profile_compound_and_failed_decode_never_publish() {
        let (_d, root) = fixture();
        let input = root.join("data.bin");
        fs::write(&input, b"ordinary data").unwrap();
        let arc = root.join("data.bin.gz");
        create_stream(&input, &arc, StreamFormat::Gzip, &Control::default()).unwrap();
        let compound = root.join("data.tar.gz");
        fs::copy(&arc, &compound).unwrap();
        assert!(StreamSession::open(&compound, StreamFormat::Gzip, &Control::default()).is_err());
        let wrong = root.join("wrong.gz");
        fs::write(&wrong, b"not a gzip stream").unwrap();
        assert!(StreamSession::open(&wrong, StreamFormat::Gzip, &Control::default()).is_err());
        let incomplete = root.join("incomplete.gz");
        let mut bytes = fs::read(&arc).unwrap();
        bytes.pop();
        fs::write(&incomplete, bytes).unwrap();
        let session =
            StreamSession::open(&incomplete, StreamFormat::Gzip, &Control::default()).unwrap();
        assert!(session.verify(&Control::default()).is_err());
        let dest = root.join("not-published");
        assert!(session.extract_file(0, &dest, &Control::default()).is_err());
        assert!(!dest.exists());
        let session = StreamSession::open(&arc, StreamFormat::Gzip, &Control::default()).unwrap();
        let cancel = Control::default();
        cancel.cancel();
        assert!(session.extract_file(0, &dest, &cancel).is_err());
        assert!(!dest.exists());
        let dir_output = root.join("directory.gz");
        assert!(
            create_stream(&root, &dir_output, StreamFormat::Gzip, &Control::default()).is_err()
        );
        assert!(!dir_output.exists());
        let misleading = root.join("misleading.tar.gz");
        assert!(
            create_stream(&input, &misleading, StreamFormat::Gzip, &Control::default()).is_err()
        );
        assert!(!misleading.exists());
        assert!(!dest.exists());
        assert!(fs::read_dir(&root).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".quark-stage-")));
    }
}

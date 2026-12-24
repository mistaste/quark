//! Initial separate TAR service; the existing ZIP Session remains unchanged.
use super::*;
use quark_formats::tar::{EntryType, Integrity, TarArchive, TarEntry, TarWriter};

/// Public dispatch contract. ZIP is the existing fast path; additional formats
/// will not pretend to have ZIP-specific checksum or compression metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
}
impl ArchiveFormat {
    pub fn from_explicit_name(name: &str) -> Option<Self> {
        match name {
            "zip" => Some(Self::Zip),
            "tar" => Some(Self::Tar),
            _ => None,
        }
    }
}
pub struct TarSession {
    source: PathBuf,
    archive: TarArchive,
    index: Index,
}
fn entry_kind(e: &TarEntry) -> EntryKind {
    match e.kind {
        EntryType::Regular => EntryKind::File,
        EntryType::Directory => EntryKind::Directory,
    }
}
impl TarSession {
    pub fn open(path: &Path, control: &Control) -> Result<Self> {
        control.check()?;
        let source = std::path::absolute(path).map_err(err)?;
        let archive = TarArchive::open(&source, &|_| !control.cancelled()).map_err(err)?;
        let mut builder =
            IndexBuilder::new_sequential_entry_ids(quark_index::Limits::default()).map_err(err)?;
        for e in archive.entries() {
            control.check()?;
            builder
                .push(e.id.0, &e.raw_name, e.kind == EntryType::Directory)
                .map_err(err)?;
        }
        let index = builder.finish().map_err(err)?;
        control.check()?;
        Ok(Self {
            source,
            archive,
            index,
        })
    }
    pub fn entries(&self) -> &[TarEntry] {
        self.archive.entries()
    }
    pub fn index(&self) -> &Index {
        &self.index
    }
    pub fn integrity(&self) -> Integrity {
        Integrity::StructureOnly
    }
    fn select(&self, ids: Option<&[u64]>) -> Result<Vec<&TarEntry>> {
        match ids {
            None => Ok(self.entries().iter().collect()),
            Some(ids) => {
                if ids.is_empty() {
                    return Err(err("Select at least one entry"));
                }
                let wanted: HashSet<_> = ids.iter().copied().collect();
                let selected: Vec<_> = self
                    .entries()
                    .iter()
                    .filter(|e| wanted.contains(&e.id.0))
                    .collect();
                if wanted.len() != selected.len() {
                    return Err(err("Selection includes an unknown entry ID"));
                }
                Ok(selected)
            }
        }
    }
    pub fn preview(&self, id: u64, max: usize, control: &Control) -> Result<Vec<u8>> {
        self.archive
            .preview_entry(EntryId(id), max, &|_| !control.cancelled())
            .map_err(err)
    }
    /// Read every selected byte with source revalidation. TAR has no file-data
    /// checksum, so this is structural verification and never reports CRC success.
    pub fn verify_structure(&self, ids: Option<&[u64]>, control: &Control) -> Result<usize> {
        let mut files = 0;
        for e in self.select(ids)? {
            control.check()?;
            let mut sink = io::sink();
            let mut counted = CountWriter {
                sink: &mut sink,
                control,
            };
            if self
                .archive
                .copy_entry(e.id, &mut counted, &|_| !control.cancelled())
                .map_err(err)?
                != e.size
            {
                return Err(err("TAR entry size changed"));
            }
            files += usize::from(e.kind == EntryType::Regular);
        }
        self.archive.ensure_source_unchanged().map_err(err)?;
        Ok(files)
    }
    pub fn extract(
        &self,
        ids: Option<&[u64]>,
        destination: &Path,
        control: &Control,
        durability: ExtractionDurability,
    ) -> Result<quark_core::ExtractionResult> {
        let mut inputs = Vec::new();
        for e in self.select(ids)? {
            control.check()?;
            inputs.push(InputEntry {
                id: e.id.0,
                raw_name: e.raw_name.clone(),
                size: e.size,
                kind: entry_kind(e),
            });
        }
        let plan = quark_core::plan(&inputs, Limits::default()).map_err(err)?;
        self.archive.ensure_source_unchanged().map_err(err)?;
        quark_core::execute_with_origin_guard_mode(
            &plan,
            &std::path::absolute(destination).map_err(err)?,
            control.cancellation(),
            Some((&self.source, self.archive.source_file())),
            durability,
            || {
                self.archive
                    .ensure_source_unchanged()
                    .map_err(|e| e.to_string())
            },
            |id, out, gate| {
                let mut counted = CountWriter { sink: out, control };
                self.archive
                    .copy_entry(EntryId(id), &mut counted, gate)
                    .map_err(|e| e.to_string())
            },
        )
        .map_err(err)
    }
}
/// Create only regular entries in a fresh plain ustar output using the existing
/// path plan, held input handles, cancellation and publication transaction.
pub fn create_tar(
    inputs: &[PathBuf],
    destination: &Path,
    control: &Control,
) -> Result<CreateResult> {
    create_tar_with_pax(inputs, destination, control, false)
}
/// Explicit PAX output for ordinary long/Unicode names and extended sizes.
pub fn create_tar_pax(
    inputs: &[PathBuf],
    destination: &Path,
    control: &Control,
) -> Result<CreateResult> {
    create_tar_with_pax(inputs, destination, control, true)
}
fn create_tar_with_pax(
    inputs: &[PathBuf],
    destination: &Path,
    control: &Control,
    pax: bool,
) -> Result<CreateResult> {
    control.check()?;
    let output = std::path::absolute(destination).map_err(err)?;
    match fs::symlink_metadata(&output) {
        Ok(_) => return Err(err("Output already exists; choose a new file name")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(err(e)),
    }
    let sources = collect_sources(inputs, control)?;
    let source_bytes = sources
        .iter()
        .filter(|s| s.meta.is_file())
        .map(|s| s.meta.len())
        .sum();
    let publication = quark_core::publish_new_file(&output, control.cancellation(), |file| {
        let write = || -> Result<()> {
            let out = BufWriter::with_capacity(128 * 1024, file);
            let writer = if pax {
                TarWriter::new_pax(out)
            } else {
                TarWriter::new(out)
            };
            write_tar_sources(writer, &sources, control)?;
            Ok(())
        };
        write().map_err(|e| e.to_string())
    })
    .map_err(err)?;
    Ok(CreateResult {
        destination: publication.destination,
        entries: sources.len(),
        source_bytes,
        cleanup_warning: publication.cleanup_warning,
    })
}
/// Feed the exact existing held-source TAR writer loop into either the plain
/// output or a checked compound codec. No path/validation changes.
pub(super) fn write_tar_sources<W: Write>(
    mut writer: TarWriter<W>,
    sources: &[Source],
    control: &Control,
) -> Result<W> {
    for s in sources {
        control.check()?;
        if s.meta.is_dir() {
            let fresh = fs::symlink_metadata(&s.path).map_err(err)?;
            reject_link(&fresh)?;
            if !fresh.is_dir() {
                return Err(err("Input directory changed"));
            }
            writer
                .add(&s.name, EntryType::Directory, 0, &mut io::empty(), &|_| {
                    !control.cancelled()
                })
                .map_err(err)?;
        } else {
            let mut file = open_regular(s)?;
            let mut bounded = BoundedReader {
                source: &mut file,
                control,
                remaining: s.meta.len(),
            };
            writer
                .add(
                    &s.name,
                    EntryType::Regular,
                    s.meta.len(),
                    &mut bounded,
                    &|_| !control.cancelled(),
                )
                .map_err(err)?;
            if bounded.remaining != 0 || !same_file(&s.meta, &file.metadata().map_err(err)?) {
                return Err(err("Input changed during TAR creation"));
            }
        }
    }
    let output = writer.finish().map_err(err)?;
    control.check()?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tar_service_roundtrip() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let source = root.join("source.txt");
        fs::write(&source, b"ordinary TAR data").unwrap();
        let archive = root.join("sample.tar");
        let control = Control::default();
        create_tar(std::slice::from_ref(&source), &archive, &control).unwrap();
        let session = TarSession::open(&archive, &Control::default()).unwrap();
        assert_eq!(
            session.verify_structure(None, &Control::default()).unwrap(),
            1
        );
        let out = root.join("new");
        session
            .extract(
                None,
                &out,
                &Control::default(),
                ExtractionDurability::SyncEachFile,
            )
            .unwrap();
        assert_eq!(
            fs::read(out.join("source.txt")).unwrap(),
            b"ordinary TAR data"
        );
        assert!(session
            .extract(
                None,
                &out,
                &Control::default(),
                ExtractionDurability::SyncEachFile
            )
            .is_err());
        let cancelled = Control::default();
        cancelled.cancel();
        let cancelled_archive = root.join("cancelled.tar");
        let cancelled_directory = root.join("cancelled");
        assert!(create_tar(
            std::slice::from_ref(&source),
            &cancelled_archive,
            &cancelled
        )
        .is_err());
        assert!(!cancelled_archive.exists());
        assert!(session
            .extract(
                None,
                &cancelled_directory,
                &cancelled,
                ExtractionDurability::SyncEachFile
            )
            .is_err());
        assert!(!cancelled_directory.exists());
        assert!(create_tar(&[source], &archive, &Control::default()).is_err());
    }
}

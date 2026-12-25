//! First compound TAR profile: a validated immutable decoded TAR stream in
//! memory, with original compressed source provenance and the existing core
//! staging/validation transaction. No disk plaintext spool or new path writer.
use super::*;
use quark_formats::{
    compound_tar::{
        CompoundFormat, CompoundIntegrity, CompoundTarArchive, CompoundTarWriter, MAX_DECODED_TAR,
    },
    tar::{EntryType, TarEntry, TarWriter},
};

pub struct CompoundTarSession {
    archive: CompoundTarArchive,
    index: Index,
}

fn entry_kind(entry: &TarEntry) -> EntryKind {
    match entry.kind {
        EntryType::Regular => EntryKind::File,
        EntryType::Directory => EntryKind::Directory,
    }
}

fn select<'a>(
    entries: &'a [TarEntry],
    ids: Option<&[u64]>,
    control: &Control,
) -> Result<Vec<&'a TarEntry>> {
    control.check()?;
    match ids {
        None => Ok(entries.iter().collect()),
        Some(ids) => {
            if ids.is_empty() {
                return Err(err("Select at least one entry"));
            }
            // The user-provided ID list may repeat values. Bound temporary
            // selection memory independently of the payload size.
            if ids.len() > Limits::default().max_entries {
                return Err(err("Compound TAR selection exceeds entry limit"));
            }
            let wanted: HashSet<_> = ids.iter().copied().collect();
            let mut selected = Vec::new();
            for entry in entries {
                control.check()?;
                if wanted.contains(&entry.id.0) {
                    selected.push(entry);
                }
            }
            if selected.len() != wanted.len() {
                return Err(err("Selection includes an unknown entry ID"));
            }
            Ok(selected)
        }
    }
}

impl CompoundTarSession {
    pub fn open(path: &Path, format: CompoundFormat, control: &Control) -> Result<Self> {
        control.check()?;
        let archive = CompoundTarArchive::open(path, format, &|| control.ready()).map_err(err)?;
        let index = archive
            .with_entries(|entries| {
                let build = || -> Result<Index> {
                    let mut builder =
                        IndexBuilder::new_sequential_entry_ids(quark_index::Limits::default())
                            .map_err(err)?;
                    for entry in entries {
                        control.check()?;
                        builder
                            .push(
                                entry.id.0,
                                &entry.raw_name,
                                entry.kind == EntryType::Directory,
                            )
                            .map_err(err)?;
                    }
                    builder.finish().map_err(err)
                };
                build().map_err(io::Error::other)
            })
            .map_err(err)?;
        control.check()?;
        archive.ensure_source_unchanged().map_err(err)?;
        Ok(Self { archive, index })
    }

    /// Outer complete-frame status only. Inner TAR has no per-file checksum.
    pub fn integrity(&self) -> Result<CompoundIntegrity> {
        self.archive.integrity().map_err(err)
    }
    pub(super) fn source(&self) -> &Path {
        self.archive.source_path()
    }
    pub(super) fn source_size(&self) -> u64 {
        self.archive.source_size()
    }
    pub(super) fn check_source(&self, control: &Control) -> Result<()> {
        control.check()?;
        self.archive.ensure_source_unchanged().map_err(err)?;
        control.check()
    }
    pub(super) fn retained_heap_bytes(&self) -> usize {
        self.archive
            .retained_heap_bytes()
            .saturating_add(self.index.retained_bytes())
    }
    pub(super) fn with_browser<T>(
        &self,
        visit: impl FnOnce(&[TarEntry], &Index, CompoundIntegrity) -> Result<T>,
    ) -> Result<T> {
        self.archive
            .with_entries_and_integrity(|entries, integrity| {
                visit(entries, &self.index, integrity).map_err(io::Error::other)
            })
            .map_err(err)
    }

    /// Metadata is used only within the freshness-checked callback.
    pub fn with_entries<T>(&self, visit: impl FnOnce(&[TarEntry]) -> Result<T>) -> Result<T> {
        self.archive
            .with_entries(|entries| visit(entries).map_err(io::Error::other))
            .map_err(err)
    }

    pub fn with_index<T>(&self, visit: impl FnOnce(&Index) -> Result<T>) -> Result<T> {
        self.archive.ensure_source_unchanged().map_err(err)?;
        let result = visit(&self.index);
        self.archive.ensure_source_unchanged().map_err(err)?;
        result
    }

    pub fn preview(&self, id: u64, max: usize, control: &Control) -> Result<Vec<u8>> {
        control.check()?;
        self.archive
            .preview_entry(EntryId(id), max, &|_| control.ready())
            .map_err(err)
    }

    /// Read each selected member completely without decoding the outer
    /// stream again. The caller must label this structural verification;
    /// outer gzip/frame status is separate.
    pub fn verify_structure(&self, ids: Option<&[u64]>, control: &Control) -> Result<usize> {
        self.with_entries(|entries| {
            let mut files = 0;
            let selected = select(entries, ids, control)?;
            if control.observer.is_some() {
                control.note_plan(
                    selected
                        .iter()
                        .filter(|e| e.kind == EntryType::Regular)
                        .count(),
                    selected
                        .iter()
                        .try_fold(0u64, |sum, e| sum.checked_add(e.size)),
                );
            }
            for entry in selected {
                control.check()?;
                let member = (entry.kind == EntryType::Regular)
                    .then(|| control.begin_member(&entry.raw_name, Some(entry.size)));
                let mut sink = io::sink();
                let mut counted = CountWriter {
                    sink: &mut sink,
                    control,
                    member: member.as_ref(),
                };
                let actual = self
                    .archive
                    .copy_entry(entry.id, &mut counted, &|_| control.ready())
                    .map_err(err)?;
                if actual != entry.size {
                    return Err(err("Compound TAR member size changed"));
                }
                if let Some(member) = member {
                    member.finish();
                }
                files += usize::from(entry.kind == EntryType::Regular);
            }
            control.check()?;
            Ok(files)
        })
    }

    pub fn extract(
        &self,
        ids: Option<&[u64]>,
        destination: &Path,
        control: &Control,
        durability: ExtractionDurability,
    ) -> Result<quark_core::ExtractionResult> {
        let plan = self.with_entries(|entries| {
            let mut inputs = Vec::new();
            for entry in select(entries, ids, control)? {
                control.check()?;
                inputs.push(InputEntry {
                    id: entry.id.0,
                    raw_name: entry.raw_name.clone(),
                    size: entry.size,
                    kind: entry_kind(entry),
                });
            }
            quark_core::plan(&inputs, Limits::default()).map_err(err)
        })?;
        self.archive.ensure_source_unchanged().map_err(err)?;
        control.note_extraction_plan(&plan);
        quark_core::execute_with_origin_guard_mode(
            &plan,
            &std::path::absolute(destination).map_err(err)?,
            control.cancellation(),
            // The *compressed original's* held handle and path, never a
            // decoded surrogate.
            Some((self.archive.source_path(), self.archive.source_file())),
            durability,
            || {
                self.archive
                    .ensure_source_unchanged()
                    .map_err(|e| e.to_string())
            },
            |id, out, gate| {
                let member = control.begin_planned_member(&plan, id);
                let mut counted = CountWriter {
                    sink: out,
                    control,
                    member: Some(&member),
                };
                let actual = self
                    .archive
                    .copy_entry(EntryId(id), &mut counted, &|next| {
                        control.provider_ready(|| gate(next))
                    })
                    .map_err(|e| e.to_string())?;
                member.finish();
                Ok(actual)
            },
        )
        .map_err(err)
    }
}

// Match the direct stream service's case-insensitive, explicit extension policy.
// The inner TAR entry names are independent of the outer archive file name.
fn validate_compound_destination(path: &Path, format: CompoundFormat) -> Result<()> {
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| err("Compound TAR destination needs a UTF-8 file name"))?;
    let lower = filename.to_ascii_lowercase();
    let suffixes: &[&str] = match format {
        CompoundFormat::TarGzip => &[".tar.gz", ".tar.gzip", ".tgz"],
        CompoundFormat::TarZstd => &[".tar.zst", ".tar.zstd", ".tzst"],
    };
    if !suffixes
        .iter()
        .any(|suffix| lower.ends_with(suffix) && filename.len() > suffix.len())
    {
        return Err(err(
            "Destination extension does not match compound TAR format",
        ));
    }
    Ok(())
}

/// Explicit compound creation; no default ZIP or plain TAR behavior changes.
/// The outer codec limits the actual TAR stream, including metadata and
/// framing, to the same cap as the in-memory reader. No plaintext disk spool.
pub fn create_compound_tar(
    inputs: &[PathBuf],
    destination: &Path,
    format: CompoundFormat,
    pax: bool,
    control: &Control,
) -> Result<CreateResult> {
    control.check()?;
    if !format.available() {
        return Err(err("Requested compound TAR codec is unavailable"));
    }
    let output = std::path::absolute(destination).map_err(err)?;
    validate_compound_destination(&output, format)?;
    match fs::symlink_metadata(&output) {
        Ok(_) => return Err(err("Output already exists; choose a new file name")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(err(e)),
    }
    let sources = collect_sources(inputs, control)?;
    let source_bytes: u64 = sources
        .iter()
        .filter(|s| s.meta.is_file())
        .map(|s| s.meta.len())
        .sum();
    if source_bytes > MAX_DECODED_TAR {
        return Err(err("Compound TAR decoded limit exceeded"));
    }
    let publication = quark_core::publish_new_file(&output, control.cancellation(), |file| {
        let write = || -> Result<()> {
            let alive = || control.ready();
            let outer =
                CompoundTarWriter::new(BufWriter::with_capacity(128 * 1024, file), format, &alive)
                    .map_err(err)?;
            let writer = if pax {
                TarWriter::new_pax(outer)
            } else {
                TarWriter::new(outer)
            };
            let outer = super::tar_session::write_tar_sources(writer, &sources, control)?;
            // The inner TAR marker and flush succeeded. Only now close the
            // outer compressor with its own checked terminal frame/trailer.
            outer.finish().map_err(err)?;
            control.check()?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use quark_formats::{compound_tar::MAX_DECODED_TAR, compressed::GzipWriter, tar::TarWriter};

    #[test]
    fn ordinary_compound_staged_session() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let source = root.join("ordinary.tar.gz");
        let mut tar = TarWriter::new_pax(
            GzipWriter::new(File::create(&source).unwrap(), MAX_DECODED_TAR, &|| true).unwrap(),
        );
        tar.add(
            "folder/",
            EntryType::Directory,
            0,
            &mut io::empty(),
            &|_| true,
        )
        .unwrap();
        tar.add(
            "folder/test.txt",
            EntryType::Regular,
            5,
            &mut &b"hello"[..],
            &|_| true,
        )
        .unwrap();
        tar.finish().unwrap().finish().unwrap();

        let control = Control::default();
        let session = CompoundTarSession::open(&source, CompoundFormat::TarGzip, &control).unwrap();
        assert_eq!(
            session.integrity().unwrap(),
            CompoundIntegrity::GzipCrcAndSize
        );
        assert_eq!(
            session.verify_structure(None, &Control::default()).unwrap(),
            1
        );
        assert_eq!(session.preview(1, 2, &Control::default()).unwrap(), b"he");
        let output = root.join("result");
        session
            .extract(
                Some(&[1]),
                &output,
                &Control::default(),
                ExtractionDurability::SyncEachFile,
            )
            .unwrap();
        assert_eq!(fs::read(output.join("folder/test.txt")).unwrap(), b"hello");
        assert!(session
            .extract(
                None,
                &output,
                &Control::default(),
                ExtractionDurability::SyncEachFile
            )
            .is_err());
        let cancelled = Control::default();
        cancelled.cancel();
        let absent = root.join("cancelled");
        assert!(session
            .extract(
                None,
                &absent,
                &cancelled,
                ExtractionDurability::SyncEachFile
            )
            .is_err());
        assert!(!absent.exists());

        #[cfg(unix)]
        {
            // Ordinary user source replacement after an open session; no data
            // is restored from its stale decoded memory.
            let replaced = root.join("moved.tar.gz");
            fs::rename(&source, &replaced).unwrap();
            assert!(session.preview(1, 2, &Control::default()).is_err());
            let stale = root.join("stale");
            assert!(session
                .extract(
                    None,
                    &stale,
                    &Control::default(),
                    ExtractionDurability::SyncEachFile
                )
                .is_err());
            assert!(!stale.exists());
        }
    }
    #[test]
    fn compound_destination_requires_matching_suffix() {
        for name in ["archive.tar.gz", "archive.tar.gzip", "archive.TGZ"] {
            assert!(
                validate_compound_destination(Path::new(name), CompoundFormat::TarGzip).is_ok()
            );
        }
        for name in ["archive.tar.zst", "archive.tar.zstd", "archive.TZST"] {
            assert!(
                validate_compound_destination(Path::new(name), CompoundFormat::TarZstd).is_ok()
            );
        }
        for name in [
            "archive.gz",
            "archive.zip",
            "archive.tar.zst",
            ".tar.gz",
            "archive.tar",
        ] {
            assert!(
                validate_compound_destination(Path::new(name), CompoundFormat::TarGzip).is_err()
            );
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let input = root.join("data.txt");
        fs::write(&input, b"ordinary compound").unwrap();
        let wrong = root.join("archive.gz");
        assert!(create_compound_tar(
            &[input],
            &wrong,
            CompoundFormat::TarGzip,
            false,
            &Control::default()
        )
        .is_err());
        assert!(!wrong.exists());
    }

    #[test]
    fn ordinary_compound_creation_roundtrip() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let input = root.join("ordinary.txt");
        fs::write(&input, b"ordinary compound").unwrap();
        let archive = root.join("result.tar.gz");
        let ctl = Control::default();
        create_compound_tar(
            std::slice::from_ref(&input),
            &archive,
            CompoundFormat::TarGzip,
            true,
            &ctl,
        )
        .unwrap();
        let session =
            CompoundTarSession::open(&archive, CompoundFormat::TarGzip, &Control::default())
                .unwrap();
        assert_eq!(
            session.verify_structure(None, &Control::default()).unwrap(),
            1
        );
        let dest = root.join("restored");
        session
            .extract(
                None,
                &dest,
                &Control::default(),
                ExtractionDurability::SyncEachFile,
            )
            .unwrap();
        assert_eq!(
            fs::read(dest.join("ordinary.txt")).unwrap(),
            b"ordinary compound"
        );
        assert!(create_compound_tar(
            std::slice::from_ref(&input),
            &archive,
            CompoundFormat::TarGzip,
            true,
            &Control::default()
        )
        .is_err());
        let cancelled = Control::default();
        cancelled.cancel();
        let absent = root.join("cancel.tar.gz");
        assert!(
            create_compound_tar(&[input], &absent, CompoundFormat::TarGzip, true, &cancelled)
                .is_err()
        );
        assert!(!absent.exists());
    }
}

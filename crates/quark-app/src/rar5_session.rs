//! Explicit experimental RAR5 reader. No ZIP/TAR/default dispatch change.
//! Header-only listing; verification/extraction must fully decode selected
//! members and validate every recorded CRC, plus exact packed and decoded size.
use super::*;
use quark_formats::rar5_store::{EntryType, Rar5Archive, RarEntry};

pub struct Rar5Session {
    archive: Rar5Archive,
    index: Index,
}
fn format_result<T>(result: Result<T>) -> std::result::Result<T, quark_formats::FormatError> {
    result.map_err(|e| quark_formats::FormatError::Io(io::Error::other(e)))
}
fn entry_kind(entry: &RarEntry) -> EntryKind {
    match entry.kind() {
        EntryType::Regular => EntryKind::File,
        EntryType::Directory => EntryKind::Directory,
    }
}
fn select<'a>(
    entries: &'a [RarEntry],
    ids: Option<&[u64]>,
    control: &Control,
) -> Result<Vec<&'a RarEntry>> {
    control.check()?;
    match ids {
        None => Ok(entries.iter().collect()),
        Some(ids) => {
            if ids.is_empty() {
                return Err(err("Select at least one entry"));
            }
            if ids.len() > Limits::default().max_entries {
                return Err(err("RAR5 selection exceeds entry limit"));
            }
            let wanted: HashSet<_> = ids.iter().copied().collect();
            let mut selected = Vec::new();
            for entry in entries {
                control.check()?;
                if wanted.contains(&entry.id().0) {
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
impl Rar5Session {
    pub fn open(path: &Path, control: &Control) -> Result<Self> {
        control.check()?;
        let archive = Rar5Archive::open(path, &|_| control.ready()).map_err(err)?;
        let index = archive
            .with_entries(|entries| {
                format_result((|| -> Result<Index> {
                    let mut builder =
                        IndexBuilder::new_sequential_entry_ids(quark_index::Limits::default())
                            .map_err(err)?;
                    for entry in entries {
                        control.check()?;
                        builder
                            .push(
                                entry.id().0,
                                entry.raw_name(),
                                entry.kind() == EntryType::Directory,
                            )
                            .map_err(err)?;
                    }
                    builder.finish().map_err(err)
                })())
            })
            .map_err(err)?;
        control.check()?;
        archive.ensure_source_unchanged().map_err(err)?;
        Ok(Self { archive, index })
    }
    pub(super) fn source(&self) -> &Path {
        self.archive.source_path()
    }
    pub(super) fn source_size(&self) -> u64 {
        self.archive.source_size()
    }
    pub(super) fn retained_heap_bytes(&self) -> usize {
        self.archive
            .retained_heap_bytes()
            .saturating_add(self.index.retained_bytes())
    }
    pub(super) fn check_source(&self, control: &Control) -> Result<()> {
        control.check()?;
        let result = self.archive.ensure_source_unchanged().map_err(format_err);
        control.check()?;
        result
    }
    pub(super) fn with_browser<T>(
        &self,
        control: &Control,
        visit: impl FnOnce(&[RarEntry], &Index) -> Result<T>,
    ) -> Result<T> {
        self.check_source(control)?;
        let result = self
            .archive
            .with_entries(|entries| format_result(visit(entries, &self.index)))
            .map_err(format_err);
        self.check_source(control)?;
        result
    }
    /// Metadata only, no verification claim. Unsupported compressed filters
    /// cannot be detected until their tokens are read.
    #[cfg(test)]
    pub fn with_entries<T>(&self, visit: impl FnOnce(&[RarEntry]) -> io::Result<T>) -> Result<T> {
        self.archive
            .with_entries(|entries| visit(entries).map_err(quark_formats::FormatError::Io))
            .map_err(err)
    }
    pub fn preview(&self, id: u64, max: usize, control: &Control) -> Result<Vec<u8>> {
        control.check()?;
        self.archive
            .preview_entry(EntryId(id), max, &|_| control.ready())
            .map_err(err)
    }
    /// Full selected regular payloads must pass actual CRC and exact terminal,
    /// not only archive headers or prefix checks. Directory entries have no data.
    pub fn verify(&self, ids: Option<&[u64]>, control: &Control) -> Result<usize> {
        self.archive
            .with_entries(|entries| {
                format_result((|| -> Result<usize> {
                    let selected = select(entries, ids, control)?;
                    if control.observer.is_some() {
                        let regular = selected.iter().filter(|e| e.kind() == EntryType::Regular);
                        let count = regular.clone().count();
                        let total = regular.map(|e| e.size()).try_fold(0u64, u64::checked_add);
                        control.note_plan(count, total);
                    }
                    let mut files = 0;
                    for entry in selected {
                        control.check()?;
                        let member = (entry.kind() == EntryType::Regular)
                            .then(|| control.begin_member(entry.raw_name(), Some(entry.size())));
                        let mut sink = io::sink();
                        let mut counted = CountWriter {
                            sink: &mut sink,
                            control,
                            member: member.as_ref(),
                        };
                        let actual = self
                            .archive
                            .copy_entry(entry.id(), &mut counted, &|_| control.ready())
                            .map_err(err)?;
                        if actual != entry.size() {
                            return Err(err("RAR5 member size changed"));
                        }
                        if let Some(member) = member {
                            member.finish();
                        }
                        files += usize::from(entry.kind() == EntryType::Regular);
                    }
                    control.check()?;
                    Ok(files)
                })())
            })
            .map_err(err)
    }
    pub fn extract(
        &self,
        ids: Option<&[u64]>,
        destination: &Path,
        control: &Control,
    ) -> Result<quark_core::ExtractionResult> {
        let plan = self
            .archive
            .with_entries(|entries| {
                format_result((|| -> Result<quark_core::ExtractionPlan> {
                    let mut inputs = Vec::new();
                    for entry in select(entries, ids, control)? {
                        control.check()?;
                        inputs.push(InputEntry {
                            id: entry.id().0,
                            raw_name: entry.raw_name().to_vec(),
                            size: entry.size(),
                            kind: entry_kind(entry),
                        });
                    }
                    // Initial codec has one bounded dictionary/block reservation.
                    // No concurrent compressed entry allocations until a separate
                    // aggregate resource budget is designed and verified.
                    let limits = Limits {
                        max_workers: 1,
                        ..Limits::default()
                    };
                    quark_core::plan(&inputs, limits).map_err(err)
                })())
            })
            .map_err(err)?;
        self.archive.ensure_source_unchanged().map_err(err)?;
        control.note_extraction_plan(&plan);
        quark_core::execute_with_origin_guard_mode(
            &plan,
            &std::path::absolute(destination).map_err(err)?,
            control.cancellation(),
            Some((self.archive.source_path(), self.archive.source_file())),
            // Initial experimental format always requests strict persistence.
            ExtractionDurability::SyncEachFile,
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
                let result = self
                    .archive
                    .copy_entry(EntryId(id), &mut counted, &|n| {
                        control.provider_ready(|| gate(n))
                    })
                    .map_err(|e| e.to_string());
                if result.is_ok() {
                    member.finish();
                }
                result
            },
        )
        .map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Run only with the independently hash-checked synthetic WinRAR fixture
    // packet. No repo binary assets or private real archive data.
    fn fixtures() -> PathBuf {
        PathBuf::from(
            std::env::var_os("QUARK_RAR5_FIXTURE_DIR").expect("exact synthetic fixture root"),
        )
    }

    #[test]
    #[ignore = "requires the independent native synthetic fixture packet"]
    fn real_rar5_payloads_and_publication() {
        let source = fixtures();
        let source_data = fs::read(source.join("payload.bin")).unwrap();
        assert_eq!(source_data.len(), 4 * 1024 * 1024);
        let root = tempfile::tempdir().unwrap();
        for method in 1..=5u8 {
            let archive = source.join(format!("method{method}.rar"));
            let control = Control::default();
            let session = Rar5Session::open(&archive, &control).unwrap();
            session
                .with_entries(|entries| {
                    assert_eq!(entries.len(), 1);
                    let e = &entries[0];
                    assert_eq!(e.method(), method);
                    assert_eq!(e.size(), source_data.len() as u64);
                    assert_eq!(e.crc32(), Some(0xd8c74b09));
                    assert_eq!(e.raw_name(), b"payload.bin");
                    Ok(())
                })
                .unwrap();
            assert_eq!(session.verify(Some(&[0]), &control).unwrap(), 1);
            assert_eq!(
                session.preview(0, 317, &control).unwrap(),
                source_data[..317]
            );
            let destination = root.path().join(format!("out{method}"));
            let done = session.extract(Some(&[0]), &destination, &control).unwrap();
            assert_eq!(done.files, 1);
            assert_eq!(done.bytes, source_data.len() as u64);
            assert_eq!(
                fs::read(destination.join("payload.bin")).unwrap(),
                source_data
            );
            assert!(session.extract(None, &destination, &control).is_err());
            assert_eq!(
                fs::read(destination.join("payload.bin")).unwrap(),
                source_data
            );
            assert!(session.verify(Some(&[999]), &control).is_err());
            let cancelled = Control::default();
            cancelled.cancel();
            let absent = root.path().join(format!("cancel{method}"));
            assert!(session.extract(None, &absent, &cancelled).is_err());
            assert!(!absent.exists());
        }
    }

    #[test]
    #[ignore = "requires the independent native synthetic fixture packet"]
    fn held_rar5_source_change_refused_or_denied_by_os() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("owned.rar");
        fs::copy(fixtures().join("method1.rar"), &archive).unwrap();
        let control = Control::default();
        let session = Rar5Session::open(&archive, &control).unwrap();
        #[cfg(unix)]
        {
            let moved = root.path().join("original.rar");
            fs::rename(&archive, &moved).unwrap();
            fs::copy(&moved, &archive).unwrap();
            assert!(session.verify(None, &control).is_err());
            let absent = root.path().join("not-published");
            assert!(session.extract(None, &absent, &control).is_err());
            assert!(!absent.exists());
        }
        #[cfg(windows)]
        {
            // Existing CompressedSource opens FILE_SHARE_READ only.
            assert!(fs::OpenOptions::new().write(true).open(&archive).is_err());
            assert!(fs::rename(&archive, root.path().join("moved.rar")).is_err());
            assert_eq!(session.verify(None, &control).unwrap(), 1);
        }
    }
}

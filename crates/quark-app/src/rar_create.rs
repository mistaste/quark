//! Own native ordinary RAR5 creation through the existing transaction.
use super::*;
use quark_formats::rar_store_writer::RarStoreWriter;

/// Create a new plain, non-solid, single-volume RAR5 Store archive.
/// This mode performs no compression and does not preserve source attributes
/// beyond ordinary file/directory type and the existing validated path names.
pub fn create_rar_store(
    inputs: &[PathBuf],
    destination: &Path,
    control: &Control,
) -> Result<CreateResult> {
    create_rar(inputs, destination, control, false)
}

/// Explicit ordinary non-solid method-1 compression, with Store for files
/// smaller than 256 bytes. Incompressible files may grow.
#[cfg(feature = "experimental-rar5-compressed")]
pub fn create_rar_compressed(
    inputs: &[PathBuf],
    destination: &Path,
    control: &Control,
) -> Result<CreateResult> {
    create_rar(inputs, destination, control, true)
}

fn create_rar(
    inputs: &[PathBuf],
    destination: &Path,
    control: &Control,
    compressed: bool,
) -> Result<CreateResult> {
    #[cfg(not(feature = "experimental-rar5-compressed"))]
    if compressed {
        return Err(err("RAR5 compression is not enabled"));
    }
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
    if control.observer.is_some() {
        control.note_plan(
            sources.iter().filter(|s| s.meta.is_file()).count(),
            Some(source_bytes),
        );
    }
    let publication = quark_core::publish_new_file(&output, control.cancellation(), |file| {
        let write = || -> Result<()> {
            let mut writer =
                RarStoreWriter::new(BufWriter::with_capacity(128 * 1024, file)).map_err(err)?;
            for s in &sources {
                control.check()?;
                if s.meta.is_dir() {
                    let fresh = fs::symlink_metadata(&s.path).map_err(err)?;
                    reject_link(&fresh)?;
                    if !fresh.is_dir() {
                        return Err(err("Input directory changed"));
                    }
                    writer
                        .add_directory(&s.name, &|| !control.ready())
                        .map_err(err)?;
                } else {
                    let member = control.begin_member(s.name.as_bytes(), Some(s.meta.len()));
                    let mut file = open_regular(s)?;
                    let mut bounded = BoundedReader {
                        source: &mut file,
                        control,
                        remaining: s.meta.len(),
                        member: Some(&member),
                    };
                    #[cfg(feature = "experimental-rar5-compressed")]
                    let n = if compressed && s.meta.len() >= 256 {
                        writer.add_compressed_file(&s.name, s.meta.len(), &mut bounded, &|| {
                            !control.ready()
                        })
                    } else {
                        writer.add_file(&s.name, s.meta.len(), &mut bounded, &|| !control.ready())
                    }
                    .map_err(err)?;
                    #[cfg(not(feature = "experimental-rar5-compressed"))]
                    let n = writer
                        .add_file(&s.name, s.meta.len(), &mut bounded, &|| !control.ready())
                        .map_err(err)?;
                    if bounded.remaining != 0 || n != s.meta.len() {
                        return Err(err("Input size changed"));
                    }
                    if !same_file(&s.meta, &file.metadata().map_err(err)?) {
                        return Err(err("Input changed during RAR creation"));
                    }
                    if compressed {
                        let fresh = open_regular(s)?;
                        if !same_file(&s.meta, &fresh.metadata().map_err(err)?)
                            || !same_file(&s.meta, &file.metadata().map_err(err)?)
                        {
                            return Err(err("Input changed during RAR creation"));
                        }
                        #[cfg(windows)]
                        if s.identity != Some(file_identity(&file)?) {
                            return Err(err("Input identity changed during RAR creation"));
                        }
                    }
                    member.finish();
                }
            }
            let _out = writer.finish(&|| !control.ready()).map_err(err)?;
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

    #[test]
    fn native_store_creation_preserves_sources_and_never_replaces_output() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let source = root.join("input");
        fs::create_dir(&source).unwrap();
        fs::create_dir(source.join("empty")).unwrap();
        fs::write(source.join("abc.txt"), b"abc").unwrap();
        fs::write(source.join("empty.bin"), []).unwrap();
        let archive = root.join("sample.rar");
        let control = Control::default();
        let result = create_rar_store(std::slice::from_ref(&source), &archive, &control).unwrap();
        assert_eq!(result.destination, archive);
        assert_eq!(result.entries, 4);
        assert_eq!(result.source_bytes, 3);
        assert_eq!(control.bytes(), 3);
        let original = fs::read(&archive).unwrap();
        assert_eq!(&original[..8], b"Rar!\x1a\x07\x01\x00");
        assert!(
            create_rar_store(std::slice::from_ref(&source), &archive, &Control::default()).is_err()
        );
        assert_eq!(fs::read(&archive).unwrap(), original);
        assert_eq!(fs::read(source.join("abc.txt")).unwrap(), b"abc");

        // Cross the companion reader and staged extraction route, including
        // an empty member and an explicit empty directory.
        let reader = crate::rar5_session::Rar5Session::open(&archive, &Control::default()).unwrap();
        assert_eq!(reader.verify(None, &Control::default()).unwrap(), 2);
        let restored = root.join("restored");
        reader
            .extract(None, &restored, &Control::default())
            .unwrap();
        assert_eq!(fs::read(restored.join("input/abc.txt")).unwrap(), b"abc");
        assert_eq!(fs::read(restored.join("input/empty.bin")).unwrap(), b"");
        assert!(restored.join("input/empty").is_dir());

        let stopped = Control::default();
        stopped.cancel();
        let absent = root.join("cancelled.rar");
        assert!(create_rar_store(&[source], &absent, &stopped).is_err());
        assert!(!absent.exists());
    }
}

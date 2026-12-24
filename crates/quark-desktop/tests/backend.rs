use quark_desktop::DesktopBackend;
use quark_ui::*;
use std::fs;

#[test]
fn actual_backend_roundtrip_search_preview_and_safe_destination() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let input = tmp.path().join("read me.txt");
    fs::write(&input, b"Quark preview\n").unwrap();
    let archive = tmp.path().join("result.zip");
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    let created = backend
        .execute(
            Request::Create {
                inputs: vec![input],
                output: archive.clone(),
                preset: CreatePreset::Standard,
            },
            &control,
        )
        .unwrap();
    assert!(matches!(created, Response::Completed(_)));
    let Response::Opened(opened) = backend
        .execute(
            Request::Open {
                path: archive.clone(),
            },
            &control,
        )
        .unwrap()
    else {
        panic!("Expected archive")
    };
    assert_eq!(opened.entry_count, 1);
    assert_eq!(opened.page.rows.len(), 1);
    let RowTarget::Entry(id) = opened.page.rows[0].target else {
        panic!("Expected file")
    };
    let Response::Page(found) = backend
        .execute(
            Request::Search {
                session: opened.session,
                query: "read me".into(),
                offset: 0,
                limit: PAGE_LIMIT,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("Expected page")
    };
    assert_eq!(found.total, 1);
    let Response::Preview(preview) = backend
        .execute(
            Request::Preview {
                session: opened.session,
                entry: id,
                limit: 64,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("Expected preview")
    };
    assert_eq!(preview.bytes, b"Quark preview\n");
    assert!(preview.crc_verified);
    assert!(!preview.truncated);
    let existing = tmp.path().join("result");
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("keep"), b"unmodified").unwrap();
    let Response::Completed(extracted) = backend
        .execute(
            Request::Extract {
                session: opened.session,
                selection: Selection::All,
                destination: tmp.path().into(),
                preset: ExtractionPreset::OsBuffered,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("Expected output")
    };
    assert_eq!(extracted.output, tmp.path().join("result (2)"));
    assert_eq!(
        fs::read(extracted.output.join("read me.txt")).unwrap(),
        b"Quark preview\n"
    );
    assert_eq!(fs::read(existing.join("keep")).unwrap(), b"unmodified");
    let cancelled = OperationControl::default();
    cancelled.cancel();
    assert!(backend
        .execute(
            Request::Extract {
                session: opened.session,
                selection: Selection::All,
                destination: tmp.path().into(),
                preset: ExtractionPreset::OsBuffered,
            },
            &cancelled
        )
        .is_err());
    assert!(!tmp.path().join("result (3)").exists());
    let Response::Opened(new) = backend
        .execute(Request::Open { path: archive }, &control)
        .unwrap()
    else {
        panic!("Expected fresh session")
    };
    assert_ne!(new.session, opened.session);
    assert!(backend
        .execute(
            Request::Preview {
                session: opened.session,
                entry: id,
                limit: 64
            },
            &control
        )
        .is_err());
}

#[test]
fn folder_targets_expand_once_and_single_file_has_explicit_output() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let folder = tmp.path().join("folder");
    fs::create_dir_all(folder.join("child")).unwrap();
    fs::write(folder.join("a.txt"), b"A").unwrap();
    fs::write(folder.join("child/b.txt"), b"B").unwrap();
    let other = tmp.path().join("other.txt");
    fs::write(&other, b"outside folder").unwrap();
    let zip = tmp.path().join("sample.zip");
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    backend
        .execute(
            Request::Create {
                inputs: vec![folder, other],
                output: zip.clone(),
                preset: CreatePreset::Standard,
            },
            &control,
        )
        .unwrap();
    let Response::Opened(opened) = backend
        .execute(Request::Open { path: zip }, &control)
        .unwrap()
    else {
        panic!("Expected Opened")
    };
    assert_eq!(opened.unsupported_entries, 0);
    let f = opened
        .page
        .rows
        .iter()
        .find(|r| r.name == "folder")
        .unwrap()
        .target;
    let RowTarget::Folder(fid) = f else {
        panic!("Folder not navigable")
    };
    let Response::Page(contents) = backend
        .execute(
            Request::Browse {
                session: opened.session,
                folder: fid,
                offset: 0,
                limit: PAGE_LIMIT,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("Expected Page")
    };
    let RowTarget::Entry(a) = contents
        .rows
        .iter()
        .find(|r| r.name == "a.txt")
        .unwrap()
        .target
    else {
        panic!("Expected file")
    };
    let dest = tmp.path().join("single.txt");
    assert!(matches!(
        backend
            .execute(
                Request::ExtractFile {
                    session: opened.session,
                    entry: a,
                    output: dest.clone()
                },
                &control
            )
            .unwrap(),
        Response::Completed(_)
    ));
    assert_eq!(fs::read(&dest).unwrap(), b"A");
    assert!(backend
        .execute(
            Request::ExtractFile {
                session: opened.session,
                entry: a,
                output: dest.clone()
            },
            &control
        )
        .is_err());
    let parent = tmp.path().join("restore");
    fs::create_dir(&parent).unwrap();
    let Response::Completed(done) = backend
        .execute(
            Request::Extract {
                session: opened.session,
                selection: Selection::Targets(vec![f, RowTarget::Entry(a), f]),
                destination: parent,
                preset: ExtractionPreset::OsBuffered,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("Expected Completed")
    };
    assert_eq!(fs::read(done.output.join("folder/a.txt")).unwrap(), b"A");
    assert_eq!(
        fs::read(done.output.join("folder/child/b.txt")).unwrap(),
        b"B"
    );
    assert!(!done.output.join("other.txt").exists());
    assert_eq!(done.bytes, 2);
}

#[test]
fn explicit_creation_presets_use_the_matching_archive_writer() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let input = tmp.path().join("letters.txt");
    let folder = tmp.path().join("folder");
    fs::create_dir(&folder).unwrap();
    let payload = b"Ordinary ZIP preset sample.\n".repeat(8192);
    fs::write(&input, &payload).unwrap();
    fs::write(folder.join("note.txt"), b"folder contents").unwrap();
    let inputs = vec![input, folder];
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    for (preset, method, name) in [
        (
            CreatePreset::Standard,
            quark_formats::WriteMethod::Deflate,
            "standard",
        ),
        (
            CreatePreset::Fast,
            quark_formats::WriteMethod::DeflateFast,
            "fast",
        ),
        (
            CreatePreset::ExperimentalFast,
            quark_formats::WriteMethod::DeflateFastExperimental,
            "experimental",
        ),
        (
            CreatePreset::Store,
            quark_formats::WriteMethod::Store,
            "store",
        ),
    ] {
        let output = tmp.path().join(format!("{name}.zip"));
        let reference = tmp.path().join(format!("{name}-reference.zip"));
        let Response::Completed(created) = backend
            .execute(
                Request::Create {
                    inputs: inputs.clone(),
                    output: output.clone(),
                    preset,
                },
                &control,
            )
            .unwrap()
        else {
            panic!("Expected completed archive");
        };
        assert_eq!(created.output, output);
        quark_app::create_zip(&inputs, &reference, method, &quark_app::Control::default()).unwrap();
        assert_eq!(fs::read(&output).unwrap(), fs::read(&reference).unwrap());
        let session = quark_app::Session::open(&output, &quark_app::Control::default()).unwrap();
        assert_eq!(
            session
                .verify(None, &quark_app::Control::default())
                .unwrap(),
            2
        );
        let Response::Opened(opened) = backend
            .execute(Request::Open { path: output }, &control)
            .unwrap()
        else {
            panic!("Expected opened archive");
        };
        let restored = tmp.path().join(format!("restore-{name}"));
        fs::create_dir(&restored).unwrap();
        let Response::Completed(extracted) = backend
            .execute(
                Request::Extract {
                    session: opened.session,
                    selection: Selection::All,
                    destination: restored,
                    preset: ExtractionPreset::OsBuffered,
                },
                &control,
            )
            .unwrap()
        else {
            panic!("Expected extracted archive");
        };
        assert_eq!(
            fs::read(extracted.output.join("letters.txt")).unwrap(),
            payload
        );
        assert_eq!(
            fs::read(extracted.output.join("folder/note.txt")).unwrap(),
            b"folder contents"
        );
    }
    let cancelled = OperationControl::default();
    cancelled.cancel();
    let output = tmp.path().join("cancelled.zip");
    for preset in [
        CreatePreset::Fast,
        CreatePreset::ExperimentalFast,
        CreatePreset::Store,
    ] {
        assert!(backend
            .execute(
                Request::Create {
                    inputs: inputs.clone(),
                    output: output.clone(),
                    preset
                },
                &cancelled
            )
            .is_err());
        assert!(!output.exists());
    }
}

#[test]
fn backend_reports_effective_extraction_durability() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let inputs = [tmp.path().join("a.txt"), tmp.path().join("b.txt")];
    fs::write(&inputs[0], b"one").unwrap();
    fs::write(&inputs[1], b"two").unwrap();
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    let archive = tmp.path().join("ordinary.zip");
    backend
        .execute(
            Request::Create {
                inputs: inputs.to_vec(),
                output: archive.clone(),
                preset: CreatePreset::Standard,
            },
            &control,
        )
        .unwrap();
    let Response::Opened(opened) = backend
        .execute(Request::Open { path: archive }, &control)
        .unwrap()
    else {
        panic!("expected opened archive")
    };
    let parent = tmp.path().join("restore");
    fs::create_dir(&parent).unwrap();
    for (preset, expected) in [
        (ExtractionPreset::default(), "OS-buffered extraction"),
        (ExtractionPreset::SyncEachFile, "Each file synchronized"),
    ] {
        let Response::Completed(done) = backend
            .execute(
                Request::Extract {
                    session: opened.session,
                    selection: Selection::All,
                    destination: parent.clone(),
                    preset,
                },
                &control,
            )
            .unwrap()
        else {
            panic!("expected completed extraction")
        };
        assert!(done.warnings.iter().any(|notice| notice.contains(expected)));
        assert_eq!(fs::read(done.output.join("a.txt")).unwrap(), b"one");
        assert_eq!(fs::read(done.output.join("b.txt")).unwrap(), b"two");
    }
    let Response::Completed(done) = backend
        .execute(
            Request::Extract {
                session: opened.session,
                selection: Selection::Entries(vec![0]),
                destination: parent,
                preset: ExtractionPreset::OsBuffered,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("expected completed extraction")
    };
    assert!(done
        .warnings
        .iter()
        .any(|notice| notice.contains("Each file synchronized")));
}

#[test]
fn mixed_creation_backend_preserves_explicit_selection_groups() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let balanced = tmp.path().join("looks-like-media.jpg");
    let stored = tmp.path().join("ordinary.txt");
    fs::write(&balanced, b"balanced input").unwrap();
    fs::write(&stored, b"stored input").unwrap();
    let output = tmp.path().join("mixed.zip");
    let request = Request::CreateMixed {
        balanced: vec![balanced.clone()],
        stored: vec![stored.clone()],
        output: output.clone(),
    };
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    let Response::Completed(done) = backend.execute(request.clone(), &control).unwrap() else {
        panic!("expected completed mixed ZIP");
    };
    assert_eq!(done.output, output);
    assert_eq!(done.entries, 2);
    let s = quark_app::Session::open(&output, &quark_app::Control::default()).unwrap();
    assert_eq!(s.entries()[0].method, 8);
    assert_eq!(s.entries()[1].method, 0);
    let restored = tmp.path().join("restored");
    s.extract(None, &restored, &quark_app::Control::default())
        .unwrap();
    assert_eq!(
        fs::read(restored.join("looks-like-media.jpg")).unwrap(),
        b"balanced input"
    );
    assert_eq!(
        fs::read(restored.join("ordinary.txt")).unwrap(),
        b"stored input"
    );
    let before = fs::read(&output).unwrap();
    assert!(backend.execute(request, &control).is_err());
    assert_eq!(fs::read(&output).unwrap(), before);
    let cancelled = OperationControl::default();
    cancelled.cancel();
    let dest = tmp.path().join("cancelled.zip");
    assert!(backend
        .execute(
            Request::CreateMixed {
                balanced: vec![balanced],
                stored: vec![stored],
                output: dest.clone(),
            },
            &cancelled
        )
        .is_err());
    assert!(!dest.exists());
}

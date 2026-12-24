use quark_app::{create_zip, Control, Session};
use quark_formats::WriteMethod;
use std::fs;

#[test]
fn create_verify_preview_extract_and_never_overwrite() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let root = tmp.path().join("source");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("hello.txt"), b"Hello from Quark\n").unwrap();
    fs::write(
        root.join("nested/blob.bin"),
        (0..=255u8).cycle().take(100_000).collect::<Vec<_>>(),
    )
    .unwrap();
    let zip = tmp.path().join("archive.zip");
    let created = create_zip(
        std::slice::from_ref(&root),
        &zip,
        WriteMethod::Deflate,
        &Control::default(),
    )
    .unwrap();
    assert_eq!(created.entries, 4);
    assert!(created.cleanup_warning.is_none());
    assert!(create_zip(
        std::slice::from_ref(&root),
        &zip,
        WriteMethod::Store,
        &Control::default()
    )
    .is_err());
    let before = fs::read(&zip).unwrap();
    let s = Session::open(&zip, &Control::default()).unwrap();
    assert_eq!(s.verify(None, &Control::default()).unwrap(), 2);
    let hello = s
        .entries()
        .iter()
        .find(|e| e.raw_name.ends_with(b"hello.txt"))
        .unwrap();
    let p = s.preview(hello.id.0, 65_536, &Control::default()).unwrap();
    assert!(p.verified);
    assert_eq!(p.bytes, b"Hello from Quark\n");
    let blob = s
        .entries()
        .iter()
        .find(|e| e.raw_name.ends_with(b"blob.bin"))
        .unwrap();
    assert!(
        !s.preview(blob.id.0, 16, &Control::default())
            .unwrap()
            .verified
    );
    let target = tmp.path().join("restored");
    let r = s.extract(None, &target, &Control::default()).unwrap();
    assert_eq!(r.files, 2);
    assert_eq!(
        fs::read(target.join("source/hello.txt")).unwrap(),
        fs::read(root.join("hello.txt")).unwrap()
    );
    assert_eq!(
        fs::read(target.join("source/nested/blob.bin")).unwrap(),
        fs::read(root.join("nested/blob.bin")).unwrap()
    );
    assert!(s.extract(None, &target, &Control::default()).is_err());
    assert_eq!(fs::read(&zip).unwrap(), before);
    let selected = tmp.path().join("selected");
    s.extract(Some(&[hello.id.0]), &selected, &Control::default())
        .unwrap();
    assert!(selected.join("source/hello.txt").is_file());
    assert!(!selected.join("source/nested/blob.bin").exists());
    assert!(s
        .extract(
            Some(&[999_999]),
            &tmp.path().join("unknown"),
            &Control::default()
        )
        .is_err());
}
#[test]
fn ordinary_sparse_selection_verifies_and_extracts_exact_members() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let path = tmp.path().join("selection.zip");
    let mut writer = quark_formats::ArchiveWriter::new(fs::File::create(&path).unwrap());
    for id in 0_u64..64 {
        let data = id.to_le_bytes();
        writer
            .add_entry(
                &format!("member_{id:02}.bin"),
                WriteMethod::Store,
                &mut &data[..],
                &|_| true,
            )
            .unwrap();
    }
    drop(writer.finish().unwrap());
    let original = fs::read(&path).unwrap();
    let session = Session::open(&path, &Control::default()).unwrap();
    assert_eq!(session.entries().len(), 64);

    let ids = [63, 1, 63];
    let verify = Control::default();
    assert_eq!(session.verify(Some(&ids), &verify).unwrap(), 2);
    assert_eq!(verify.bytes(), 16);

    let dest = tmp.path().join("selected");
    let result = session
        .extract(Some(&ids), &dest, &Control::default())
        .unwrap();
    assert_eq!(result.files, 2);
    assert_eq!(result.bytes, 16);
    assert_eq!(
        fs::read(dest.join("member_01.bin")).unwrap(),
        1_u64.to_le_bytes()
    );
    assert_eq!(
        fs::read(dest.join("member_63.bin")).unwrap(),
        63_u64.to_le_bytes()
    );
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 2);
    assert_eq!(fs::read(&path).unwrap(), original);

    let invalid = [63, 64];
    let control = Control::default();
    assert_eq!(
        session
            .verify(Some(&invalid), &control)
            .unwrap_err()
            .to_string(),
        "Selection includes an unknown entry ID"
    );
    assert_eq!(control.bytes(), 0);
    let invalid_dest = tmp.path().join("invalid");
    assert!(session
        .extract(Some(&invalid), &invalid_dest, &Control::default())
        .is_err());
    assert!(!invalid_dest.exists());

    let cancelled = Control::default();
    cancelled.cancel();
    assert!(session.verify(Some(&ids), &cancelled).is_err());
    assert_eq!(cancelled.bytes(), 0);
    let cancelled_dest = tmp.path().join("cancelled");
    assert!(session
        .extract(Some(&ids), &cancelled_dest, &cancelled)
        .is_err());
    assert!(!cancelled_dest.exists());
}

#[test]
fn cancellation_and_conflicting_input_names_do_not_publish() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let first = tmp.path().join("one");
    let second = tmp.path().join("two");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    let a = first.join("same.txt");
    let b = second.join("same.txt");
    fs::write(&a, b"one").unwrap();
    fs::write(&b, b"two").unwrap();
    let out = tmp.path().join("out.zip");
    assert!(create_zip(
        &[a.clone(), b],
        &out,
        WriteMethod::Store,
        &Control::default()
    )
    .is_err());
    assert!(!out.exists());
    let c = Control::default();
    c.cancel();
    assert!(create_zip(&[a], &out, WriteMethod::Store, &c).is_err());
    assert!(!out.exists());
    assert_eq!(
        fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e
                .file_name()
                .to_string_lossy()
                .starts_with(".quark-create-"))
            .count(),
        0
    );
}
#[cfg(unix)]
#[test]
fn rejects_symbolic_link_inputs() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let real = tmp.path().join("real");
    fs::write(&real, b"secret").unwrap();
    let link = tmp.path().join("link");
    symlink(real, &link).unwrap();
    let out = tmp.path().join("out.zip");
    assert!(create_zip(&[link], &out, WriteMethod::Store, &Control::default()).is_err());
    assert!(!out.exists());
}

#[test]
fn full_archive_with_one_root_does_not_create_an_extra_wrapper() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let source = tmp.path().join("photos");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("image.txt"), b"sample").unwrap();
    let zip = tmp.path().join("photos.zip");
    create_zip(&[source], &zip, WriteMethod::Store, &Control::default()).unwrap();
    let output = tmp.path().join("restores");
    fs::create_dir(&output).unwrap();
    let session = Session::open(&zip, &Control::default()).unwrap();
    let restored = session
        .extract_to_parent(None, &output, &Control::default())
        .unwrap();
    assert_eq!(restored.destination, output.join("photos"));
    assert_eq!(
        fs::read(output.join("photos/image.txt")).unwrap(),
        b"sample"
    );
    assert!(!output.join("photos/photos").exists());
    let second = session
        .extract_to_parent(None, &output, &Control::default())
        .unwrap();
    assert_eq!(second.destination, output.join("photos (2)"));
}

#[test]
fn selected_file_can_be_saved_under_a_new_name() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let input = tmp.path().join("original.txt");
    fs::write(&input, b"one selected file").unwrap();
    let zip = tmp.path().join("sample.zip");
    create_zip(&[input], &zip, WriteMethod::Store, &Control::default()).unwrap();
    let session = Session::open(&zip, &Control::default()).unwrap();
    let id = session
        .entries()
        .iter()
        .find(|e| e.raw_name == b"original.txt")
        .unwrap()
        .id
        .0;
    let dest = tmp.path().join("renamed with spaces.txt");
    let result = session
        .extract_file(id, &dest, &Control::default())
        .unwrap();
    assert_eq!(result.destination, dest);
    assert_eq!(fs::read(&dest).unwrap(), b"one selected file");
    assert!(session
        .extract_file(id, &dest, &Control::default())
        .is_err());
    let cancelled = Control::default();
    cancelled.cancel();
    let cancel_target = tmp.path().join("cancelled.txt");
    assert!(session
        .extract_file(id, &cancel_target, &cancelled)
        .is_err());
    assert!(!cancel_target.exists());
}

#[test]
fn buffered_store_creation_roundtrips_multiple_flushes() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let input = tmp.path().join("source");
    fs::create_dir(&input).unwrap();
    let expected: Vec<Vec<u8>> = (0..6)
        .map(|i| {
            (0..65_536)
                .map(|j| ((j * 31 + i * 17) % 251) as u8)
                .collect()
        })
        .collect();
    for (i, bytes) in expected.iter().enumerate() {
        fs::write(input.join(format!("file_{i}.bin")), bytes).unwrap();
    }
    let archive = tmp.path().join("buffered.zip");
    let created = create_zip(&[input], &archive, WriteMethod::Store, &Control::default()).unwrap();
    assert_eq!(created.entries, 7);
    assert_eq!(created.source_bytes, 6 * 65_536);
    let session = Session::open(&archive, &Control::default()).unwrap();
    assert_eq!(session.verify(None, &Control::default()).unwrap(), 6);
    let restored = tmp.path().join("restored");
    assert_eq!(
        session
            .extract(None, &restored, &Control::default())
            .unwrap()
            .files,
        6
    );
    for (i, bytes) in expected.iter().enumerate() {
        assert_eq!(
            fs::read(restored.join(format!("source/file_{i}.bin"))).unwrap(),
            *bytes
        );
    }
}

#[test]
fn verification_workers_match_serial_counts_and_progress() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let root = tmp.path().join("source");
    fs::create_dir(&root).unwrap();
    let payload = (0..=255u8).cycle().take(65_536).collect::<Vec<_>>();
    for i in 0..24 {
        fs::write(root.join(format!("ordinary_{i:02}.bin")), &payload).unwrap();
    }
    for (name, method) in [
        ("store.zip", WriteMethod::Store),
        ("deflate.zip", WriteMethod::Deflate),
    ] {
        let path = tmp.path().join(name);
        create_zip(
            std::slice::from_ref(&root),
            &path,
            method,
            &Control::default(),
        )
        .unwrap();
        let session = Session::open(&path, &Control::default()).unwrap();
        let before = fs::read(&path).unwrap();
        for workers in [1, 2, 4] {
            let control = Control::default();
            assert_eq!(
                session
                    .verify_with_workers(None, &control, workers)
                    .unwrap(),
                24
            );
            assert_eq!(control.bytes(), 24 * 65_536);
        }
        let default = Control::default();
        assert_eq!(session.verify(None, &default).unwrap(), 24);
        assert_eq!(default.bytes(), 24 * 65_536);
        let ids = session
            .entries()
            .iter()
            .filter(|entry| !entry.is_dir)
            .take(3)
            .map(|entry| entry.id.0)
            .collect::<Vec<_>>();
        let control = Control::default();
        assert_eq!(
            session
                .verify_with_workers(Some(&ids), &control, 4)
                .unwrap(),
            3
        );
        assert_eq!(control.bytes(), 3 * 65_536);
        let cancelled = Control::default();
        cancelled.cancel();
        assert!(session.verify_with_workers(None, &cancelled, 4).is_err());
        assert_eq!(cancelled.bytes(), 0);
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn user_facing_extraction_defaults_to_buffered_and_can_request_strict() {
    use quark_app::ExtractionDurability;
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let inputs = [tmp.path().join("a.txt"), tmp.path().join("b.txt")];
    fs::write(&inputs[0], b"one").unwrap();
    fs::write(&inputs[1], b"two").unwrap();
    let archive = tmp.path().join("ordinary.zip");
    create_zip(&inputs, &archive, WriteMethod::Deflate, &Control::default()).unwrap();
    let s = Session::open(&archive, &Control::default()).unwrap();
    let normal = s
        .extract(None, &tmp.path().join("normal"), &Control::default())
        .unwrap();
    let strict = s
        .extract_with_durability(
            None,
            &tmp.path().join("strict"),
            &Control::default(),
            ExtractionDurability::SyncEachFile,
        )
        .unwrap();
    assert_eq!(normal.durability, ExtractionDurability::OsBuffered);
    assert_eq!(strict.durability, ExtractionDurability::SyncEachFile);
    for name in ["a.txt", "b.txt"] {
        assert_eq!(
            fs::read(normal.destination.join(name)).unwrap(),
            fs::read(strict.destination.join(name)).unwrap()
        );
    }
    let one = s
        .extract(
            Some(&[s.entries()[0].id.0]),
            &tmp.path().join("one"),
            &Control::default(),
        )
        .unwrap();
    assert_eq!(one.durability, ExtractionDurability::SyncEachFile);
    let parent = tmp.path().join("parent");
    fs::create_dir(&parent).unwrap();
    assert_eq!(
        s.extract_to_parent(None, &parent, &Control::default())
            .unwrap()
            .durability,
        ExtractionDurability::OsBuffered
    );
    assert_eq!(
        s.extract_to_parent_with_durability(
            None,
            &parent,
            &Control::default(),
            ExtractionDurability::SyncEachFile
        )
        .unwrap()
        .durability,
        ExtractionDurability::SyncEachFile
    );
}

#[test]
fn explicit_mixed_creation_preserves_groups_order_contents_and_guards() {
    use quark_app::{
        create_zip_mixed,
        MixedInputCompression::{Balanced, StoreAlreadyCompressed},
    };
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let media = tmp.path().join("Média");
    let docs = tmp.path().join("文書");
    fs::create_dir_all(media.join("nested")).unwrap();
    fs::create_dir_all(docs.join("nested")).unwrap();
    let stored = b"Ordinary data explicitly chosen for Store";
    let balanced = b"Ordinary data explicitly chosen for Balanced";
    fs::write(media.join("nested/plain.txt"), stored).unwrap();
    fs::write(media.join("unknown"), b"no extension").unwrap();
    fs::write(docs.join("looks-compressed.png"), balanced).unwrap();
    fs::write(docs.join("nested/packed.zip"), b"plain text").unwrap();
    let tail = tmp.path().join("tail.bin");
    fs::write(&tail, b"another explicit file").unwrap();
    // Input order is explicit and intentionally interleaves policies.
    let paths = vec![media.clone(), docs.clone(), tail.clone()];
    let methods = [StoreAlreadyCompressed, Balanced, StoreAlreadyCompressed];
    let archive = tmp.path().join("mixed.zip");
    let result = create_zip_mixed(&paths, &methods, &archive, &Control::default()).unwrap();
    let session = Session::open(&archive, &Control::default()).unwrap();
    let actual: Vec<_> = session
        .entries()
        .iter()
        .map(|entry| {
            (
                String::from_utf8(entry.raw_name.clone()).unwrap(),
                entry.method,
            )
        })
        .collect();
    assert_eq!(
        actual,
        vec![
            ("Média/".into(), 0),
            ("Média/nested/".into(), 0),
            ("Média/nested/plain.txt".into(), 0),
            ("Média/unknown".into(), 0),
            ("文書/".into(), 0),
            ("文書/looks-compressed.png".into(), 8),
            ("文書/nested/".into(), 0),
            ("文書/nested/packed.zip".into(), 8),
            ("tail.bin".into(), 0),
        ]
    );
    assert_eq!(result.entries, actual.len());
    let verify = Control::default();
    assert_eq!(session.verify(None, &verify).unwrap(), 5);
    assert_eq!(verify.bytes(), result.source_bytes);
    for (name, expected) in [
        ("Média/nested/plain.txt", stored.as_slice()),
        ("Média/unknown", b"no extension".as_slice()),
        ("文書/looks-compressed.png", balanced.as_slice()),
        ("文書/nested/packed.zip", b"plain text".as_slice()),
        ("tail.bin", b"another explicit file".as_slice()),
    ] {
        let entry = session
            .entries()
            .iter()
            .find(|e| e.raw_name == name.as_bytes())
            .unwrap();
        let preview = session
            .preview(entry.id.0, 65_536, &Control::default())
            .unwrap();
        assert!(preview.verified);
        assert_eq!(preview.bytes, expected);
        assert_eq!(fs::read(tmp.path().join(name)).unwrap(), expected);
    }
    let baseline = fs::read(&archive).unwrap();
    assert!(create_zip_mixed(&paths, &methods, &archive, &Control::default()).is_err());
    assert_eq!(fs::read(&archive).unwrap(), baseline);
    let rejected = tmp.path().join("rejected.zip");
    for wrong in [&methods[..2], &[Balanced, Balanced, Balanced][..]] {
        assert!(create_zip_mixed(&paths, wrong, &rejected, &Control::default()).is_err());
        assert!(!rejected.exists());
    }
    let cancelled = Control::default();
    cancelled.cancel();
    assert!(create_zip_mixed(&paths, &methods, &rejected, &cancelled).is_err());
    assert!(!rejected.exists());
    // Two ordinary inputs with identical archive root names cannot assign
    // conflicting methods. The existing path plan rejects the conflict.
    let other = tmp.path().join("other").join("Média");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("plain.txt"), b"separate ordinary source").unwrap();
    assert!(create_zip_mixed(
        &[media, other],
        &[StoreAlreadyCompressed, Balanced],
        &rejected,
        &Control::default()
    )
    .is_err());
    assert!(!rejected.exists());
}

#[test]
fn balanced_creation_routes_each_file_by_recorded_length_in_both_policies() {
    use quark_app::{create_zip_mixed, MixedInputCompression};
    use quark_formats::ArchiveWriter;
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let stored = tmp.path().join("media.bin");
    let media: Vec<u8> = (0..131_089).map(|i| (i % 199) as u8).collect();
    fs::write(&stored, &media).unwrap();
    for size in [65_535, 65_536, 65_537, 262_145] {
        let input = tmp.path().join(format!("document-{size}.png"));
        let data: Vec<u8> = (0..size).map(|i| ((i * 17) % 251) as u8).collect();
        fs::write(&input, &data).unwrap();
        let ordinary = tmp.path().join(format!("ordinary-{size}.zip"));
        let mixed = tmp.path().join(format!("mixed-{size}.zip"));
        let name = input.file_name().unwrap().to_str().unwrap();
        let expected_method = WriteMethod::Deflate.for_source_size(size as u64);
        for (path, is_mixed) in [(&ordinary, false), (&mixed, true)] {
            if is_mixed {
                create_zip_mixed(
                    &[input.clone(), stored.clone()],
                    &[
                        MixedInputCompression::Balanced,
                        MixedInputCompression::StoreAlreadyCompressed,
                    ],
                    path,
                    &Control::default(),
                )
                .unwrap();
            } else {
                create_zip(
                    std::slice::from_ref(&input),
                    path,
                    WriteMethod::Deflate,
                    &Control::default(),
                )
                .unwrap();
            }
            let mut reference = ArchiveWriter::new(Vec::new());
            reference
                .add_entry(name, expected_method, &mut data.as_slice(), &|_| true)
                .unwrap();
            if is_mixed {
                reference
                    .add_entry(
                        "media.bin",
                        WriteMethod::Store,
                        &mut media.as_slice(),
                        &|_| true,
                    )
                    .unwrap();
            }
            assert_eq!(fs::read(path).unwrap(), reference.finish().unwrap());
            let session = Session::open(path, &Control::default()).unwrap();
            assert_eq!(
                session.verify(None, &Control::default()).unwrap(),
                if is_mixed { 2 } else { 1 }
            );
            assert_eq!(session.entries()[0].method, 8);
            if is_mixed {
                assert_eq!(session.entries()[1].method, 0);
            }
        }
        assert_eq!(fs::read(&input).unwrap(), data);
    }
    assert_eq!(fs::read(stored).unwrap(), media);
}

#[test]
fn experimental_fast_routes_recorded_boundaries_without_changing_normal_fast() {
    use quark_formats::ArchiveWriter;
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    for size in [65_535, 65_536, 65_537, 262_145] {
        let input = tmp.path().join(format!("note-{size}.txt"));
        let data: Vec<u8> = (0..size).map(|i| ((i * 17) % 251) as u8).collect();
        fs::write(&input, &data).unwrap();
        let ordinary = tmp.path().join(format!("fast-{size}.zip"));
        let experimental = tmp.path().join(format!("experimental-{size}.zip"));
        for (path, method) in [
            (&ordinary, WriteMethod::DeflateFast),
            (&experimental, WriteMethod::DeflateFastExperimental),
        ] {
            create_zip(
                std::slice::from_ref(&input),
                path,
                method,
                &Control::default(),
            )
            .unwrap();
            let actual_method = if method == WriteMethod::DeflateFastExperimental && size <= 65_536
            {
                WriteMethod::DeflateFast
            } else {
                method
            };
            let mut reference = ArchiveWriter::new(Vec::new());
            reference
                .add_entry(
                    input.file_name().unwrap().to_str().unwrap(),
                    actual_method,
                    &mut data.as_slice(),
                    &|_| true,
                )
                .unwrap();
            assert_eq!(fs::read(path).unwrap(), reference.finish().unwrap());
            let session = Session::open(path, &Control::default()).unwrap();
            assert_eq!(session.verify(None, &Control::default()).unwrap(), 1);
            assert_eq!(session.entries()[0].method, 8);
        }
        if size <= 65_536 {
            assert_eq!(
                fs::read(&ordinary).unwrap(),
                fs::read(&experimental).unwrap()
            );
        }
        let saved = fs::read(&experimental).unwrap();
        assert!(create_zip(
            std::slice::from_ref(&input),
            &experimental,
            WriteMethod::DeflateFastExperimental,
            &Control::default()
        )
        .is_err());
        assert_eq!(fs::read(&experimental).unwrap(), saved);
        let rejected = tmp.path().join("cancelled.zip");
        let control = Control::default();
        control.cancel();
        assert!(create_zip(
            std::slice::from_ref(&input),
            &rejected,
            WriteMethod::DeflateFastExperimental,
            &control
        )
        .is_err());
        assert!(!rejected.exists());
        assert_eq!(fs::read(&input).unwrap(), data);
    }
}

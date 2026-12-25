// Standalone integration test: copy to crates/quark-desktop/tests/additional_formats.rs.
use quark_desktop::DesktopBackend;
use quark_ui::{format_contract as f, *};
use std::{fs, path::Path};

const NOTE: &[u8] = b"An ordinary checksum-free Zstandard note.\n";
// Official zstd 1.5.7 --no-check ordinary frame, previous native CLI test fixture.
// SHA256 a46490c5af827f1829d2b542e649f2eb357b282362bd628941b2b38ccdbb7a2d.
const NOTE_ZST: &[u8] = &[
    0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x58, 0x51, 0x01, 0x00, 0x41, 0x6e, 0x20, 0x6f, 0x72, 0x64, 0x69,
    0x6e, 0x61, 0x72, 0x79, 0x20, 0x63, 0x68, 0x65, 0x63, 0x6b, 0x73, 0x75, 0x6d, 0x2d, 0x66, 0x72,
    0x65, 0x65, 0x20, 0x5a, 0x73, 0x74, 0x61, 0x6e, 0x64, 0x61, 0x72, 0x64, 0x20, 0x6e, 0x6f, 0x74,
    0x65, 0x2e, 0x0a,
];

fn execute(backend: &DesktopBackend, req: Request) -> Result<Response, UiError> {
    backend.execute(req, &OperationControl::default())
}
fn new_archive(backend: &DesktopBackend, input: &Path, output: &Path, kind: f::CreateKind) {
    let req = if kind == f::CreateKind::Zip {
        Request::Create {
            inputs: vec![input.into()],
            output: output.into(),
            preset: CreatePreset::Standard,
        }
    } else {
        Request::CreateAdditional {
            intent: f::AdditionalCreateIntent {
                kind,
                inputs: vec![input.into()],
                output: output.into(),
            },
        }
    };
    let response = execute(backend, req).unwrap();
    if kind == f::CreateKind::Zip {
        assert!(matches!(response, Response::Completed(_)));
    } else {
        assert!(
            matches!(response, Response::AdditionalCreated { kind: actual, .. } if actual == kind)
        );
    }
}
fn open(backend: &DesktopBackend, path: &Path) -> Result<SessionId, UiError> {
    Ok(
        match execute(backend, Request::Open { path: path.into() })? {
            Response::Opened(a) => a.session,
            Response::AdditionalOpened { archive, .. } => archive.session,
            _ => panic!("expected actual open"),
        },
    )
}
#[test]
fn actual_mixed_sessions_share_open_count_and_close_releases_capacity() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let source = root.join("note.txt");
    fs::write(&source, NOTE).unwrap();
    let backend = DesktopBackend::default();
    let mut ids = Vec::new();
    for index in 0..8 {
        let (suffix, kind) = if index % 2 == 0 {
            ("zip", f::CreateKind::Zip)
        } else {
            ("gz", f::CreateKind::Gzip)
        };
        let path = root.join(format!("archive-{index}.{suffix}"));
        new_archive(&backend, &source, &path, kind);
        ids.push(open(&backend, &path).unwrap());
    }
    let extra = root.join("extra.tar");
    new_archive(&backend, &source, &extra, f::CreateKind::TarUstar);
    assert!(open(&backend, &extra).is_err());
    assert!(matches!(
        execute(&backend, Request::Activate { session: ids[0] }).unwrap(),
        Response::Opened(_)
    ));
    assert!(
        matches!(execute(&backend, Request::Activate { session: ids[1] }).unwrap(), Response::AdditionalOpened { format, .. } if format.kind == f::ArchiveKind::Gzip)
    );
    assert!(matches!(
        execute(&backend, Request::Close { session: ids[1] }).unwrap(),
        Response::Closed { .. }
    ));
    let added = open(&backend, &extra).unwrap();
    assert!(!ids.contains(&added));
    assert!(execute(&backend, Request::Activate { session: ids[1] }).is_err());
}

#[test]
fn actual_checksum_free_zstd_catalog_and_late_cancel_acceptance() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let archive = root.join("note.zst");
    fs::write(&archive, NOTE_ZST).unwrap();
    let backend = DesktopBackend::default();
    let catalog = backend.format_catalog();
    let mut model = UiModel::with_catalog(catalog);
    let request = Request::Open {
        path: archive.clone(),
    };
    if !catalog.accepts(f::ArchiveKind::Zstd) {
        assert!(model.start(request.clone()).is_err());
        assert!(execute(&backend, request).is_err());
        return;
    }
    let job = model.start(request.clone()).unwrap();
    let result = execute(&backend, request).unwrap();
    assert!(model.finish(job.id, Ok(result)));
    let session = model.session().unwrap();
    assert_eq!(model.page.as_ref().unwrap().rows[0].size, None);
    let req = Request::Verify {
        session,
        selection: Selection::All,
    };
    let job = model.start(req.clone()).unwrap();
    let response = execute(&backend, req).unwrap();
    let integrity = f::VerifiedIntegrity::StreamComplete(f::OuterIntegrity::ZstdNoFrameChecksum);
    assert!(
        matches!(&response, Response::AdditionalVerified { verified, .. } if verified.integrity == integrity && verified.bytes == NOTE.len() as u64)
    );
    assert!(model.finish(job.id, Ok(response)));

    let output = root.join("restored.txt");
    let req = Request::ExtractFile {
        session,
        entry: 0,
        output: output.clone(),
    };
    let job = model.start(req.clone()).unwrap();
    // Actual publication first; late cancel acknowledges its existing result, not a synthetic success.
    let response = backend.execute(req.clone(), &job.control).unwrap();
    assert_eq!(fs::read(&output).unwrap(), NOTE);
    assert!(model.cancel(JobClass::Write));
    assert!(model.finish(job.id, Ok(response)));
    assert!(
        matches!(model.notice, Some(Notice::AdditionalExtracted { extracted, .. }) if extracted.output == output && extracted.integrity == integrity)
    );
    assert!(execute(&backend, req).is_err());
    assert_eq!(fs::read(&output).unwrap(), NOTE);
    assert_eq!(fs::read(&archive).unwrap(), NOTE_ZST);
}

#[test]
fn actual_cancel_before_publication_never_creates_destination() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let source = root.join("note.txt");
    fs::write(&source, NOTE).unwrap();
    let backend = DesktopBackend::default();
    let gzip = root.join("note.gz");
    new_archive(&backend, &source, &gzip, f::CreateKind::Gzip);
    let session = open(&backend, &gzip).unwrap();
    let dest = root.join("not-published.txt");
    let control = OperationControl::default();
    control.cancel();
    let response = backend.execute(
        Request::ExtractFile {
            session,
            entry: 0,
            output: dest.clone(),
        },
        &control,
    );
    assert!(matches!(
        response,
        Err(UiError {
            kind: ErrorKind::Cancelled,
            ..
        })
    ));
    assert!(!dest.exists());
}

#[cfg(windows)]
#[test]
fn additional_creation_refuses_lexically_changed_output_before_publication() {
    let temp = tempfile::tempdir().unwrap();
    let root = std::path::absolute(temp.path()).unwrap();
    let source = root.join("note.txt");
    let sub = root.join("selected-folder");
    fs::create_dir(&sub).unwrap();
    fs::write(&source, NOTE).unwrap();
    let ordinary = root.join("note.tar");
    let lexical = sub.join("..").join("note.tar");
    // Windows absolute lexical normalization differs here, so refuse before
    // actual creation rather than publish and later reject a successful result.
    assert_ne!(std::path::absolute(&lexical).unwrap(), lexical);
    let backend = DesktopBackend::default();
    let result = execute(
        &backend,
        Request::CreateAdditional {
            intent: f::AdditionalCreateIntent {
                kind: f::CreateKind::TarUstar,
                inputs: vec![source],
                output: lexical,
            },
        },
    );
    assert_eq!(result.unwrap_err().kind, ErrorKind::Invalid);
    assert!(!ordinary.exists());
}

#[test]
fn additional_creation_accepts_equivalent_dot_output_and_model_reports_actual_success() {
    let temp = tempfile::tempdir().unwrap();
    let root = std::path::absolute(temp.path()).unwrap();
    let source = root.join("note.txt");
    fs::write(&source, NOTE).unwrap();
    let output = root.join(".").join("note.tar");
    assert_eq!(std::path::absolute(&output).unwrap(), output);
    let backend = DesktopBackend::default();
    let mut model = UiModel::with_catalog(backend.format_catalog());
    let job = model
        .start(Request::CreateAdditional {
            intent: f::AdditionalCreateIntent {
                kind: f::CreateKind::TarUstar,
                inputs: vec![source],
                output: output.clone(),
            },
        })
        .unwrap();
    let result = backend.execute(job.request.clone(), &job.control);
    assert!(model.finish(job.id, result));
    assert!(
        matches!(&model.notice, Some(Notice::AdditionalCreated { kind: f::CreateKind::TarUstar, completed }) if completed.output == output)
    );
    assert!(output.is_file());
}

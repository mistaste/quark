//! Ordinary app-service creation benchmark, fixed generated inputs only.
use quark_app::{create_zip, Control, Session};
use quark_formats::WriteMethod;
use std::{io, path::PathBuf, time::Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cwd = std::env::current_dir()?.canonicalize()?;
    assert_eq!(
        cwd.file_name().and_then(|name| name.to_str()),
        Some("store-mode-benchmark")
    );
    assert_eq!(
        cwd.parent()
            .and_then(|p| p.file_name())
            .and_then(|name| name.to_str()),
        Some("Quark-build-cache")
    );
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    assert_eq!(args.len(), 2);
    let (bytes, files, entries) = match args[0].as_str() {
        "small" => (16 * 1024 * 1024, 4096, 4129),
        "mixed" => (32 * 1024 * 1024, 16, 19),
        "random" => (16 * 1024 * 1024, 8, 9),
        _ => return Err(io::Error::other("unknown generated dataset").into()),
    };
    let method = match args[1].as_str() {
        "store" => WriteMethod::Store,
        "fast" => WriteMethod::DeflateFast,
        "balanced" => WriteMethod::Deflate,
        _ => return Err(io::Error::other("unknown benchmark method").into()),
    };
    let source = PathBuf::from("sources").join(&args[0]);
    let output = PathBuf::from("sample.zip");
    let control = Control::default();
    let start = Instant::now();
    let result = create_zip(&[source], &output, method, &control)?;
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.;
    assert_eq!(result.source_bytes, bytes);
    assert_eq!(result.entries, entries);
    assert!(result.cleanup_warning.is_none());

    // Full existing application verification is outside the creation timer.
    let session = Session::open(&output, &control)?;
    assert_eq!(session.verify(None, &control)?, files);
    println!("{elapsed_ms:.6}");
    Ok(())
}

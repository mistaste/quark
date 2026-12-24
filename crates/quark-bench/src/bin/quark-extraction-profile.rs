//! Ordinary extraction to disk, using the actual app session and core.
//! Fixed generated inputs only; fresh destinations, no user data.
use quark_app::{Control, Session};
use quark_formats::{ArchiveWriter, WriteMethod};
use std::{
    fs::{self, OpenOptions},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::Instant,
};

struct Sample {
    name: String,
    seed: usize,
    bytes: usize,
    method: WriteMethod,
    comparison_pattern: bool,
}
fn samples(mixed: bool, comparison: Option<WriteMethod>) -> Vec<Sample> {
    if let Some(method) = comparison {
        return (0..4096)
            .map(|id| Sample {
                name: format!("small/d{:03}/f{id:05}.txt", id / 128),
                seed: id,
                bytes: 4096,
                method,
                comparison_pattern: true,
            })
            .collect();
    }
    let mut items = Vec::new();
    for id in 0..4096 {
        items.push(Sample {
            name: format!("project/assets/group{:02}/sample{id:04}.dat", id / 64),
            seed: id,
            bytes: 4096,
            method: WriteMethod::Deflate,
            comparison_pattern: false,
        });
    }
    if mixed {
        for id in 0..64 {
            items.push(Sample {
                name: format!("project/media/chunk{id:02}.bin"),
                seed: 4096 + id,
                bytes: 256 * 1024,
                method: if id & 1 == 0 {
                    WriteMethod::Store
                } else {
                    WriteMethod::Deflate
                },
                comparison_pattern: false,
            });
        }
        for id in 0..4 {
            items.push(Sample {
                name: format!("project/data/record{id}.bin"),
                seed: 4160 + id,
                bytes: 8 * 1024 * 1024,
                method: if id & 1 == 0 {
                    WriteMethod::Store
                } else {
                    WriteMethod::Deflate
                },
                comparison_pattern: false,
            });
        }
    }
    items
}
fn generated(s: &Sample) -> Vec<u8> {
    if s.comparison_pattern {
        let record = format!("Quark benchmark file {:05}\n", s.seed);
        return record
            .as_bytes()
            .iter()
            .copied()
            .cycle()
            .take(s.bytes)
            .collect();
    }
    let mut state = 0x6a09e667u32.wrapping_add(s.seed as u32);
    let mut data = vec![0; s.bytes];
    // Mix deterministic text-like/repetitive and incompressible samples.
    for (offset, byte) in data.iter_mut().enumerate() {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        *byte = if s.seed & 3 == 0 {
            b"ordinary sample record\n"[offset % b"ordinary sample record\n".len()]
        } else {
            (state >> 24) as u8
        };
    }
    data
}
fn fixture(path: &Path, items: &[Sample]) -> u64 {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap();
    let mut writer = ArchiveWriter::new(BufWriter::new(file));
    for s in items {
        let data = generated(s);
        assert_eq!(
            writer
                .add_entry(&s.name, s.method, &mut data.as_slice(), &|_| true)
                .unwrap(),
            s.bytes as u64
        );
    }
    writer.finish().unwrap().flush().unwrap();
    fs::metadata(path).unwrap().len()
}
fn count_files(root: &Path) -> usize {
    let mut count = 0;
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for item in fs::read_dir(dir).unwrap() {
            let item = item.unwrap();
            let kind = item.file_type().unwrap();
            if kind.is_dir() {
                stack.push(item.path());
            } else {
                assert!(kind.is_file());
                count += 1;
            }
        }
    }
    count
}
fn verify(root: &Path, items: &[Sample]) {
    assert_eq!(count_files(root), items.len());
    for s in items {
        let actual = fs::read(root.join(&s.name)).unwrap();
        assert_eq!(actual, generated(s), "fixture mismatch: {}", s.name);
    }
}
fn ms(value: Instant) -> f64 {
    value.elapsed().as_secs_f64() * 1000.0
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let dataset = args
        .next()
        .and_then(|s| s.into_string().ok())
        .expect("small, mixed, comparison-store or comparison-deflate");
    let (mixed, comparison) = match dataset.as_str() {
        "small" => (false, None),
        "mixed" => (true, None),
        "comparison-store" => (false, Some(WriteMethod::Store)),
        "comparison-deflate" => (false, Some(WriteMethod::Deflate)),
        _ => panic!("small, mixed, comparison-store or comparison-deflate"),
    };
    let parent = PathBuf::from(args.next().expect("existing dedicated benchmark parent"));
    let comparison_archive = comparison.map(|_| {
        PathBuf::from(args.next().expect("exact generated comparison fixture ZIP"))
            .canonicalize()
            .unwrap()
    });
    #[cfg(feature = "extraction-lanes")]
    let lanes = args.next().map(|n| {
        let n: usize = n
            .into_string()
            .unwrap()
            .parse()
            .expect("lane count: 1, 2, 4 or 8");
        assert!([1, 2, 4, 8].contains(&n));
        let profiled = cfg!(feature = "extraction-profile");
        assert!(
            !profiled,
            "run lane comparisons without phase instrumentation"
        );
        n
    });
    assert!(args.next().is_none());
    let parent = parent.canonicalize().unwrap();
    let owned = tempfile::Builder::new()
        .prefix("quark-profile-")
        .tempdir_in(&parent)
        .unwrap();
    let items = samples(mixed, comparison);
    let total: u64 = items.iter().map(|s| s.bytes as u64).sum();
    let (archive, archive_bytes) = if let Some(archive) = comparison_archive {
        // The external fixture must have been produced and SHA-256 checked
        // by the comparison harness. Verify its exact output bytes below.
        let expected = match dataset.as_str() {
            "comparison-store" => 17_260_566,
            "comparison-deflate" => 722_138,
            _ => unreachable!(),
        };
        let actual = fs::metadata(&archive).unwrap().len();
        assert_eq!(actual, expected, "comparison ZIP length differs");
        (archive, actual)
    } else {
        let archive = owned.path().join("ordinary.zip");
        let archive_bytes = fixture(&archive, &items);
        (archive, archive_bytes)
    };
    #[cfg(feature = "extraction-lanes")]
    if let Some(lanes) = lanes {
        compare_lanes(
            &dataset,
            lanes,
            &archive,
            owned.path(),
            &items,
            archive_bytes,
            total,
        );
        return;
    }
    let profiled = cfg!(feature = "extraction-profile");
    println!("run,dataset,profiled,round,files,output_bytes,archive_bytes,open_ms,extract_ms");
    for round in 0..=3 {
        // One warmup (round zero), three timed complete extractions.
        // A new destination per round; verification and cleanup outside timing.
        let destination = owned.path().join(format!("output-{round}"));
        let control = Control::default();
        let start = Instant::now();
        let session = Session::open(&archive, &control).unwrap();
        let open_ms = ms(start);
        #[cfg(feature = "extraction-profile")]
        quark_core::extraction_profile::reset();
        let start = Instant::now();
        let result = session.extract(None, &destination, &control).unwrap();
        let extract_ms = ms(start);
        #[cfg(feature = "extraction-profile")]
        let snapshot = quark_core::extraction_profile::snapshot();
        #[cfg(feature = "extraction-profile")]
        {
            use quark_core::extraction_profile::Phase;
            let calls = |phase| snapshot.iter().find(|s| s.phase == phase).unwrap().calls;
            for phase in [
                Phase::FileCreate,
                Phase::FileCreateLockWait,
                Phase::ProviderInclusive,
                Phase::Flush,
                Phase::FileProvenance,
                Phase::FileProvenanceLockWait,
                Phase::DurableSync,
            ] {
                assert_eq!(calls(phase), items.len() as u64);
            }
            for phase in [
                Phase::StageInit,
                Phase::DirectoryProvenance,
                Phase::VerifyStage,
                Phase::SourceGuard,
                Phase::Publish,
            ] {
                assert_eq!(calls(phase), 1);
            }
            assert_eq!(calls(Phase::DirectoryCreate), result.directories as u64);
            assert!(calls(Phase::OutputWrite) >= items.len() as u64);
            assert!(snapshot
                .iter()
                .all(|sample| sample.cpu_samples <= sample.calls));
        }
        assert_eq!(result.files, items.len());
        assert_eq!(result.bytes, total);
        assert_eq!(result.destination, destination);
        verify(&destination, &items);
        println!("run,{dataset},{profiled},{round},{},{total},{archive_bytes},{open_ms:.3},{extract_ms:.3}", items.len());
        #[cfg(feature = "extraction-profile")]
        for sample in snapshot {
            // A missing CPU clock is reported via sample count, not a false zero.
            println!(
                "phase,{dataset},{round},{:?},{},{},{},{}",
                sample.phase, sample.calls, sample.wall_ns, sample.cpu_ns, sample.cpu_samples
            );
        }
        // This destination was uniquely created in our private fixture root.
        let resolved = destination.canonicalize().unwrap();
        assert_eq!(
            resolved.parent(),
            Some(owned.path().canonicalize().unwrap().as_path())
        );
        fs::remove_dir_all(&resolved).unwrap();
    }
    // TempDir removes only our generated archive and the private fixture root.
}

/// Developer-only direct formats/core comparison, not application/UI timing.
/// The generated corpus contains regular files only. All formats integrity
/// checks and transactional core operations are the same as production.
#[cfg(feature = "extraction-lanes")]
fn compare_lanes(
    dataset: &str,
    lanes: usize,
    archive: &Path,
    owned: &Path,
    items: &[Sample],
    archive_bytes: u64,
    total: u64,
) {
    use quark_core::{EntryKind, InputEntry, Limits};
    use quark_formats::{Archive, EntryId, OpenLimits};
    use std::{
        io,
        sync::atomic::{AtomicBool, AtomicU64, Ordering},
    };

    // Mirror the application's accepted byte-progress accounting so these
    // timings do not silently omit its per-write counter. Retain cancellation.
    struct ProgressWriter<'a> {
        sink: &'a mut dyn Write,
        cancel: &'a AtomicBool,
        written: &'a AtomicU64,
    }
    impl Write for ProgressWriter<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.cancel.load(Ordering::Acquire) {
                return Err(io::Error::other("operation cancelled"));
            }
            let n = self.sink.write(buf)?;
            let mut old = self.written.load(Ordering::Relaxed);
            loop {
                match self.written.compare_exchange_weak(
                    old,
                    old.saturating_add(n as u64),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(next) => old = next,
                }
            }
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.sink.flush()
        }
    }

    println!("lanes,dataset,workers,round,files,output_bytes,archive_bytes,format_open_ms,plan_ms,execute_ms");
    for round in 0..=3 {
        let destination = owned.join(format!("output-{round}"));
        let cancel = AtomicBool::new(false);
        let written = AtomicU64::new(0);
        let start = Instant::now();
        let source = Archive::open_with_control(archive, OpenLimits::default(), &|| {
            !cancel.load(Ordering::Acquire)
        })
        .unwrap();
        let open_ms = ms(start);
        let start = Instant::now();
        assert_eq!(source.entries().len(), items.len());
        let input = source
            .entries()
            .iter()
            .zip(items)
            .map(|(entry, expected)| {
                assert!(quark_app::extraction_supported(entry));
                assert!(!entry.is_dir);
                assert_eq!(entry.raw_name, expected.name.as_bytes());
                assert_eq!(entry.uncompressed_size, expected.bytes as u64);
                assert_eq!(
                    entry.method,
                    if expected.method == WriteMethod::Deflate {
                        8
                    } else {
                        0
                    }
                );
                InputEntry {
                    id: entry.id.0,
                    raw_name: entry.raw_name.clone(),
                    size: entry.uncompressed_size,
                    kind: EntryKind::File,
                }
            })
            .collect::<Vec<_>>();
        let plan = quark_core::plan(
            &input,
            Limits {
                max_workers: lanes,
                ..Limits::default()
            },
        )
        .unwrap();
        let plan_ms = ms(start);
        let start = Instant::now();
        source.ensure_source_unchanged().unwrap();
        let result = quark_core::execute_with_origin_guard(
            &plan,
            &destination,
            &cancel,
            Some((archive, source.source_file())),
            || source.ensure_source_unchanged().map_err(|e| e.to_string()),
            |id, out, gate| {
                let mut output = ProgressWriter {
                    sink: out,
                    cancel: &cancel,
                    written: &written,
                };
                source
                    .copy_entry(EntryId(id), &mut output, gate)
                    .map_err(|e| e.to_string())
            },
        )
        .unwrap();
        let execute_ms = ms(start);
        assert_eq!(result.files, items.len());
        assert_eq!(result.bytes, total);
        assert_eq!(written.load(Ordering::Relaxed), total);
        assert_eq!(result.destination, destination);
        verify(&destination, items);
        println!("lanes,{dataset},{lanes},{round},{},{total},{archive_bytes},{open_ms:.3},{plan_ms:.3},{execute_ms:.3}", items.len());
        // Verified uniquely generated destination beneath the owned fixture.
        let resolved = destination.canonicalize().unwrap();
        assert_eq!(
            resolved.parent(),
            Some(owned.canonicalize().unwrap().as_path())
        );
        fs::remove_dir_all(&resolved).unwrap();
    }
}

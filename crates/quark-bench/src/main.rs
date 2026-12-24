use quark_app::{Control, Session};
use quark_formats::{Archive, ArchiveWriter, EntryId, OpenLimits, WriteMethod};
use rawzip::{CompressionMethod, ZipArchiveWriter};
use std::{
    fs::File,
    io::{self, Write},
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant,
};
use tempfile::tempdir;

const COUNT: usize = 200_000;
const SMALL_COUNT: usize = 4096;
const SMALL_SIZE: usize = 4096;

fn metadata_fixture(path: &Path, dirs: usize, shuffled: bool) {
    fn order(shuffled: bool) -> Vec<usize> {
        let mut order: Vec<_> = (0..COUNT).collect();
        if shuffled {
            let mut state = 0x1234abcdu64;
            for i in (1..COUNT).rev() {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                order.swap(i, ((state >> 16) as usize) % (i + 1));
            }
        }
        order
    }
    let file = File::create(path).unwrap();
    let mut writer = ZipArchiveWriter::new(std::io::BufWriter::new(file));
    for i in order(shuffled) {
        let name = format!("project/src/mod_{:06}/asset_{i:06}.rs", i / (COUNT / dirs));
        let (mut entry, config) = writer
            .new_file(name.as_str())
            .compression_method(CompressionMethod::STORE)
            .start()
            .unwrap();
        let mut w = config.wrap(&mut entry);
        w.write_all(b"x").unwrap();
        let (_, descriptor) = w.finish().unwrap();
        entry.finish(descriptor).unwrap();
    }
    writer.finish().unwrap().flush().unwrap();
}

fn measure_open() {
    for (dataset, dirs, shuffled) in [
        ("grouped_2k", 2000, false),
        ("shuffled_2k", 2000, true),
        ("shuffled_100k", 100000, true),
    ] {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sample.zip");
        metadata_fixture(&path, dirs, shuffled);
        let bytes = std::fs::metadata(&path).unwrap().len();
        for run in 0..24 {
            let t = Instant::now();
            let archive = Archive::open(&path, OpenLimits::default()).unwrap();
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(archive.entries().len(), COUNT);
            assert_eq!(archive.entries()[COUNT - 1].uncompressed_size, 1);
            if run >= 3 {
                println!("open,{dataset},1,{},{COUNT},1,{bytes},{ms:.4}", run - 2);
            }
        }
    }
}

fn data_for(i: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; SMALL_SIZE];
    let mut state = (i as u32).wrapping_add(0x55555555);
    for (j, byte) in bytes.iter_mut().enumerate() {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        *byte = match i % 4 {
            0 | 1 => b"example small text line\n"[j % b"example small text line\n".len()],
            _ => (state >> 24) as u8,
        };
    }
    bytes
}
fn create_small(path: &Path, data: &[Vec<u8>]) -> u64 {
    let f = File::create(path).unwrap();
    let mut writer = ArchiveWriter::new(std::io::BufWriter::new(f));
    for (i, bytes) in data.iter().enumerate() {
        let name = format!("sample/{:04}/file_{i:06}.bin", i / 32);
        let method = if i % 2 == 0 {
            WriteMethod::Store
        } else {
            WriteMethod::Deflate
        };
        let n = writer
            .add_entry(&name, method, &mut bytes.as_slice(), &|_| true)
            .unwrap();
        assert_eq!(n, SMALL_SIZE as u64);
    }
    writer.finish().unwrap().flush().unwrap();
    std::fs::metadata(path).unwrap().len()
}
fn read_all(archive: &Archive, lanes: usize) -> u64 {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..lanes)
            .map(|_| {
                let next = &next;
                scope.spawn(move || {
                    let mut total = 0;
                    loop {
                        let id = next.fetch_add(1, Ordering::Relaxed);
                        if id >= archive.entries().len() {
                            break;
                        }
                        total += archive
                            .copy_entry(EntryId(id as u64), &mut io::sink(), &|_| true)
                            .unwrap();
                    }
                    total
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).sum()
    })
}
fn measure_small() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("samples.zip");
    let data: Vec<_> = (0..SMALL_COUNT).map(data_for).collect();
    for run in 0..12 {
        let t = Instant::now();
        let bytes = create_small(&path, &data);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let archive = Archive::open(&path, OpenLimits::default()).unwrap();
        assert_eq!(archive.entries().len(), SMALL_COUNT);
        let mut sample = Vec::new();
        archive
            .copy_entry(EntryId(41), &mut sample, &|_| true)
            .unwrap();
        assert_eq!(sample, data[41]);
        if run >= 3 {
            println!(
                "write,mixed_4k,1,{},{SMALL_COUNT},{SMALL_SIZE},{bytes},{ms:.4}",
                run - 2
            );
        }
    }
    let archive = Archive::open(&path, OpenLimits::default()).unwrap();
    let bytes = std::fs::metadata(&path).unwrap().len();
    for run in 0..12 {
        let profiles = [1, 2, 4, 8];
        for p in 0..profiles.len() {
            let lanes = profiles[(p + run) % profiles.len()];
            let t = Instant::now();
            let decoded = read_all(&archive, lanes);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(decoded, (SMALL_COUNT * SMALL_SIZE) as u64);
            if run >= 3 {
                println!(
                    "read,mixed_4k,{lanes},{},{SMALL_COUNT},{SMALL_SIZE},{bytes},{ms:.4}",
                    run - 2
                );
            }
        }
    }
}
fn dataset(name: &str) -> (usize, bool) {
    match name {
        "grouped_2k" => (2000, false),
        "shuffled_2k" => (2000, true),
        "shuffled_100k" => (100000, true),
        _ => panic!("unknown dataset"),
    }
}

fn session_open(name: &str, path: &Path, run: usize) {
    let (dirs, _) = dataset(name);
    let bytes = std::fs::metadata(path).unwrap().len();
    let t = Instant::now();
    let session = Session::open(path, &Control::default()).unwrap();
    let open_ms = t.elapsed().as_secs_f64() * 1000.0;
    let index = session.index();
    assert_eq!(session.entries().len(), COUNT);
    assert_eq!(index.entry_count(), COUNT);
    let t = Instant::now();
    let results = index.search("asset_000123.rs", 10).unwrap();
    let search_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(results.nodes.len(), 1);
    println!(
        "session,{name},1,{run},{COUNT},1,{bytes},{open_ms:.4},{search_ms:.4},{},{},{}",
        index.node_count(),
        index.retained_bytes(),
        dirs
    );
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("open") => measure_open(),
        Some("small") => measure_small(),
        Some("prepare") => {
            let name = std::env::args().nth(2).expect("dataset name");
            let path = std::env::args_os().nth(3).expect("fixture path");
            let (dirs, shuffled) = dataset(&name);
            metadata_fixture(Path::new(&path), dirs, shuffled);
        }
        Some("session") => {
            let name = std::env::args().nth(2).expect("dataset name");
            let path = std::env::args_os().nth(3).expect("fixture path");
            let run = std::env::args()
                .nth(4)
                .unwrap_or_else(|| "1".into())
                .parse()
                .unwrap();
            session_open(&name, Path::new(&path), run);
        }
        Some("single-open") => {
            let path = std::env::args_os().nth(2).expect("fixture path");
            let t = Instant::now();
            let archive = Archive::open(Path::new(&path), OpenLimits::default()).unwrap();
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(archive.entries().len(), COUNT);
            println!(
                "single-open,shuffled_100k,1,1,{COUNT},1,{},{ms:.4}",
                std::fs::metadata(&path).unwrap().len()
            );
        }
        _ => panic!("use open, small, prepare, session, or single-open"),
    }
}

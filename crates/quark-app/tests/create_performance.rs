//! Optional end-to-end create timing with a deterministic small-file corpus.
use quark_app::{create_zip, Control, Session};
use quark_formats::WriteMethod;
use std::{fs, time::Instant};

const COUNT: usize = 4096;
const SIZE: usize = 4096;

fn data_for(i: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; SIZE];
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

#[test]
#[ignore = "optional release benchmark; creates and verifies ordinary synthetic archives"]
fn create_small_files_end_to_end() {
    let temporary = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let root = temporary.path().join("sample");
    fs::create_dir(&root).unwrap();
    let names: Vec<_> = (0..COUNT)
        .map(|i| format!("{:04}/file_{i:06}.bin", i / 32))
        .collect();
    let data: Vec<_> = (0..COUNT).map(data_for).collect();
    for (name, bytes) in names.iter().zip(&data) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    println!("method,run,files,source_bytes,archive_bytes,ms,archive_sha256");
    for run in 0..12 {
        let profiles = [
            ("store", WriteMethod::Store),
            ("deflate", WriteMethod::Deflate),
        ];
        for offset in 0..profiles.len() {
            let (label, method) = profiles[(run + offset) % profiles.len()];
            let output = temporary.path().join(format!("{label}-{run}.zip"));
            let start = Instant::now();
            let result = create_zip(
                std::slice::from_ref(&root),
                &output,
                method,
                &Control::default(),
            )
            .unwrap();
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(result.source_bytes, (COUNT * SIZE) as u64);
            assert!(result.cleanup_warning.is_none());
            let archive_bytes = fs::metadata(&output).unwrap().len();
            let session = Session::open(&output, &Control::default()).unwrap();
            let mut files = 0;
            for entry in session.entries().iter().filter(|entry| !entry.is_dir) {
                let name = std::str::from_utf8(&entry.raw_name).unwrap();
                let i = name
                    .rsplit('/')
                    .next()
                    .unwrap()
                    .strip_prefix("file_")
                    .unwrap()
                    .strip_suffix(".bin")
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                assert_eq!(name, format!("sample/{}", names[i]));
                let preview = session
                    .preview(entry.id.0, SIZE, &Control::default())
                    .unwrap();
                assert!(preview.verified);
                assert_eq!(preview.bytes, data[i]);
                files += 1;
            }
            assert_eq!(files, COUNT);
            drop(session);
            // Optional native checksum utility, outside the timed operation.
            let digest = std::process::Command::new("shasum")
                .args(["-a", "256"])
                .arg(&output)
                .output()
                .ok()
                .filter(|result| result.status.success())
                .and_then(|result| {
                    String::from_utf8(result.stdout)
                        .ok()
                        .and_then(|out| out.split_whitespace().next().map(str::to_owned))
                })
                .unwrap_or_else(|| "-".to_owned());
            fs::remove_file(output).unwrap();
            if run >= 3 {
                println!(
                    "{label},{},{COUNT},{},{archive_bytes},{ms:.4},{digest}",
                    run - 2,
                    COUNT * SIZE
                );
            }
        }
    }
}

use quark_formats::{
    Archive, ArchiveWriter, EntryId, FormatError, OpenLimits, WriteMethod, PREVIEW_MAX_BYTES,
};
use rawzip::{path::EntryPath, CompressionMethod, ZipArchiveWriter};
use std::{
    fs,
    io::Write,
    sync::atomic::{AtomicU64, Ordering},
};
use tempfile::{tempdir, TempDir};

fn open(bytes: &[u8]) -> (TempDir, Archive) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("data.zip");
    fs::write(&path, bytes).unwrap();
    let archive = Archive::open(path, OpenLimits::default()).unwrap();
    (dir, archive)
}
fn make(method: WriteMethod, data: &[u8]) -> Vec<u8> {
    let mut writer = ArchiveWriter::new(Vec::<u8>::new());
    assert_eq!(
        writer
            .add_entry("file.bin", method, &mut &data[..], &|_| true)
            .unwrap(),
        data.len() as u64
    );
    writer.finish().unwrap()
}
fn sig(bytes: &[u8], signature: &[u8; 4]) -> usize {
    bytes
        .windows(4)
        .rposition(|window| window == signature)
        .unwrap()
}
fn set16(bytes: &mut [u8], pos: usize, value: u16) {
    bytes[pos..pos + 2].copy_from_slice(&value.to_le_bytes());
}
fn set32(bytes: &mut [u8], pos: usize, value: u32) {
    bytes[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
}
fn read32(bytes: &[u8], pos: usize) -> u32 {
    u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap())
}
fn open_error(bytes: &[u8], limits: OpenLimits) -> FormatError {
    let dir = tempdir().unwrap();
    let path = dir.path().join("bad.zip");
    fs::write(&path, bytes).unwrap();
    Archive::open(path, limits).unwrap_err()
}

#[test]
fn reader_crc_matches_portable_checksum_at_chunk_boundaries() {
    for len in [
        0, 1, 15, 16, 31, 32, 63, 64, 4096, 65_535, 65_536, 65_537, 131_089,
    ] {
        let data: Vec<u8> = (0..len)
            .map(|i| {
                if i % 7 < 3 {
                    0xa5
                } else {
                    (i * 17 % 251) as u8
                }
            })
            .collect();
        let expected = rawzip::crc32(&data);
        for step in [1, 7, 16, 31, 64, 4096, 65_536] {
            let mut native = crc32fast::Hasher::new();
            let mut portable = rawzip::Crc32::new();
            native.update(&[]);
            for bytes in data.chunks(step) {
                native.update(bytes);
                portable.update(bytes);
            }
            assert_eq!(native.total_len(), data.len() as u64);
            assert_eq!(native.finalize(), portable.checksum());
            assert_eq!(portable.checksum(), expected);
        }
        for method in [
            WriteMethod::Store,
            WriteMethod::Deflate,
            WriteMethod::DeflateFast,
            WriteMethod::DeflateBalancedLarge,
            WriteMethod::DeflateFastExperimental,
        ] {
            let (_dir, archive) = open(&make(method, &data));
            assert_eq!(archive.entries()[0].crc32, expected);
            let mut decoded = Vec::new();
            assert_eq!(
                archive
                    .copy_entry(EntryId(0), &mut decoded, &|_| true)
                    .unwrap(),
                data.len() as u64
            );
            assert_eq!(decoded, data);
        }
    }
}

#[test]
fn store_deflate_directory_unicode_empty_and_threaded_reads() {
    let a = vec![0x7f; 170_000];
    let b: Vec<u8> = (0..250_000).map(|n| ((n * 17) % 255) as u8).collect();
    let mut zip = ArchiveWriter::new(Vec::new());
    zip.add_directory("folder").unwrap();
    zip.add_entry(
        "folder/проверка.txt",
        WriteMethod::Deflate,
        &mut a.as_slice(),
        &|_| true,
    )
    .unwrap();
    zip.add_entry("folder/empty", WriteMethod::Store, &mut &b""[..], &|_| true)
        .unwrap();
    zip.add_entry("file.bin", WriteMethod::Store, &mut b.as_slice(), &|_| true)
        .unwrap();
    let (_dir, archive) = open(&zip.finish().unwrap());
    assert_eq!(archive.entries().len(), 4);
    assert_eq!(archive.entries()[0].raw_name, b"folder/");
    assert!(archive.entries()[0].is_dir);
    assert_eq!(
        archive.entries()[1].raw_name,
        "folder/проверка.txt".as_bytes()
    );
    assert_eq!(archive.entries()[1].method, 8);
    assert_eq!(archive.entries()[1].unix_mode.unwrap() & 0o170000, 0o100000);
    assert_eq!(archive.entries()[3].method, 0);
    assert!(archive.entries()[1].compressed_size < a.len() as u64);
    std::thread::scope(|scope| {
        for (id, expected) in [
            (EntryId(0), &b""[..]),
            (EntryId(1), a.as_slice()),
            (EntryId(2), &b""[..]),
            (EntryId(3), b.as_slice()),
        ] {
            let archive_ref = &archive;
            scope.spawn(move || {
                let mut bytes = Vec::new();
                assert_eq!(
                    archive_ref.copy_entry(id, &mut bytes, &|_| true).unwrap(),
                    expected.len() as u64
                );
                assert_eq!(bytes, expected);
            });
        }
    });
    assert!(matches!(
        archive.copy_entry(EntryId(99), &mut Vec::new(), &|_| true),
        Err(FormatError::UnknownEntry(_))
    ));
}

#[test]
fn raw_names_and_duplicate_ids_are_preserved() {
    let mut zip = ZipArchiveWriter::new(Vec::new());
    for bytes in [b"one".as_slice(), b"two".as_slice()] {
        let (mut entry, cfg) = zip
            .new_file(EntryPath::verbatim(&b"bad-\xff"[..]))
            .start()
            .unwrap();
        let mut w = cfg.wrap(&mut entry);
        w.write_all(bytes).unwrap();
        let (_, d) = w.finish().unwrap();
        entry.finish(d).unwrap();
    }
    let (_dir, archive) = open(&zip.finish().unwrap());
    assert_eq!(archive.entries()[0].raw_name, b"bad-\xff");
    assert_eq!(archive.entries()[1].raw_name, b"bad-\xff");
    assert_ne!(archive.entries()[0].id, archive.entries()[1].id);
    for (id, expected) in [(EntryId(0), b"one"), (EntryId(1), b"two")] {
        let mut out = Vec::new();
        archive.copy_entry(id, &mut out, &|_| true).unwrap();
        assert_eq!(out, expected);
    }
}

#[test]
fn preview_is_capped_and_never_claims_partial_crc() {
    let data = vec![0xce; 180_000];
    let (_dir, archive) = open(&make(WriteMethod::Deflate, &data));
    let preview = archive
        .preview_entry(EntryId(0), usize::MAX, &|_| true)
        .unwrap();
    assert_eq!(preview.bytes.len(), PREVIEW_MAX_BYTES);
    assert_eq!(preview.bytes, &data[..PREVIEW_MAX_BYTES]);
    assert!(!preview.verified);
    let preview = archive.preview_entry(EntryId(0), 0, &|_| true).unwrap();
    assert!(preview.bytes.is_empty());
    assert!(!preview.verified);
    let (_dir, archive) = open(&make(WriteMethod::Store, b"complete"));
    let preview = archive.preview_entry(EntryId(0), 8, &|_| true).unwrap();
    assert_eq!(preview.bytes, b"complete");
    assert!(preview.verified);
    assert!(matches!(
        archive.preview_entry(EntryId(0), 2, &|_| false),
        Err(FormatError::Cancelled)
    ));
}

#[test]
fn callback_cancels_before_write_and_global_budget_is_possible() {
    let bytes = make(WriteMethod::Deflate, &vec![0x31; 300_000]);
    let (_dir, archive) = open(&bytes);
    let mut out = Vec::new();
    let budget = AtomicU64::new(100_000);
    let control = |n| {
        let mut left = budget.load(Ordering::SeqCst);
        loop {
            let Some(next) = left.checked_sub(n) else {
                return false;
            };
            match budget.compare_exchange_weak(left, next, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return true,
                Err(actual) => left = actual,
            }
        }
    };
    assert!(matches!(
        archive.copy_entry(EntryId(0), &mut out, &control),
        Err(FormatError::Cancelled)
    ));
    assert!(!out.is_empty());
    assert!(out.len() <= 100_000);
    assert_eq!(100_000 - budget.load(Ordering::SeqCst), out.len() as u64);
}

#[cfg(not(windows))]
#[test]
fn source_mutation_detected_before_and_after_copy() {
    let bytes = make(WriteMethod::Store, &vec![3; 140_000]);
    let (dir, archive) = open(&bytes);
    let path = dir.path().join("data.zip");
    let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
    f.write_all(b"extra").unwrap();
    drop(f);
    assert!(matches!(
        archive.copy_entry(EntryId(0), &mut Vec::new(), &|_| true),
        Err(FormatError::SourceChangedDetailed(_))
    ));

    let (dir, archive) = open(&bytes);
    let path = dir.path().join("data.zip");
    let once = AtomicU64::new(0);
    let control = |_| {
        if once.fetch_add(1, Ordering::SeqCst) == 0 {
            fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(b"+")
                .unwrap();
        }
        true
    };
    assert!(matches!(
        archive.copy_entry(EntryId(0), &mut Vec::new(), &control),
        Err(FormatError::SourceChangedDetailed(_))
    ));
}

#[test]
fn corrupted_store_crc_and_contradictory_descriptor_are_errors() {
    let mut zip = make(WriteMethod::Store, b"abcdefg");
    let payload = 30
        + u16::from_le_bytes(zip[26..28].try_into().unwrap()) as usize
        + u16::from_le_bytes(zip[28..30].try_into().unwrap()) as usize;
    zip[payload + 1] ^= 0x80;
    let (_dir, archive) = open(&zip);
    assert!(matches!(
        archive.copy_entry(EntryId(0), &mut Vec::new(), &|_| true),
        Err(FormatError::CrcMismatch { .. })
    ));

    let mut zip = make(WriteMethod::Store, b"abcdefg");
    let dd = sig(&zip, b"PK\x07\x08");
    zip[dd + 4] ^= 0xff;
    let (_dir, archive) = open(&zip);
    assert!(matches!(
        archive.copy_entry(EntryId(0), &mut Vec::new(), &|_| true),
        Err(FormatError::InvalidArchive(_))
    ));
}

#[test]
fn truncated_and_trailing_deflate_rejected_even_when_crc_conceivably_matches() {
    let data = vec![42; 50_000];
    let zip = make(WriteMethod::Deflate, &data);
    let cd = sig(&zip, b"PK\x01\x02");
    let size = read32(&zip, cd + 20);
    assert!(size > 2);
    for adjusted in [size - 1, size + 1] {
        let mut bad = zip.clone();
        set32(&mut bad, cd + 20, adjusted);
        let (_dir, archive) = open(&bad);
        assert!(archive
            .copy_entry(EntryId(0), &mut Vec::new(), &|_| true)
            .is_err());
    }
    let mut bad = zip;
    set32(&mut bad, cd + 24, 2);
    let (_dir, archive) = open(&bad);
    let mut out = Vec::new();
    assert!(matches!(
        archive.copy_entry(EntryId(0), &mut out, &|_| true),
        Err(FormatError::SizeMismatch { .. })
    ));
    assert!(out.len() <= 2);
}

#[test]
fn unsupported_encrypted_split_and_local_header_mismatches() {
    let base = make(WriteMethod::Store, b"data");
    let cd = sig(&base, b"PK\x01\x02");
    let eocd = sig(&base, b"PK\x05\x06");
    let mut bad = base.clone();
    set16(&mut bad, cd + 10, CompressionMethod::BZIP2.as_u16());
    let (_dir, archive) = open(&bad);
    assert!(matches!(
        archive.copy_entry(EntryId(0), &mut Vec::new(), &|_| true),
        Err(FormatError::UnsupportedMethod(12))
    ));
    let mut bad = base.clone();
    let flags = u16::from_le_bytes(bad[cd + 8..cd + 10].try_into().unwrap());
    set16(&mut bad, cd + 8, flags | 1);
    let (_dir, archive) = open(&bad);
    assert!(archive.entries()[0].encrypted);
    assert!(matches!(
        archive.copy_entry(EntryId(0), &mut Vec::new(), &|_| true),
        Err(FormatError::Encrypted)
    ));
    let mut bad = base.clone();
    set16(&mut bad, eocd + 4, 1);
    assert!(matches!(
        open_error(&bad, OpenLimits::default()),
        FormatError::MultiDisk
    ));
    let mut bad = base.clone();
    set16(&mut bad, cd + 34, 1);
    assert!(matches!(
        open_error(&bad, OpenLimits::default()),
        FormatError::MultiDisk
    ));
    let mut bad = base.clone();
    bad[30] = b'X';
    let (_dir, archive) = open(&bad);
    assert!(matches!(
        archive.copy_entry(EntryId(0), &mut Vec::new(), &|_| true),
        Err(FormatError::InvalidArchive(_))
    ));
    let mut bad = base;
    set32(&mut bad, cd + 42, cd as u32);
    assert!(matches!(
        open_error(&bad, OpenLimits::default()),
        FormatError::InvalidArchive(_)
    ));
}

#[test]
fn metadata_limits_validate_count_directory_and_truncation() {
    let zip = make(WriteMethod::Store, b"data");
    let eocd = sig(&zip, b"PK\x05\x06");
    let central_size = read32(&zip, eocd + 12) as u64;
    let (_dir, archive) = open(&zip);
    assert_eq!(archive.entries().len(), 1);
    assert!(matches!(
        open_error(
            &zip,
            OpenLimits {
                max_entries: 0,
                max_central_directory_bytes: central_size
            }
        ),
        FormatError::LimitExceeded(_)
    ));
    assert!(matches!(
        open_error(
            &zip,
            OpenLimits {
                max_entries: 1,
                max_central_directory_bytes: central_size - 1
            }
        ),
        FormatError::LimitExceeded(_)
    ));
    for cut in [0, 3, zip.len() - 1] {
        assert!(matches!(
            open_error(&zip[..cut], OpenLimits::default()),
            FormatError::Zip(_) | FormatError::InvalidArchive(_) | FormatError::Io(_)
        ));
    }
    let mut bad = zip.clone();
    set16(&mut bad, eocd + 8, 2);
    set16(&mut bad, eocd + 10, 2);
    assert!(matches!(
        open_error(&bad, OpenLimits::default()),
        FormatError::InvalidArchive(_)
    ));
    let mut bad = zip;
    set32(&mut bad, eocd + 12, central_size as u32 + 1);
    assert!(matches!(
        open_error(&bad, OpenLimits::default()),
        FormatError::InvalidArchive(_) | FormatError::Zip(_)
    ));
}

#[test]
fn writer_rejects_unsafe_names_and_poisoned_output() {
    for name in [
        "", "/", "../x", "./x", "a//b", "a/b/", "a\\b", "C:x", "NUL.txt", "x/COM1", "hello.",
        "foo ", "\0",
    ] {
        let mut writer = ArchiveWriter::new(Vec::new());
        assert!(
            matches!(
                writer.add_entry(name, WriteMethod::Store, &mut &b""[..], &|_| true),
                Err(FormatError::InvalidName)
            ),
            "{name:?}"
        );
        assert!(matches!(writer.finish(), Err(FormatError::WriterFailed)));
    }
    let mut writer = ArchiveWriter::new(Vec::new());
    writer.add_directory("folder/").unwrap();
    assert!(matches!(
        writer.add_entry("folder", WriteMethod::Store, &mut &b"data"[..], &|_| true),
        Err(FormatError::DuplicateName)
    ));
    assert!(matches!(writer.finish(), Err(FormatError::WriterFailed)));
    let mut writer = ArchiveWriter::new(Vec::new());
    assert!(matches!(
        writer.add_entry("file", WriteMethod::Deflate, &mut &b"data"[..], &|_| false),
        Err(FormatError::Cancelled)
    ));
    assert!(matches!(writer.finish(), Err(FormatError::WriterFailed)));
}

#[test]
fn zip64_entry_count_boundaries() {
    for n in [65_535usize, 65_536] {
        let mut writer = ArchiveWriter::new(Vec::new());
        for index in 0..n {
            writer.add_directory(&format!("d{index:06}")).unwrap();
        }
        let zip = writer.finish().unwrap();
        assert!(zip.windows(4).any(|w| w == b"PK\x06\x06"));
        let (_dir, archive) = open(&zip);
        assert_eq!(archive.entries().len(), n);
        assert_eq!(archive.entries()[n - 1].id, EntryId((n - 1) as u64));
        assert!(archive.entries()[n - 1].is_dir);
    }
}

// A real sparse archive with a local header past 4 GiB. All physical output is
// a few headers/payload bytes on filesystems supporting sparse files. Windows
// sparse creation needs a platform FSCTL; skip the fixture there rather than
// allocating 4 GiB unexpectedly. Other ZIP64 count tests run on every OS.
#[cfg(unix)]
#[test]
fn zip64_sparse_local_offset_past_4gib() {
    use std::io::{Seek, SeekFrom};
    let dir = tempdir().unwrap();
    let path = dir.path().join("sparse.zip");
    let mut file = fs::File::create(&path).unwrap();
    let offset = u64::from(u32::MAX) + 256;
    file.seek(SeekFrom::Start(offset)).unwrap();
    let normal = make(WriteMethod::Store, b"hello");
    let cd_index = sig(&normal, b"PK\x01\x02");
    let eocd_index = sig(&normal, b"PK\x05\x06");
    file.write_all(&normal[..cd_index]).unwrap();
    let cd_offset = offset + cd_index as u64;
    let mut cd = normal[cd_index..eocd_index].to_vec();
    let names_len = u16::from_le_bytes(cd[28..30].try_into().unwrap()) as usize;
    let extra_len = u16::from_le_bytes(cd[30..32].try_into().unwrap()) as usize;
    set32(&mut cd, 42, u32::MAX);
    set16(&mut cd, 30, (extra_len + 12) as u16);
    let mut field = Vec::new();
    field.extend_from_slice(&1u16.to_le_bytes());
    field.extend_from_slice(&8u16.to_le_bytes());
    field.extend_from_slice(&offset.to_le_bytes());
    let extra_end = 46 + names_len + extra_len;
    cd.splice(extra_end..extra_end, field);
    file.write_all(&cd).unwrap();
    let zip64 = cd_offset + cd.len() as u64;
    file.write_all(b"PK\x06\x06").unwrap();
    file.write_all(&44u64.to_le_bytes()).unwrap();
    file.write_all(&45u16.to_le_bytes()).unwrap();
    file.write_all(&45u16.to_le_bytes()).unwrap();
    file.write_all(&0u32.to_le_bytes()).unwrap();
    file.write_all(&0u32.to_le_bytes()).unwrap();
    file.write_all(&1u64.to_le_bytes()).unwrap();
    file.write_all(&1u64.to_le_bytes()).unwrap();
    file.write_all(&(cd.len() as u64).to_le_bytes()).unwrap();
    file.write_all(&cd_offset.to_le_bytes()).unwrap();
    file.write_all(b"PK\x06\x07").unwrap();
    file.write_all(&0u32.to_le_bytes()).unwrap();
    file.write_all(&zip64.to_le_bytes()).unwrap();
    file.write_all(&1u32.to_le_bytes()).unwrap();
    let mut eocd = normal[eocd_index..].to_vec();
    set32(&mut eocd, 12, cd.len() as u32);
    set32(&mut eocd, 16, u32::MAX);
    file.write_all(&eocd).unwrap();
    drop(file);
    let archive = Archive::open(path, OpenLimits::default()).unwrap();
    assert_eq!(archive.entries().len(), 1);
    let mut data = Vec::new();
    archive
        .copy_entry(EntryId(0), &mut data, &|_| true)
        .unwrap();
    assert_eq!(data, b"hello");
}

#[test]
fn synthetic_mutations_no_panics_or_output_overrun() {
    let base = make(WriteMethod::Deflate, &vec![12; 512]);
    let dir = tempdir().unwrap();
    let file = dir.path().join("fuzz.zip");
    let mut rng = 0x5b97b827u32;
    // Deterministic smoke fuzz for malformed headers and compressed bytes.
    for i in 0..256usize {
        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
        let mut current = base.clone();
        let pos = rng as usize % current.len();
        current[pos] ^= (rng >> 16) as u8;
        if i % 7 == 0 {
            current.truncate(pos);
        }
        fs::write(&file, current).unwrap();
        if let Ok(archive) = Archive::open(
            &file,
            OpenLimits {
                max_entries: 100,
                max_central_directory_bytes: 4096,
            },
        ) {
            for entry in archive.entries() {
                let mut target = Vec::new();
                let result = archive.copy_entry(entry.id, &mut target, &|n| n <= 64 * 1024);
                assert!(target.len() as u64 <= entry.uncompressed_size);
                if result.is_ok() {
                    assert_eq!(target.len() as u64, entry.uncompressed_size);
                    assert_eq!(rawzip::crc32(&target), entry.crc32);
                }
            }
        }
    }
}

#[test]
fn overlapping_or_reordered_local_records() {
    let mut writer = ArchiveWriter::new(Vec::new());
    writer
        .add_entry("a", WriteMethod::Store, &mut &b"123"[..], &|_| true)
        .unwrap();
    writer
        .add_entry("b", WriteMethod::Store, &mut &b"456"[..], &|_| true)
        .unwrap();
    let zip = writer.finish().unwrap();
    let cd1 = zip.windows(4).position(|s| s == b"PK\x01\x02").unwrap();
    let cd2 = sig(&zip, b"PK\x01\x02");
    let end = sig(&zip, b"PK\x05\x06");
    let mut aliased = zip.clone();
    set32(&mut aliased, cd2 + 42, read32(&zip, cd1 + 42));
    assert!(matches!(
        open_error(&aliased, OpenLimits::default()),
        FormatError::InvalidArchive(_)
    ));
    let mut overlapping = zip.clone();
    set32(&mut overlapping, cd1 + 20, 1000);
    set32(&mut overlapping, cd1 + 24, 1000);
    assert!(matches!(
        open_error(&overlapping, OpenLimits::default()),
        FormatError::InvalidArchive(_)
    ));
    let mut reordered = zip[..cd1].to_vec();
    reordered.extend_from_slice(&zip[cd2..end]);
    reordered.extend_from_slice(&zip[cd1..cd2]);
    reordered.extend_from_slice(&zip[end..]);
    let (_dir, archive) = open(&reordered);
    let mut a = Vec::new();
    archive.copy_entry(EntryId(0), &mut a, &|_| true).unwrap();
    assert_eq!(a, b"456");
}

#[test]
#[ignore = "streams more than 4 GiB; run explicitly in optimized profile"]
fn real_zip64_stream_over_4gib() {
    use std::io::Read;
    let dir = tempdir().unwrap();
    let path = dir.path().join("over-4g.zip");
    let writer_file = fs::File::create(&path).unwrap();
    let length = u64::from(u32::MAX) + 1025;
    let mut input = std::io::repeat(0).take(length);
    let mut writer = ArchiveWriter::new(writer_file);
    let start = std::time::Instant::now();
    assert_eq!(
        writer
            .add_entry("large.bin", WriteMethod::Deflate, &mut input, &|_| true)
            .unwrap(),
        length
    );
    writer.finish().unwrap().sync_all().unwrap();
    eprintln!(
        "ZIP64: wrote {length} uncompressed bytes to {} bytes in {:?}",
        fs::metadata(&path).unwrap().len(),
        start.elapsed()
    );
    let archive = Archive::open(&path, OpenLimits::default()).unwrap();
    assert_eq!(archive.entries()[0].uncompressed_size, length);
    let start = std::time::Instant::now();
    assert_eq!(
        archive
            .copy_entry(EntryId(0), &mut std::io::sink(), &|_| true)
            .unwrap(),
        length
    );
    eprintln!(
        "ZIP64: streamed and verified {length} bytes in {:?}",
        start.elapsed()
    );
    if std::env::var_os("QUARK_TEST_SYSTEM_UNZIP").is_some() {
        let start = std::time::Instant::now();
        let status = std::process::Command::new("unzip")
            .arg("-tq")
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success(), "system unzip rejected archive");
        eprintln!(
            "ZIP64: system unzip accepted archive in {:?}",
            start.elapsed()
        );
    }
}

#[test]
fn empty_and_zero_output_streams_can_be_cancelled() {
    let (_dir, archive) = open(&make(WriteMethod::Store, b""));
    assert!(matches!(
        archive.copy_entry(EntryId(0), &mut Vec::new(), &|_| false),
        Err(FormatError::Cancelled)
    ));

    // Many encoded empty blocks consume significant compressed input but do
    // not emit bytes. Cancellation must be polled even without output.
    let mut zip = ZipArchiveWriter::new(Vec::new());
    let (mut entry, config) = zip
        .new_file("empty")
        .compression_method(CompressionMethod::DEFLATE)
        .start()
        .unwrap();
    for _ in 0..50_000 {
        entry.write_all(&[0, 0, 0, 255, 255]).unwrap();
    }
    entry.write_all(&[1, 0, 0, 255, 255]).unwrap();
    let (_, descriptor) = config.wrap(std::io::sink()).finish().unwrap();
    entry.finish(descriptor).unwrap();
    let (_dir, archive) = open(&zip.finish().unwrap());
    let polls = AtomicU64::new(0);
    let control = |n| {
        assert_eq!(n, 0);
        polls.fetch_add(1, Ordering::SeqCst) < 3
    };
    assert!(matches!(
        archive.copy_entry(EntryId(0), &mut Vec::new(), &control),
        Err(FormatError::Cancelled)
    ));
    assert_eq!(
        archive
            .copy_entry(EntryId(0), &mut Vec::new(), &|_| true)
            .unwrap(),
        0
    );
}

#[test]
fn writer_rejects_portable_path_collisions_and_invalid_components() {
    for name in ["a?", "a*", "a<", "a>", "a|", "a\"b", "CON .txt"] {
        let mut writer = ArchiveWriter::new(Vec::new());
        assert!(
            matches!(
                writer.add_entry(name, WriteMethod::Store, &mut &b""[..], &|_| true),
                Err(FormatError::InvalidName)
            ),
            "{name}"
        );
    }
    for (first, second) in [
        ("a", "A"),
        ("a", "a/b"),
        ("a/b", "a"),
        ("a/b", "A/c"),
        ("café", "cafe\u{301}"),
    ] {
        let mut writer = ArchiveWriter::new(Vec::new());
        writer
            .add_entry(first, WriteMethod::Store, &mut &b""[..], &|_| true)
            .unwrap();
        assert!(
            matches!(
                writer.add_entry(second, WriteMethod::Store, &mut &b""[..], &|_| true),
                Err(FormatError::DuplicateName)
            ),
            "{first:?} {second:?}"
        );
    }
    let mut writer = ArchiveWriter::new(Vec::new());
    writer
        .add_entry("a/b", WriteMethod::Store, &mut &b"data"[..], &|_| true)
        .unwrap();
    writer.add_directory("a").unwrap(); // promote an implicit folder.
    let (_dir, archive) = open(&writer.finish().unwrap());
    assert_eq!(archive.entries().len(), 2);
}

#[cfg(windows)]
#[test]
fn windows_source_handle_denies_write_delete_rename() {
    let bytes = make(WriteMethod::Store, b"data");
    let (dir, archive) = open(&bytes);
    let source = dir.path().join("data.zip");
    assert!(fs::OpenOptions::new().write(true).open(&source).is_err());
    assert!(fs::rename(&source, dir.path().join("renamed.zip")).is_err());
    assert!(fs::remove_file(&source).is_err());
    archive.ensure_source_unchanged().unwrap();
    assert_eq!(
        archive.source_file().metadata().unwrap().len(),
        bytes.len() as u64
    );
    let mut out = Vec::new();
    archive.copy_entry(EntryId(0), &mut out, &|_| true).unwrap();
    assert_eq!(out, b"data");
}

#[cfg(unix)]
#[test]
fn unix_path_replacement_detected_against_held_source() {
    let bytes = make(WriteMethod::Store, b"data");
    let (dir, archive) = open(&bytes);
    let source = dir.path().join("data.zip");
    assert_eq!(
        archive.source_file().metadata().unwrap().len(),
        bytes.len() as u64
    );
    fs::rename(&source, dir.path().join("old.zip")).unwrap();
    fs::write(&source, bytes).unwrap();
    assert!(matches!(
        archive.ensure_source_unchanged(),
        Err(FormatError::SourceChangedDetailed(_))
    ));
    assert!(matches!(
        archive.copy_entry(EntryId(0), &mut Vec::new(), &|_| true),
        Err(FormatError::SourceChangedDetailed(_))
    ));
}

#[test]
fn reads_independent_seekable_zip_without_data_descriptors() {
    let (_dir, archive) = open(include_bytes!("fixtures/seekable.zip"));
    assert_eq!(archive.entries().len(), 4);
    let expected = [
        b"".to_vec(),
        b"plain file".to_vec(),
        b"compress this line\n".repeat(512),
        b"".to_vec(),
    ];
    for (entry, expected) in archive.entries().iter().zip(expected) {
        let mut data = Vec::new();
        archive.copy_entry(entry.id, &mut data, &|_| true).unwrap();
        assert_eq!(data, expected);
    }
    assert_eq!(archive.entries()[2].raw_name, "folder/café.txt".as_bytes());
}

#[test]
fn cancellation_during_central_directory_open() {
    let mut writer = ArchiveWriter::new(Vec::new());
    for index in 0..32 {
        writer.add_directory(&format!("dir{index}")).unwrap();
    }
    let dir = tempdir().unwrap();
    let path = dir.path().join("open-cancel.zip");
    fs::write(&path, writer.finish().unwrap()).unwrap();
    // A false predicate can stop before path/metadata access.
    assert!(matches!(
        Archive::open_with_control(
            dir.path().join("missing.zip"),
            OpenLimits::default(),
            &|| false
        ),
        Err(FormatError::Cancelled)
    ));
    let polls = AtomicU64::new(0);
    assert!(matches!(
        Archive::open_with_control(&path, OpenLimits::default(), &|| polls
            .fetch_add(1, Ordering::SeqCst)
            < 8),
        Err(FormatError::Cancelled)
    ));
    // Cancellation does not change the source or poison a subsequent open.
    let archive = Archive::open(&path, OpenLimits::default()).unwrap();
    assert_eq!(archive.entries().len(), 32);
}

#[test]
fn varied_small_and_chunk_boundary_entries_roundtrip_in_both_methods() {
    let sizes = [0, 1, 63, 4096, 65_535, 65_536, 65_537];
    let mut writer = ArchiveWriter::new(Vec::new());
    let mut expected = Vec::new();
    for method in [WriteMethod::Store, WriteMethod::Deflate] {
        for size in sizes {
            let data: Vec<u8> = (0..size).map(|n| ((n * 31 + size) % 251) as u8).collect();
            let name = format!("entry-{}.bin", expected.len());
            assert_eq!(
                writer
                    .add_entry(&name, method, &mut data.as_slice(), &|_| true)
                    .unwrap(),
                size as u64
            );
            expected.push(data);
        }
    }
    let (_directory, archive) = open(&writer.finish().unwrap());
    assert_eq!(archive.entries().len(), expected.len());
    for (i, bytes) in expected.iter().enumerate() {
        let mut decoded = Vec::new();
        assert_eq!(
            archive
                .copy_entry(EntryId(i as u64), &mut decoded, &|_| true)
                .unwrap(),
            bytes.len() as u64
        );
        assert_eq!(&decoded, bytes);
    }
}

#[test]
fn balanced_selection_uses_recorded_length_only() {
    use WriteMethod::*;
    for size in [0, 65_535, 65_536] {
        assert_eq!(Deflate.for_source_size(size), Deflate);
        assert_eq!(DeflateFastExperimental.for_source_size(size), DeflateFast);
    }
    for size in [65_537, 128 * 1024, 4 * 1024 * 1024 * 1024] {
        let expected = if cfg!(feature = "experimental-zlib-writer") {
            Deflate
        } else {
            DeflateBalancedLarge
        };
        assert_eq!(Deflate.for_source_size(size), expected);
        assert_eq!(Store.for_source_size(size), Store);
        assert_eq!(DeflateFast.for_source_size(size), DeflateFast);
        assert_eq!(
            DeflateFastExperimental.for_source_size(size),
            DeflateFastExperimental
        );
    }
}

#[test]
fn large_sirocco_entries_accept_ordinary_fragmented_reads() {
    struct Fragmented<'a>(&'a [u8]);
    impl std::io::Read for Fragmented<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(1).min(self.0.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    let data: Vec<_> = (0..70_001).map(|n| (n % 251) as u8).collect();
    for method in [
        WriteMethod::DeflateBalancedLarge,
        WriteMethod::DeflateFastExperimental,
    ] {
        let mut writer = ArchiveWriter::new(Vec::new());
        assert_eq!(
            writer
                .add_entry("file.bin", method, &mut Fragmented(&data), &|_| true)
                .unwrap(),
            data.len() as u64
        );
        let (_temp, archive) = open(&writer.finish().unwrap());
        let mut bytes = Vec::new();
        assert_eq!(
            archive
                .copy_entry(EntryId(0), &mut bytes, &|_| true)
                .unwrap(),
            data.len() as u64
        );
        assert_eq!(bytes, data);
    }
}

#[cfg(not(windows))]
#[test]
fn missing_named_source_never_reuses_held_bytes() {
    let bytes = make(WriteMethod::Store, b"ordinary");
    let (dir, archive) = open(&bytes);
    let path = dir.path().join("data.zip");
    fs::rename(&path, dir.path().join("previous.zip")).unwrap();
    assert!(matches!(
        archive.ensure_source_unchanged(),
        Err(FormatError::SourceChangedDetailed(
            quark_formats::SourceFailure::NamedMetadataUnavailable
        ))
    ));
    let mut output = Vec::new();
    assert!(archive
        .copy_entry(EntryId(0), &mut output, &|_| true)
        .is_err());
    assert!(output.is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn metadata_only_change_fails_closed_and_fresh_open_verifies() {
    use std::os::unix::fs::MetadataExt;
    let bytes = make(WriteMethod::Store, b"ordinary");
    let (dir, archive) = open(&bytes);
    let path = dir.path().join("data.zip");
    let before = fs::metadata(&path).unwrap();
    assert!(std::process::Command::new("/usr/bin/xattr")
        .args(["-w", "com.quark.qa.freshness", "1"])
        .arg(&path)
        .status()
        .unwrap()
        .success());
    let after = fs::metadata(&path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(
        (before.dev(), before.ino(), before.len()),
        (after.dev(), after.ino(), after.len())
    );
    assert_ne!(
        (before.ctime(), before.ctime_nsec()),
        (after.ctime(), after.ctime_nsec()),
        "fixture did not observe ctime change; physical test inconclusive"
    );
    assert_eq!(before.modified().ok(), after.modified().ok());
    assert_eq!(before.created().ok(), after.created().ok());
    assert!(matches!(
        archive.ensure_source_unchanged(),
        Err(FormatError::SourceChangedDetailed(
            quark_formats::SourceFailure::HeldStampDifferent(quark_formats::StampDifference {
                length: false,
                modified: false,
                created: false,
                identity: false,
                change_time: true,
                raw_windows_times: false
            })
        ))
    ));
    let fresh = Archive::open(path, OpenLimits::default()).unwrap();
    let mut output = Vec::new();
    fresh
        .copy_entry(EntryId(0), &mut output, &|_| true)
        .unwrap();
    assert_eq!(output, b"ordinary");
}

#[cfg(not(windows))]
#[test]
fn same_length_archive_rewrite_requires_new_session() {
    let first = make(WriteMethod::Store, b"ordinary");
    let second = make(WriteMethod::Store, b"modified");
    assert_eq!(first.len(), second.len());
    let (dir, archive) = open(&first);
    let path = dir.path().join("data.zip");
    fs::write(&path, second).unwrap();
    assert!(matches!(
        archive.ensure_source_unchanged(),
        Err(FormatError::SourceChangedDetailed(_))
    ));
    let fresh = Archive::open(path, OpenLimits::default()).unwrap();
    let mut output = Vec::new();
    fresh
        .copy_entry(EntryId(0), &mut output, &|_| true)
        .unwrap();
    assert_eq!(output, b"modified");
}

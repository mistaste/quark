//! Explicit single-stream and bounded compound TAR CLI routes.
//! All filesystem work belongs to the accepted application services.
use super::{ids, path, text_stdout, write_decimal_field, write_name};
use quark_app::{
    compound_tar_session::{create_compound_tar, CompoundTarSession},
    extraction_durability_notice,
    stream_session::{create_stream, StreamFormat, StreamIntegrity, StreamSession},
    Control, ExtractionDurability,
};
use quark_formats::compound_tar::{CompoundFormat, CompoundIntegrity, MAX_DECODED_TAR};
use std::{
    ffi::OsString,
    io::{self, Write},
    path::PathBuf,
};

pub(super) const HELP: &str = "Single-stream commands (one regular file; no embedded paths):\n\
  quark gzip-list <archive.gz>\n\
  quark gzip-verify <archive.gz>\n\
  quark gzip-extract <archive.gz> <new-file>\n\
  quark gzip-create <new-archive.gz> <input-file>\n\
  quark zstd-list <archive.zst>\n\
  quark zstd-verify <archive.zst>\n\
  quark zstd-extract <archive.zst> <new-file>\n\
  quark zstd-create <new-archive.zst> <input-file>\n\
Compound TAR commands (same suffix operations for tar-gzip and tar-zstd):\n\
  quark tar-gzip-list <archive.tar.gz>\n\
  quark tar-gzip-verify <archive.tar.gz> [entry-id ...]\n\
  quark tar-gzip-preview <archive.tar.gz> <entry-id>\n\
  quark tar-gzip-extract <archive.tar.gz> <new-directory> [entry-id ...]\n\
  quark tar-gzip-create <new-archive.tar.gz> <input> [input ...]\n\
  quark tar-gzip-create-pax <new-archive.tar.gz> <input> [input ...]\n\
  quark tar-zstd-list <archive.tar.zst>\n\
  quark tar-zstd-verify <archive.tar.zst> [entry-id ...]\n\
  quark tar-zstd-preview <archive.tar.zst> <entry-id>\n\
  quark tar-zstd-extract <archive.tar.zst> <new-directory> [entry-id ...]\n\
  quark tar-zstd-create <new-archive.tar.zst> <input> [input ...]\n\
  quark tar-zstd-create-pax <new-archive.tar.zst> <input> [input ...]\n\
GZIP supports one complete member; Zstandard supports one complete ordinary frame. Unsupported concatenation/dictionaries/trailing data are refused.\n\
Single-stream listing probes the header only: logical size is unknown until complete decoding. Zstandard frame checksum is verified only if present.\n\
Compound TAR is limited to 128 MiB of decoded TAR including headers and padding. Opening validates the entire compressed stream and TAR structure; TAR payloads have no per-file checksum. Compound and single-file extraction use strict synchronization and never overwrite.\n\
Zstandard commands require the zstd-streams Cargo feature. Existing ZIP and plain TAR commands are unchanged.\n";

#[derive(Debug, PartialEq)]
pub(super) enum CompressedCommand {
    StreamList(StreamFormat, PathBuf),
    StreamVerify(StreamFormat, PathBuf),
    StreamExtract(StreamFormat, PathBuf, PathBuf),
    StreamCreate(StreamFormat, PathBuf, PathBuf),
    CompoundList(CompoundFormat, PathBuf),
    CompoundVerify(CompoundFormat, PathBuf, Option<Vec<u64>>),
    CompoundPreview(CompoundFormat, PathBuf, u64),
    CompoundExtract(CompoundFormat, PathBuf, PathBuf, Option<Vec<u64>>),
    CompoundCreate(CompoundFormat, PathBuf, Vec<PathBuf>, bool),
}

pub(super) fn parse(args: &[OsString], command: &str) -> Option<Result<CompressedCommand, String>> {
    // Prefix order makes the two supported families disjoint. Paths are
    // literal positional OS strings, never interpreted as switches or URLs.
    let compound = command
        .strip_prefix("tar-gzip-")
        .map(|op| (CompoundFormat::TarGzip, op))
        .or_else(|| {
            command
                .strip_prefix("tar-zstd-")
                .map(|op| (CompoundFormat::TarZstd, op))
        });
    let invalid = || "Invalid compressed archive command or arguments. Run quark help.".to_owned();
    if let Some((format, op)) = compound {
        return Some((|| {
            Ok(match op {
                "list" if args.len() == 2 => {
                    CompressedCommand::CompoundList(format, path(&args[1]))
                }
                "verify" if args.len() >= 2 => {
                    CompressedCommand::CompoundVerify(format, path(&args[1]), ids(&args[2..])?)
                }
                "preview" if args.len() == 3 => CompressedCommand::CompoundPreview(
                    format,
                    path(&args[1]),
                    ids(&args[2..])?.ok_or("Missing entry ID")?[0],
                ),
                "extract" if args.len() >= 3 => CompressedCommand::CompoundExtract(
                    format,
                    path(&args[1]),
                    path(&args[2]),
                    ids(&args[3..])?,
                ),
                "create" | "create-pax" if args.len() >= 3 => CompressedCommand::CompoundCreate(
                    format,
                    path(&args[1]),
                    args[2..].iter().map(path).collect(),
                    op == "create-pax",
                ),
                _ => return Err(invalid()),
            })
        })());
    }
    let stream = command
        .strip_prefix("gzip-")
        .map(|op| (StreamFormat::Gzip, op))
        .or_else(|| {
            command
                .strip_prefix("zstd-")
                .map(|op| (StreamFormat::Zstd, op))
        })?;
    let (format, op) = stream;
    Some(Ok(match op {
        "list" if args.len() == 2 => CompressedCommand::StreamList(format, path(&args[1])),
        "verify" if args.len() == 2 => CompressedCommand::StreamVerify(format, path(&args[1])),
        "extract" if args.len() == 3 => {
            CompressedCommand::StreamExtract(format, path(&args[1]), path(&args[2]))
        }
        "create" if args.len() == 3 => {
            CompressedCommand::StreamCreate(format, path(&args[1]), path(&args[2]))
        }
        _ => return Some(Err(invalid())),
    }))
}

fn stream_integrity(status: StreamIntegrity) -> &'static str {
    match status {
        StreamIntegrity::GzipChecksumAndSizeVerified => {
            "GZIP CRC32 and ISIZE (modulo 2^32) verified"
        }
        StreamIntegrity::ZstdFrameChecksumVerified => {
            "Complete Zstandard frame; frame checksum verified"
        }
        StreamIntegrity::ZstdCompleteFrameNoChecksum => {
            "Complete Zstandard frame; no frame checksum present"
        }
    }
}
fn compound_integrity(status: CompoundIntegrity) -> &'static str {
    match status{
        CompoundIntegrity::GzipCrcAndSize=>"Outer GZIP CRC32 and ISIZE (modulo 2^32) verified; TAR has no per-file checksum",
        CompoundIntegrity::ZstdFrameChecksum=>"Complete outer Zstandard frame; frame checksum verified; TAR has no per-file checksum",
        CompoundIntegrity::ZstdFrameNoChecksum=>"Complete outer Zstandard frame; no frame checksum present; TAR has no per-file checksum",
    }
}
fn write_optional_list_line(
    out: &mut dyn Write,
    id: u64,
    size: Option<u64>,
    compressed: Option<u64>,
    name: &[u8],
) -> io::Result<()> {
    let mut digits = itoa::Buffer::new();
    write_decimal_field(out, &mut digits, id)?;
    for value in [size, compressed] {
        match value {
            Some(n) => write_decimal_field(out, &mut digits, n)?,
            None => out.write_all(b"?\t")?,
        }
    }
    write_name(out, name)?;
    out.write_all(b"\n")
}
fn write_hex(data: &[u8], out: &mut dyn Write, control: &Control) -> io::Result<()> {
    for chunk in data.chunks(16) {
        if control.cancelled() {
            return Err(io::Error::other("Operation cancelled"));
        }
        for byte in chunk {
            write!(out, "{byte:02x} ")?;
        }
        writeln!(out)?;
    }
    Ok(())
}
fn report_created(done: quark_app::CreateResult) {
    println!(
        "Created {} entries from {} bytes at {}",
        done.entries,
        done.source_bytes,
        done.destination.display()
    );
    if let Some(warning) = done.cleanup_warning {
        eprintln!("{warning}");
    }
}
fn check_stream(format: StreamFormat) -> Result<(), Box<dyn std::error::Error>> {
    if format.is_available() {
        Ok(())
    } else {
        Err("Zstandard support is not enabled; build quark-cli with --features zstd-streams".into())
    }
}
fn check_compound(format: CompoundFormat) -> Result<(), Box<dyn std::error::Error>> {
    if format.available() {
        Ok(())
    } else {
        Err("Zstandard compound TAR support is not enabled; build quark-cli with --features zstd-streams".into())
    }
}
pub(super) fn run(
    command: CompressedCommand,
    control: &Control,
) -> Result<(), Box<dyn std::error::Error>> {
    use CompressedCommand::*;
    match command {
        StreamList(format, source) => {
            check_stream(format)?;
            let session = StreamSession::open(&source, format, control)?;
            let entry = session.entry();
            if control.cancelled() {
                return Err("Operation cancelled".into());
            }
            text_stdout(|out| {
                Ok(write_optional_list_line(
                    out,
                    entry.id,
                    entry.logical_size,
                    Some(entry.compressed_size),
                    &entry.raw_name,
                )?)
            })?;
            eprintln!("Header probe only; decoded size unknown until complete verification; payload checksum not verified. Compressed size is the container length.");
        }
        StreamVerify(format, source) => {
            check_stream(format)?;
            let done = StreamSession::open(&source, format, control)?.verify(control)?;
            println!(
                "Decoded {} bytes; {}",
                done.bytes,
                stream_integrity(done.integrity)
            );
        }
        StreamExtract(format, source, destination) => {
            check_stream(format)?;
            let done = StreamSession::open(&source, format, control)?.extract_file(
                0,
                &destination,
                control,
            )?;
            println!(
                "Extracted {} bytes to {}",
                done.publication.bytes,
                done.publication.destination.display()
            );
            eprintln!("{}; existing strict single-file synchronization (not a complete crash-recovery guarantee).",stream_integrity(done.integrity));
            if let Some(warning) = done.publication.cleanup_warning {
                eprintln!("{warning}");
            }
        }
        StreamCreate(format, destination, input) => {
            check_stream(format)?;
            report_created(create_stream(&input, &destination, format, control)?);
        }
        CompoundList(format, source) => {
            check_compound(format)?;
            let session = CompoundTarSession::open(&source, format, control)?;
            let integrity = session.integrity()?;
            text_stdout(|out| {
                // An immediate callback retains the original source check on
                // both sides. The nested IO result preserves stdout failures.
                session.with_entries(|entries| {
                    Ok((|| -> io::Result<()> {
                        for entry in entries {
                            if control.cancelled() {
                                return Err(io::Error::other("Operation cancelled"));
                            }
                            write_optional_list_line(
                                out,
                                entry.id.0,
                                Some(entry.size),
                                None,
                                &entry.raw_name,
                            )?;
                        }
                        Ok(())
                    })())
                })??;
                Ok(())
            })?;
            eprintln!("{}; whole container decoded and TAR structure checked; per-member compressed size unavailable.",compound_integrity(integrity));
        }
        CompoundVerify(format, source, selected) => {
            check_compound(format)?;
            let session = CompoundTarSession::open(&source, format, control)?;
            let integrity = session.integrity()?;
            let count = session.verify_structure(selected.as_deref(), control)?;
            println!(
                "Read {count} files; TAR structure checked; {}",
                compound_integrity(integrity)
            );
        }
        CompoundPreview(format, source, id) => {
            check_compound(format)?;
            let session = CompoundTarSession::open(&source, format, control)?;
            let integrity = session.integrity()?;
            let data = session.preview(id, quark_formats::PREVIEW_MAX_BYTES, control)?;
            text_stdout(|out| Ok(write_hex(&data, out, control)?))?;
            eprintln!(
                "{} preview bytes (bounded prefix); {}; no per-file integrity claim.",
                data.len(),
                compound_integrity(integrity)
            );
        }
        CompoundExtract(format, source, destination, selected) => {
            check_compound(format)?;
            let session = CompoundTarSession::open(&source, format, control)?;
            let integrity = session.integrity()?;
            let done = session.extract(
                selected.as_deref(),
                &destination,
                control,
                ExtractionDurability::SyncEachFile,
            )?;
            println!(
                "Extracted {} files, {} bytes to {}",
                done.files,
                done.bytes,
                done.destination.display()
            );
            eprintln!(
                "{}; {}",
                compound_integrity(integrity),
                extraction_durability_notice(done.durability)
            );
        }
        CompoundCreate(format, destination, inputs, pax) => {
            check_compound(format)?;
            eprintln!(
                "Compound TAR decoded stream limit: {} bytes, including TAR metadata and padding.",
                MAX_DECODED_TAR
            );
            report_created(create_compound_tar(
                &inputs,
                &destination,
                format,
                pax,
                control,
            )?);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cmd(args: &[&str]) -> Result<CompressedCommand, String> {
        let values = args.iter().map(OsString::from).collect::<Vec<_>>();
        parse(&values, args[0]).expect("explicit compressed command prefix")
    }
    #[test]
    fn compressed_commands_preserve_literal_paths_and_arity() {
        assert_eq!(
            cmd(&["gzip-extract", "a b.gz", "--new file"]),
            Ok(CompressedCommand::StreamExtract(
                StreamFormat::Gzip,
                "a b.gz".into(),
                "--new file".into()
            ))
        );
        assert_eq!(
            cmd(&["zstd-create", "new.zst", "a b"]),
            Ok(CompressedCommand::StreamCreate(
                StreamFormat::Zstd,
                "new.zst".into(),
                "a b".into()
            ))
        );
        assert_eq!(
            cmd(&["tar-gzip-verify", "a.tar.gz", "4", "9"]),
            Ok(CompressedCommand::CompoundVerify(
                CompoundFormat::TarGzip,
                "a.tar.gz".into(),
                Some(vec![4, 9])
            ))
        );
        assert_eq!(
            cmd(&["tar-zstd-create-pax", "new.tar.zst", "file", "--folder"]),
            Ok(CompressedCommand::CompoundCreate(
                CompoundFormat::TarZstd,
                "new.tar.zst".into(),
                vec!["file".into(), "--folder".into()],
                true
            ))
        );
        for invalid in [
            vec!["gzip-create", "new.gz", "one", "two"],
            vec!["gzip-preview", "a.gz", "0"],
            vec!["zstd-extract", "a.zst"],
            vec!["tar-gzip-preview", "a.tar.gz", "NaN"],
            vec!["tar-zstd-extract", "a.tar.zst", "new", "invalid"],
        ] {
            assert!(cmd(&invalid).is_err(), "{invalid:?}");
        }
        assert!(parse(&["list".into(), "a.gz".into()], "list").is_none());
    }
    #[test]
    fn optional_sizes_and_integrity_are_truthful() {
        let mut line = Vec::new();
        write_optional_list_line(&mut line, 0, None, Some(21), b"ordinary.txt").unwrap();
        assert_eq!(line, b"0\t?\t21\tordinary.txt\n");
        line.clear();
        write_optional_list_line(&mut line, 2, Some(0), None, b"folder/").unwrap();
        assert_eq!(line, b"2\t0\t?\tfolder/\n");
        assert!(
            stream_integrity(StreamIntegrity::ZstdCompleteFrameNoChecksum)
                .contains("no frame checksum present")
        );
        assert!(
            !stream_integrity(StreamIntegrity::ZstdCompleteFrameNoChecksum).contains("verified")
        );
        assert!(compound_integrity(CompoundIntegrity::ZstdFrameNoChecksum)
            .contains("no frame checksum present"));
        assert!(
            compound_integrity(CompoundIntegrity::GzipCrcAndSize).contains("no per-file checksum")
        );
        assert!(compound_integrity(CompoundIntegrity::ZstdFrameChecksum)
            .contains("no per-file checksum"));
    }
}

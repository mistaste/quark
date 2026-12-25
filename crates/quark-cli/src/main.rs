mod compressed_cli;
use quark_app::tar_session::{create_tar, create_tar_pax, TarSession};
use quark_app::{
    create_zip, create_zip_mixed, create_zip_parallel, extraction_durability_notice, Control,
    ExtractionDurability, MixedInputCompression, Session,
};
use quark_formats::WriteMethod;
use std::{
    borrow::Cow,
    ffi::OsString,
    io::{self, BufWriter, IsTerminal, Write},
    path::PathBuf,
};

const HELP: &str = "Quark archive tools\n\n\
  quark list <archive>\n\
  quark search <archive> <query>\n\
  quark verify <archive> [entry-id ...]\n\
  quark preview <archive> <entry-id>\n\
  quark extract <archive> <new-directory> [entry-id ...]\n\
  quark extract-strict <archive> <new-directory> [entry-id ...]\n\
  quark extract-file <archive> <entry-id> <new-file>\n\
  quark create <new-archive> <input> [input ...]\n\
  quark create-parallel <new-archive> <input> [input ...]\n\
  quark create-fast <new-archive> <input> [input ...]\n\
  quark create-fast-experimental <new-archive> <input> [input ...]\n\
  quark create-store <new-archive> <input> [input ...]\n\
  quark create-mixed <new-archive> <balanced|store> <input> [<balanced|store> <input> ...]\n\
  quark tar-list <archive>\n\
  quark tar-verify <archive> [entry-id ...]\n\
  quark tar-preview <archive> <entry-id>\n\
  quark tar-extract <archive> <new-directory> [entry-id ...]\n\
  quark tar-create <new-archive> <input> [input ...]\n\
  quark tar-create-pax <new-archive> <input> [input ...]\n\
  quark help\n\n\
TAR read commands support ordinary USTAR, PAX and GNU files/directories with supported metadata only. Tar-create writes USTAR, tar-create-pax supports long or Unicode names and extended sizes. TAR verification checks structure and reads payloads, not file-data CRC.\nAll archive outputs require a new destination. File names are literal OS paths.\nExtract defaults to OS-buffered writes for unmarked multi-file archives. Power loss may lose data; delayed writeback errors may not be reported.\nExtract-strict synchronizes each file with the OS, not a complete crash-recovery guarantee. Marked extractions or those with fewer than two files always synchronize.\nCreate uses balanced Deflate with a faster encoder for files over 64 KiB; individual files can compress to a larger size. Create-parallel is explicit: up to four small-file workers; source observations may overlap and simultaneous errors may be reported differently, memory and speed vary. Larger files remain sequential. Create-fast uses Deflate level 1 and can produce larger archives.\nCreate-fast-experimental is opt-in: level 1 with an experimental encoder above 64 KiB; speed and archive size vary, and it may be slower or larger than Fast.\ncreate-store uses no compression and may produce much larger archives.\nMixed creation requires both balanced and store inputs. Choose store only for already-compressed files or folders; the policy includes all descendants and may produce much larger archives. Use create or create-store for a single policy.\n";

#[derive(Debug, PartialEq)]
enum Command {
    Help,
    List(PathBuf),
    Search(PathBuf, String),
    Verify(PathBuf, Option<Vec<u64>>),
    Preview(PathBuf, u64),
    Extract(PathBuf, PathBuf, Option<Vec<u64>>, ExtractionDurability),
    ExtractFile(PathBuf, u64, PathBuf),
    Create(PathBuf, Vec<PathBuf>, WriteMethod),
    CreateParallel(PathBuf, Vec<PathBuf>),
    CreateMixed(PathBuf, Vec<PathBuf>, Vec<MixedInputCompression>),
    TarList(PathBuf),
    TarVerify(PathBuf, Option<Vec<u64>>),
    TarPreview(PathBuf, u64),
    TarExtract(PathBuf, PathBuf, Option<Vec<u64>>),
    TarCreate(PathBuf, Vec<PathBuf>, bool),
    Compressed(compressed_cli::CompressedCommand),
}
fn path(value: &OsString) -> PathBuf {
    PathBuf::from(value)
}
fn ids(values: &[OsString]) -> Result<Option<Vec<u64>>, String> {
    if values.is_empty() {
        return Ok(None);
    }
    values
        .iter()
        .map(|v| {
            v.to_str()
                .ok_or("Entry ID must be a number")?
                .parse()
                .map_err(|_| "Entry ID must be a number")
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
        .map_err(str::to_owned)
}
fn parse(args: &[OsString]) -> Result<Command, String> {
    if args.is_empty() {
        return Ok(Command::Help);
    }
    let args0 = args[0].to_str().ok_or("Invalid command")?;
    if let Some(command) = compressed_cli::parse(args, args0) {
        return command.map(Command::Compressed);
    }
    match args0 {
        "help" | "--help" | "-h" if args.len() == 1 => Ok(Command::Help),
        "tar-list" if args.len() == 2 => Ok(Command::TarList(path(&args[1]))),
        "tar-verify" if args.len() >= 2 => Ok(Command::TarVerify(path(&args[1]), ids(&args[2..])?)),
        "tar-preview" if args.len() == 3 => Ok(Command::TarPreview(
            path(&args[1]),
            ids(&args[2..])?.ok_or("Missing entry ID")?[0],
        )),
        "tar-extract" if args.len() >= 3 => Ok(Command::TarExtract(
            path(&args[1]),
            path(&args[2]),
            ids(&args[3..])?,
        )),
        "tar-create" | "tar-create-pax" if args.len() >= 3 => Ok(Command::TarCreate(
            path(&args[1]),
            args[2..].iter().map(path).collect(),
            args0 == "tar-create-pax",
        )),
        "list" if args.len() == 2 => Ok(Command::List(path(&args[1]))),
        "search" if args.len() == 3 => Ok(Command::Search(
            path(&args[1]),
            args[2].to_str().ok_or("Query must be UTF-8")?.to_owned(),
        )),
        "verify" if args.len() >= 2 => Ok(Command::Verify(path(&args[1]), ids(&args[2..])?)),
        "preview" if args.len() == 3 => Ok(Command::Preview(
            path(&args[1]),
            ids(&args[2..])?.ok_or("Missing entry ID")?[0],
        )),
        "extract" | "extract-strict" if args.len() >= 3 => Ok(Command::Extract(
            path(&args[1]),
            path(&args[2]),
            ids(&args[3..])?,
            if args0 == "extract-strict" {
                ExtractionDurability::SyncEachFile
            } else {
                ExtractionDurability::OsBuffered
            },
        )),
        "extract-file" if args.len() == 4 => Ok(Command::ExtractFile(
            path(&args[1]),
            ids(&args[2..3])?.ok_or("Missing entry ID")?[0],
            path(&args[3]),
        )),
        "create-parallel" if args.len() >= 3 => Ok(Command::CreateParallel(
            path(&args[1]),
            args[2..].iter().map(path).collect(),
        )),
        "create-mixed" if args.len() >= 6 => {
            let mut inputs = Vec::new();
            let mut methods = Vec::new();
            let mut pairs = args[2..].iter();
            while let Some(choice) = pairs.next() {
                let input = pairs
                    .next()
                    .ok_or("Missing input path for mixed ZIP creation")?;
                let method = match choice.to_str() {
                    Some("balanced") => MixedInputCompression::Balanced,
                    Some("store") => MixedInputCompression::StoreAlreadyCompressed,
                    _ => return Err("Choose balanced or store for each input path".into()),
                };
                methods.push(method);
                inputs.push(path(input));
            }
            if !methods.contains(&MixedInputCompression::Balanced)
                || !methods.contains(&MixedInputCompression::StoreAlreadyCompressed)
            {
                return Err("Mixed ZIP creation requires both balanced and store inputs".into());
            }
            Ok(Command::CreateMixed(path(&args[1]), inputs, methods))
        }
        "create" | "create-fast" | "create-fast-experimental" | "create-store"
            if args.len() >= 3 =>
        {
            Ok(Command::Create(
                path(&args[1]),
                args[2..].iter().map(path).collect(),
                match args0 {
                    "create-fast" => WriteMethod::DeflateFast,
                    "create-fast-experimental" => WriteMethod::DeflateFastExperimental,
                    "create-store" => WriteMethod::Store,
                    _ => WriteMethod::Deflate,
                },
            ))
        }
        _ => Err("Invalid command or arguments. Run quark help.".into()),
    }
}
fn safe_name(bytes: &[u8]) -> Cow<'_, str> {
    let decoded = String::from_utf8_lossy(bytes);
    if !decoded.chars().any(char::is_control) {
        return decoded;
    }
    let mut escaped = String::with_capacity(decoded.len());
    for c in decoded.chars() {
        if c.is_control() {
            escaped.extend(c.escape_default());
        } else {
            escaped.push(c);
        }
    }
    Cow::Owned(escaped)
}

/// Printable ASCII bytes are already valid UTF-8 and have no controls.
/// Other names keep the exact existing Unicode and control-escape path.
fn write_name(out: &mut dyn Write, bytes: &[u8]) -> io::Result<()> {
    if bytes.iter().all(|byte| (b' '..=b'~').contains(byte)) {
        out.write_all(bytes)
    } else {
        out.write_all(safe_name(bytes).as_bytes())
    }
}

/// Emit the same decimal field and tab without general-purpose formatting.
fn write_decimal_field(
    out: &mut dyn Write,
    digits: &mut itoa::Buffer,
    value: u64,
) -> io::Result<()> {
    out.write_all(digits.format(value).as_bytes())?;
    out.write_all(b"\t")
}

fn write_list_line(
    out: &mut dyn Write,
    id: u64,
    size: u64,
    compressed: u64,
    name: &[u8],
) -> io::Result<()> {
    let mut digits = itoa::Buffer::new();
    write_decimal_field(out, &mut digits, id)?;
    write_decimal_field(out, &mut digits, size)?;
    write_decimal_field(out, &mut digits, compressed)?;
    write_name(out, name)?;
    out.write_all(b"\n")
}

fn write_search_line(out: &mut dyn Write, id: u64, size: u64, name: &[u8]) -> io::Result<()> {
    let mut digits = itoa::Buffer::new();
    write_decimal_field(out, &mut digits, id)?;
    write_decimal_field(out, &mut digits, size)?;
    write_name(out, name)?;
    out.write_all(b"\n")
}

/// Keep terminal output line-buffered for interactive use; batch redirected
/// output to avoid one stdout lock and write per archive entry.
fn text_stdout(
    write: impl FnOnce(&mut dyn Write) -> Result<(), Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let stdout = io::stdout();
    if stdout.is_terminal() {
        let mut out = stdout.lock();
        let result = write(&mut out);
        let flushed = out.flush();
        result?;
        flushed?;
    } else {
        let mut out = BufWriter::with_capacity(64 * 1024, stdout.lock());
        let result = write(&mut out);
        let flushed = out.flush();
        result?;
        flushed?;
    }
    Ok(())
}

fn write_list(session: &Session, out: &mut dyn Write) -> io::Result<()> {
    for e in session.entries() {
        write_list_line(
            out,
            e.id.0,
            e.uncompressed_size,
            e.compressed_size,
            &e.raw_name,
        )?;
    }
    Ok(())
}

fn write_search(
    session: &Session,
    query: &str,
    control: &Control,
    out: &mut dyn Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut cursor = 0usize;
    loop {
        if control.cancelled() {
            return Err("Operation cancelled".into());
        }
        let page = session.index().search_page(query, cursor, 8192, 256)?;
        for node_id in page.nodes {
            if let Some(id) = session.index().node(node_id).and_then(|n| n.entry_id()) {
                if let Some(entry) = session
                    .entries()
                    .get(usize::try_from(id)?)
                    .filter(|e| e.id.0 == id)
                {
                    write_search_line(out, entry.id.0, entry.uncompressed_size, &entry.raw_name)?;
                }
            }
        }
        match page.next_cursor {
            Some(next) if next > cursor => cursor = next,
            Some(_) => return Err("Invalid search cursor".into()),
            None => return Ok(()),
        }
    }
}

fn run(cmd: Command) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    let control = {
        // This CLI runs exactly one command in a standalone process. Keep the
        // SIGINT registration until exit, just like the existing CLI handler.
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        signal_hook::flag::register(signal_hook::consts::SIGINT, cancel.clone())?;
        std::sync::Arc::new(Control::from_cancel_flag(cancel))
    };
    #[cfg(not(target_os = "macos"))]
    let control = {
        let control = std::sync::Arc::new(Control::default());
        let signal_control = control.clone();
        ctrlc::set_handler(move || signal_control.cancel())?;
        control
    };
    match cmd {
        Command::Help => {
            print!("{HELP}\n{}", compressed_cli::HELP);
            println!(
                "Zstandard in this build: {}",
                if cfg!(feature = "zstd-streams") {
                    "enabled"
                } else {
                    "disabled"
                }
            );
        }
        Command::Compressed(command) => compressed_cli::run(command, &control)?,
        Command::TarList(path) => {
            let session = TarSession::open(&path, &control)?;
            eprintln!("TAR; no file-data CRC");
            text_stdout(|out| {
                for e in session.entries() {
                    if control.cancelled() {
                        return Err("Operation cancelled".into());
                    }
                    write_list_line(out, e.id.0, e.size, e.size, &e.raw_name)?;
                }
                Ok(())
            })?;
        }
        Command::TarVerify(path, ids) => {
            let session = TarSession::open(&path, &control)?;
            let count = session.verify_structure(ids.as_deref(), &control)?;
            println!("Read {count} files; TAR structure checked (no file-data CRC)");
        }
        Command::TarPreview(path, id) => {
            let session = TarSession::open(&path, &control)?;
            let data = session.preview(id, 65_536, &control)?;
            text_stdout(|out| {
                for chunk in data.chunks(16) {
                    for b in chunk {
                        write!(out, "{b:02x} ")?;
                    }
                    writeln!(out)?;
                }
                Ok(())
            })?;
            eprintln!(
                "{} bytes; TAR preview, file-data checksum unavailable",
                data.len()
            );
        }
        Command::TarExtract(path, dest, ids) => {
            let session = TarSession::open(&path, &control)?;
            let done = session.extract(
                ids.as_deref(),
                &dest,
                &control,
                ExtractionDurability::SyncEachFile,
            )?;
            println!(
                "Extracted {} files, {} bytes to {}",
                done.files,
                done.bytes,
                done.destination.display()
            );
            eprintln!(
                "TAR structure checked; no file-data CRC. {}",
                extraction_durability_notice(done.durability)
            );
        }
        Command::TarCreate(dest, inputs, pax) => {
            let done = if pax {
                create_tar_pax(&inputs, &dest, &control)?
            } else {
                create_tar(&inputs, &dest, &control)?
            };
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
        Command::List(archive) => {
            let session = Session::open(&archive, &control)?;
            text_stdout(|out| Ok(write_list(&session, out)?))?;
        }
        Command::Search(archive, query) => {
            let session = Session::open(&archive, &control)?;
            text_stdout(|out| write_search(&session, &query, &control, out))?;
        }
        Command::Verify(archive, ids) => {
            let session = Session::open(&archive, &control)?;
            let files = session.verify(ids.as_deref(), &control)?;
            println!("Verified {files} files");
        }
        Command::Preview(archive, id) => {
            let session = Session::open(&archive, &control)?;
            let preview = session.preview(id, 65_536, &control)?;
            // Escape control characters: never emit untrusted terminal escape sequences.
            if let Ok(content) = std::str::from_utf8(&preview.bytes) {
                for c in content.chars() {
                    if c == '\n' || c == '\t' {
                        print!("{c}");
                    } else if c.is_control() {
                        print!("{}", c.escape_default());
                    } else {
                        print!("{c}");
                    }
                }
                println!();
            } else {
                let mut stdout = io::stdout().lock();
                for chunk in preview.bytes.chunks(16) {
                    for b in chunk {
                        write!(stdout, "{b:02x} ")?;
                    }
                    writeln!(stdout)?;
                }
            }
            eprintln!(
                "{} bytes; {}",
                preview.bytes.len(),
                if preview.verified {
                    "CRC verified"
                } else {
                    "partial preview, CRC not verified"
                }
            );
        }
        Command::Extract(archive, dest, ids, durability) => {
            let session = Session::open(&archive, &control)?;
            let done =
                session.extract_with_durability(ids.as_deref(), &dest, &control, durability)?;
            println!(
                "Extracted {} files, {} bytes to {}",
                done.files,
                done.bytes,
                done.destination.display()
            );
            eprintln!("{}", extraction_durability_notice(done.durability));
        }
        Command::ExtractFile(archive, id, output) => {
            let session = Session::open(&archive, &control)?;
            let done = session.extract_file(id, &output, &control)?;
            println!(
                "Extracted {} bytes to {}",
                done.bytes,
                done.destination.display()
            );
            if let Some(warning) = done.cleanup_warning {
                eprintln!("{warning}");
            }
        }
        Command::CreateMixed(dest, inputs, methods) => {
            eprintln!("Mixed ZIP: store is intended for already-compressed inputs; every file in a selected store folder is stored without compression. The archive may be much larger.");
            let done = create_zip_mixed(&inputs, &methods, &dest, &control)?;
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
        Command::CreateParallel(dest, inputs) => {
            eprintln!("Parallel creation is opt-in: source observations overlap; simultaneous error precedence and memory differ.");
            let result = create_zip_parallel(&inputs, &dest, &control)?;
            println!(
                "Created {} ({} entries, {} source bytes)",
                result.destination.display(),
                result.entries,
                result.source_bytes
            );
            if let Some(warning) = result.cleanup_warning {
                eprintln!("{warning}");
            }
        }
        Command::Create(dest, inputs, method) => {
            if method == WriteMethod::DeflateFastExperimental {
                eprintln!("Experimental Fast: speed and archive size vary; it may be slower or larger than Fast.");
            }
            let done = create_zip(&inputs, &dest, method, &control)?;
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
    }
    Ok(())
}
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match parse(&args) {
        Ok(cmd) => {
            if let Err(e) = run(cmd) {
                eprintln!("Error: {e}");
                std::process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_name_output_matches_existing_escaping() {
        for name in [
            b"".as_slice(),
            b"ordinary file 0123.txt",
            b"Some punctuation !~()",
            "café 日本語.txt".as_bytes(),
            b"ordinary\tname\n.txt",
            b"fallback-\xff.txt",
        ] {
            let mut actual = Vec::new();
            write_name(&mut actual, name).unwrap();
            assert_eq!(actual, safe_name(name).as_bytes());
        }
    }

    #[test]
    fn list_and_search_lines_match_existing_text_at_numeric_extremes() {
        for (id, size, compressed) in [
            (0, 0, 0),
            (9, 10, 99),
            (100, 123_456, 987_654),
            (u64::MAX, u64::MAX, u64::MAX),
        ] {
            for name in [
                b"ordinary.txt".as_slice(),
                "café.txt".as_bytes(),
                b"tab\tname",
            ] {
                let mut list = Vec::new();
                write_list_line(&mut list, id, size, compressed, name).unwrap();
                assert_eq!(
                    list,
                    format!("{}\t{}\t{}\t{}\n", id, size, compressed, safe_name(name)).as_bytes()
                );
                let mut search = Vec::new();
                write_search_line(&mut search, id, size, name).unwrap();
                assert_eq!(
                    search,
                    format!("{}\t{}\t{}\n", id, size, safe_name(name)).as_bytes()
                );
            }
        }
    }

    #[test]
    fn decimal_fields_preserve_short_writes_and_ordinary_output_errors() {
        struct LimitedSink {
            bytes: Vec<u8>,
            limit: usize,
        }
        impl Write for LimitedSink {
            fn write(&mut self, input: &[u8]) -> io::Result<usize> {
                if self.bytes.len() == self.limit {
                    return Err(io::Error::other("output unavailable"));
                }
                let count = input.len().min(2).min(self.limit - self.bytes.len());
                self.bytes.extend_from_slice(&input[..count]);
                Ok(count)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let name = "ordinary café\t.txt".as_bytes();
        let expected = format!("{}\t{}\t{}\t{}\n", u64::MAX, 0, 100, safe_name(name)).into_bytes();
        let mut complete = LimitedSink {
            bytes: Vec::new(),
            limit: usize::MAX,
        };
        write_list_line(&mut complete, u64::MAX, 0, 100, name).unwrap();
        assert_eq!(complete.bytes, expected);
        for limit in 0..expected.len() {
            let mut sink = LimitedSink {
                bytes: Vec::new(),
                limit,
            };
            let error = write_list_line(&mut sink, u64::MAX, 0, 100, name).unwrap_err();
            assert_eq!(error.to_string(), "output unavailable");
            assert_eq!(sink.bytes, expected[..limit]);
        }
    }

    #[test]
    fn direct_name_output_propagates_writer_errors() {
        struct Unavailable;
        impl Write for Unavailable {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("output unavailable"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        for name in [b"ordinary.txt".as_slice(), "café.txt".as_bytes()] {
            assert_eq!(
                write_name(&mut Unavailable, name).unwrap_err().to_string(),
                "output unavailable"
            );
        }
    }

    fn args(s: &[&str]) -> Vec<OsString> {
        s.iter().map(OsString::from).collect()
    }
    #[test]
    fn literal_paths_and_ids() {
        assert_eq!(
            parse(&args(&[
                "extract",
                "a & b.zip",
                "--new directory",
                "4",
                "8"
            ])),
            Ok(Command::Extract(
                "a & b.zip".into(),
                "--new directory".into(),
                Some(vec![4, 8]),
                ExtractionDurability::OsBuffered,
            ))
        );
        assert_eq!(
            parse(&args(&[
                "extract-strict",
                "a & b.zip",
                "--new directory",
                "4",
                "8"
            ])),
            Ok(Command::Extract(
                "a & b.zip".into(),
                "--new directory".into(),
                Some(vec![4, 8]),
                ExtractionDurability::SyncEachFile
            ))
        );
        assert_eq!(
            parse(&args(&["create", "a.zip", "a b", "-file"])),
            Ok(Command::Create(
                "a.zip".into(),
                vec!["a b".into(), "-file".into()],
                WriteMethod::Deflate
            ))
        );
        assert_eq!(
            parse(&args(&["create-fast", "a.zip", "a b", "-file"])),
            Ok(Command::Create(
                "a.zip".into(),
                vec!["a b".into(), "-file".into()],
                WriteMethod::DeflateFast,
            ))
        );
        assert_eq!(
            parse(&args(&["create-store", "a.zip", "a b", "-file"])),
            Ok(Command::Create(
                "a.zip".into(),
                vec!["a b".into(), "-file".into()],
                WriteMethod::Store,
            ))
        );
        assert!(parse(&args(&["create-store", "a.zip"])).is_err());
        assert!(parse(&args(&["create-fast", "a.zip"])).is_err());
        assert_eq!(
            parse(&args(&[
                "create-fast-experimental",
                "a.zip",
                "a b",
                "-file"
            ])),
            Ok(Command::Create(
                "a.zip".into(),
                vec!["a b".into(), "-file".into()],
                WriteMethod::DeflateFastExperimental
            ))
        );
        assert!(parse(&args(&["create-fast-experimental", "a.zip"])).is_err());
        assert!(parse(&args(&["preview", "a.zip", "wrong"])).is_err());
        assert!(parse(&args(&["list", "a.zip", "extra"])).is_err());
    }
    #[test]
    fn mixed_creation_preserves_explicit_order_and_literal_paths() {
        use MixedInputCompression::{Balanced, StoreAlreadyCompressed};
        assert_eq!(
            parse(&args(&[
                "create-mixed",
                "new.zip",
                "store",
                "balanced",
                "balanced",
                "-file",
                "store",
                "with spaces"
            ])),
            Ok(Command::CreateMixed(
                "new.zip".into(),
                vec!["balanced".into(), "-file".into(), "with spaces".into()],
                vec![StoreAlreadyCompressed, Balanced, StoreAlreadyCompressed],
            ))
        );
        for args_list in [
            vec!["create-mixed", "new.zip", "store", "a"],
            vec!["create-mixed", "new.zip", "balanced", "a", "balanced", "b"],
            vec!["create-mixed", "new.zip", "fast", "a", "store", "b"],
            vec!["create-mixed", "new.zip", "store", "a", "balanced"],
        ] {
            assert!(parse(&args(&args_list)).is_err());
        }
    }
    #[test]
    fn escapes_terminal_controls() {
        assert_eq!(safe_name(b"x\x1b[31m"), "x\\u{1b}[31m");
    }
}

#[cfg(test)]
mod parallel_command_tests {
    use super::*;
    #[test]
    fn parallel_is_explicit_and_paths_are_literal() {
        let args = ["create-parallel", "new.zip", "a b", "-file"].map(OsString::from);
        assert_eq!(
            parse(&args),
            Ok(Command::CreateParallel(
                "new.zip".into(),
                vec!["a b".into(), "-file".into()]
            ))
        );
        assert!(parse(&["create-parallel", "new.zip"].map(OsString::from)).is_err());
        assert!(HELP.contains("source observations may overlap"));
    }
}

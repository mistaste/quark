# Module contracts — integration baseline

This is the first parallel development checkpoint. Each owner implements and tests their own crate/target; do not edit shared workspace files until integration. API refinements stay coordinated, not silently forked. All limits must be checked on untrusted input and malformed data must return errors, not panic.

## Formats (quark-formats)
- EntryId(u64), Entry exposes id, raw_name (original bytes), compressed_size, uncompressed_size, crc32, method, is_dir, encrypted, unix_mode.
- Archive::open_with_control(path, OpenLimits, cancellation callback) (or Archive::open) stores positional-read source and bounded metadata; entries() returns borrowed slice.
- copy_entry(id, &mut dyn Write, &dyn Fn(u64) -> bool): control sees next uncompressed byte count before write, false cancels. Must check real CRC, sizes, source identity and unsupported/encrypted entries. Callbacks can be independent on separate threads only if source implementation proves safe.
- preview_entry(id, max_bytes, control) <= 64 KiB and returns Preview { bytes, verified }; verified iff entire stream checked.
- ArchiveWriter<W: Write>::new, add_entry(name, WriteMethod::{Store,Deflate}, input, control), add_directory(name), finish returns writer. Caller defines safe filesystem publication and path policies.
- FormatError implements std::error::Error + Display.

## Extraction (quark-core)
- InputEntry { id: u64, raw_name: Vec<u8>, size: u64, kind: EntryKind }; no hidden directory/file/link conversions. Plan validates paths, collision aliases, size/entry/depth budgets before touching destination.
- plan(&[InputEntry], Limits) -> Result<ExtractionPlan, CoreError>.
- execute / execute_with_origin(plan, explicit new destination, cancellation AtomicBool, copy provider, origin path). Provider accepts (id, &mut dyn Write, &dyn Fn(u64)->bool) and returns actual bytes or error; verifies CRC. Core independently bounds bytes, validates type and safe destination; no overwrite. Only private staging data owned by operation can be cleaned up. The integrated caller supplies the open source handle and identity check through execute_with_origin_guard. Archive creation uses publish_new_file, the same exclusive, private staging transaction; no path-based publication fallback. On marked source propagate native zone/quarantine metadata or fail closed.
- Native path security uses openat/relative handles, atomic no-replace publication, never string-only validation. Unsupported platforms/filesystems return meaningful errors. Native race/rollback tests are required.

## Index (quark-index)
- Index::build(iterator of (entry id u64, &[u8], is_dir bool), Limits) -> Result<Index, IndexError>; IndexBuilder new/push/finish, stable node IDs, original raw paths and display separate; explicit duplicate entries remain individually addressable.
- root/node/raw_name/display_name/raw_path/children/sorted_children/search. UI virtualizes rows; sort current folder only, do not block first useful list for global search, bounded query result and index allocations.

## App / CLI / UI
- Root owns shared application service and CLI. CLI and GUI must invoke the same format + secure core operations; GUI never reimplements extraction or file-write validation. Archive operations go to background workers under explicit limits/cancellation; UI receives typed status and errors. Use separate preview generation IDs to discard stale results. Mock fixtures only in tests; unsupported paths visibly disabled.
- CLI first milestone: list (stable entry ID + sizes + escaped name), verify (full stream CRC), preview (capped), extract-selected/all (explicit new directory, no clobber), create ZIP. Native UI must use real application service before claiming ready.
- App creation stages output until complete, rejects unsupported/link input type, duplicate/unsafe archive entry names, and checks destination conflict; no clobber. Preserve source files. Use same safety rules as extraction; do not promise unsupported FS behavior.
- create_zip_mixed(inputs, explicit MixedInputCompression choices, destination, control) requires both Balanced and StoreAlreadyCompressed input groups. After the existing path plan, exact validated archive-root names resolve each group policy. Directory descendants inherit their selected policy. No content or extension classifier. The same writer, held-source checks, cancellation and publication transaction serve ordinary and mixed creation.

## Integration gate
- CI matrix Windows and macOS, locked dependencies; local actual test evidence on both if available. Security fixtures, cross-format interoperability with system tools, cancellation and rollback. No production packaging or release until signed binaries actually validated on both OS and explicit release approval.
- No agent runs heavyweight builds while device memory/disk low or another heavy build on same host; keep Windows compilation outputs on D. Do not stop user processes.
- User communication: explicitly distinguish stopped work from intermediate progress; checkpoint unresolved tasks and report concrete reasons.

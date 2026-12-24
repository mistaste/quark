# Quark v0.1 · Proposed architecture

**The first-version objective** is to open a large ZIP archive, find a file, preview its beginning, and extract the selection without overwriting existing data. In the opposite direction, create a conventional ZIP that a recipient can open using built-in Windows 11 and macOS tools.

The nine-week estimate assumes a small team and both operating systems. It establishes an order in which to address risks. Testing will determine the public release date.

## 1. First-version scope

| Included in v0.1 | After first-version verification |
|---|---|
| ZIP and ZIP64, Store and Deflate read/write | TAR with streaming codecs, 7z, RAR, ZIP using Zstd, encrypted archives |
| Browse, search, extract a selection or the whole archive, create ZIP, cancellation | Drag files out of an archive, folder merging, overwriting, advanced preview |
| Open With, accepting an archive dragged into the window, a CLI for testing | Finder and Explorer extensions, MCP, automatic updates and additional installation channels |

Provide explicit diagnostics for unsupported methods, encryption and multipart archives. If the user asks to extract everything, say in advance what prevents the request from being completed. Never silently skip files. Defer creating links and special files in the first release. This limits restoration of certain Unix projects and .app bundles; warn the user about this.

## 2. Architecture and implementation order

Retain Rust, GPUI, a Cargo workspace, a shared library for CLI and GUI, and a separate quark-bench. Dependencies run from the interfaces through quark-core to quark-formats. Format adapters supply metadata and byte streams. Only the core controls writes to disk.

1. **Opening.** Start with [rawzip](https://docs.rs/rawzip/0.5.3/rawzip/) and positional reads from an open file. Keep the entry ID and location for subsequent reads. An archive with 200,000 entries requires [ZIP64, sections 4.3.14–16 and 4.4.22](https://pkware.cachefly.net/webdocs/casestudies/APPNOTE.TXT). Bound entry count and memory while reading the central directory. If the source changes, stop the operation and offer to reopen the archive.
2. **Index.** Keep raw filename bytes separate from the displayed path. Use the entry number as an ID because names can be duplicated. Store nodes in a flat array. In the entry order `a/1, b/1, a/2`, folder `a`'s children are not adjacent. Therefore, `children_range` refers to a separate `child_ids` array built in two passes over the nodes. Sort the currently opened folder first. A full search must not block the first frame.
3. **Extraction plan.** Apply file selection, encoding and filters first. Then validate paths, conflicts, types and limits. Only then create directories. Recalculate the plan when the encoding or destination changes. CLI, GUI and future extensions use the same rules.
4. **Execution.** Process independent entries concurrently. For small entries, compare batching neighboring offsets against one task per file. Limit simultaneously open files, writers, and total buffers measured in bytes. Tune values on NTFS and APFS. Stream large files. [File::set_len](https://doc.rust-lang.org/std/fs/struct.File.html#method.set_len) changes the logical file length and does not guarantee allocating disk space.
5. **Packing.** Workers compress small files and one writer constructs the ZIP. Bound completed blocks waiting to be written. Stream large entries and exclude the output archive from the input set. Finish the ZIP directory and check write errors before publishing the result. [rawzip already provides examples of parallel reading and writing](https://docs.rs/rawzip/0.5.3/rawzip/guide/performance/index.html).

Introduce a custom parser only when a library limitation has been measured. File-backed [memmap2](https://docs.rs/memmap2/latest/memmap2/struct.MmapOptions.html#safety) requires a guarantee against external file modification. Read-only mode alone does not provide such a guarantee for archives in Downloads or a synchronized folder.

## 3. When results are safe to present to the user

**Extract into a new folder by default.** For `photos.zip` with one root `photos/`, produce `photos/` without an extra nesting level. If the folder already exists, offer `photos (2)/`. For one selected entry, allow the user to choose a new filename. Never automatically merge into an existing directory.

- Detect duplicate archive entries, same-name file/directory pairs, case-only differences and Unicode-equivalent names according to the destination filesystem. Reject absolute paths, parent traversal, special prefixes, device names and Windows alternate data streams. In the event of conflict, show both entries before extraction begins.
- Create a private temporary directory on the destination volume. Perform operations relative to an open directory while checking every path component. Never follow symlinks, junctions or redirecting reparse points. Checking a path string alone does not exclude [substitution between validation and write](https://doc.rust-lang.org/std/fs/index.html#time-of-check-to-time-of-use-toctou).
- Enforce a shared budget for actual decompressed bytes across all workers, plus per-file, depth, node-count and index-memory limits. Check before buffer allocation and before writing the next block. Compression ratio is useful as a warning. Handle insufficient disk space even after a successful preliminary check.
- Finish reading each extracted entry, verify length and CRC, and check write-finalization errors. For downloaded archives, verify preservation of system provenance markings on [macOS](https://developer.apple.com/documentation/bundleresources/information-property-list/lsfilequarantineenabled) and [Windows](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-iattachmentexecute-save). Never automatically launch extracted files.
- After success, publish the folder in one operation without replacing an existing target. Choose a new name on conflict. Ordinary [std::fs::rename](https://doc.rust-lang.org/std/fs/fn.rename.html) can replace an existing file. Verify platform-specific behavior on every supported filesystem.
- Cancellation is cooperative. Stop dispatching work, check the signal between blocks, wait for file handles to close and remove only this operation's temporary data. If cleanup fails, show its path. Cancellation after successful publication must not delete the result.

**Pre-release verification.** Exercise corrupted and truncated archives, incorrect CRC, duplicate names, deep paths, filesystem links, insufficient disk space, cancellation at different stages, and a same-name destination created at the last moment. Verify that existing data did not change. For ZIP64, cover the boundaries of 65,535 / 65,536 entries and sizes on either side of 4 GiB. Compare output files byte-for-byte with originals. Add automated parser and planner tests on randomly modified input.

## 4. Interface and format development

- In week one, verify a GPUI window on both operating systems, scrolling, keyboard use, 125–150% scaling and input latency during extraction. On a 120 Hz display, the frame budget is about 8.3 ms. Measure frame times and dropped frames separately from progress updates.
- For Space, start with the first 64 KiB rendered as text or hex. Mark partial previews and do not report successful CRC verification for an incompletely read entry. Cancel the previous request when selection changes. For future image previews, limit pixel count and decoded image size.
- Distinguish independent ZIP entries, sequential [tar.gz](https://www.zlib.net/pigz/pigz.pdf) streams, and [solid 7z](https://docs.rs/sevenz-rust2/latest/sevenz_rust2/struct.ArchiveReader.html) blocks in advance. For the latter two, reading one file may require processing previous data. The interface must be able to display and cancel the scan. Do not demand instant random access from every format.

## 5. Release and schedule

| Weeks | Expected working results by the end of the stage |
|---|---|
| 1 | Test window and CI on both systems, trial application packaging, check signing availability. Baseline single-threaded open/extract measurements. |
| 2–3 | CLI lists, verifies and extracts ZIP64. Conflict, limit and cancellation tests pass. Compare 1, 2, 4 and 8 threads. |
| 4–5 | GUI opens archives, searches, previews file beginnings, extracts the selection and displays errors. |
| 6–7 | ZIP creation and two-way compatibility with 7-Zip, Explorer and Archive Utility. Release validation on clean systems. |
| 8–9 | Beta, fixes and repeated measurements. Public release only after checks pass. If time is limited, first reduce cosmetic work and preview scope. |

**macOS.** Verify the complete chain on a minimal build: Developer ID Application, Hardened Runtime and timestamp for executable code, nested component and app signing, DMG creation/signing, outer image notarization, ticket stapling and launch of a downloaded copy on another Mac. If cloud-managed signing is used, separately verify that the chosen method can sign the final image. The Admin role in RUSPOL alone does not establish that authority. See [Developer ID permissions](https://developer.apple.com/help/account/certificates/create-developer-id-certificates/), [Xcode cloud-managed signing](https://developer.apple.com/help/account/certificates/cloud-managed-certificates/), [packaging](https://developer.apple.com/documentation/xcode/packaging-mac-software-for-distribution) and [notarization](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution). For integration, check Services first. [Finder Sync](https://developer.apple.com/library/archive/documentation/General/Conceptual/ExtensibilityPG/Finder.html) is intended for monitored synchronization folders.

**Windows 11.** Start with one signed installation method. [SmartScreen may warn even about a signed build](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation). For future menu integration, do not process archives inside Explorer. [catch_unwind](https://doc.rust-lang.org/std/panic/fn.catch_unwind.html) only catches unwinding panics.

## 6. Measured results and what remains to be proven

Microbenchmark on Apple M4 using rawzip 0.5.3. Each ZIP64 contains 200,000 one-byte files using Store. After three warm-up runs, 21 measurements were taken per dataset. All values are milliseconds. The final two columns already include file opening and central directory reads.

| Structure | Directory scan, median | With tree, median | With tree, p95 |
|---|---:|---:|---:|
| 2,000 folders, 100 files per folder, grouped entries | 2.03 | 6.94 | 7.52 |
| 2,000 folders, 100 files per folder, shuffled entries | 1.95 | 8.08 | 8.35 |
| 100,000 folders, 2 files per folder, shuffled entries | 2.29 | 27.57 | 30.85 |

**Conclusion.** A 10–20 ms target is reasonable for some warm-cache datasets. With many folders, profile node creation and the path dictionary. This prototype excludes sorting, full filename validation, interface time, cold-disk reads and extraction.

For release comparisons, measure the first visible list, search readiness, complete extraction and packing separately. On each operating system use matching input archives, antivirus settings and cache state. Compare many small files, one large Deflate file and a mixed project. Record program versions, hardware, median, p95, peak memory and resulting ZIP size. Verify every run's output. Publish speedup for a specific operation and dataset.

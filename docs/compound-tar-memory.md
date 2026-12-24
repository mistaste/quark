# Compound TAR memory profile (source-only candidate)

This isolated pre-merge development candidate applies the exact independently
reviewed direct-stream integration patch (a9c17448…) to private PR30
(1fcef406…), followed by the reviewed compound-only patch. The direct-stream
Windows native gate remains pending. No CLI or GUI dispatch is enabled by this
patch; native builds and independent review of this combined source are pending.
Future integration must rebase onto exact accepted private source and keep
format feature gates, ZIP and existing plain TAR behavior.

## Compound contract

- `CompoundFormat::TarGzip` and `TarZstd` are explicit; Zstandard is available
  only with the accepted formats `zstd-streams` feature. Unsupported features
  return an explicit error rather than falling back.
- One immutable private in-memory decoded TAR stream, capped at **128 MiB
  actual decompressed bytes** (all TAR framing, headers, metadata, padding,
  data and end records). No disk plaintext spool of archive contents, no
  allocation based on a claimed size, no second outer decode for selection.
  The fallible buffer's capacity is capped too. Its temporary growth,
  metadata/index and the codec's own bounded allocations are separate costs;
  this is not an absolute process memory claim.
- `CompressedSource` reads the entire original held file via its existing
  strict GZIP or Zstandard decoder. Successful terminal consumption and
  outer integrity are mandatory before invoking the shared inner scanner.
  The inner TAR scanner is the existing accepted dialect validation loop,
  now generic over positioned ReaderAt and exact byte extent. Plain TAR
  retains its held source path/identity and before/after byte-read checks.
  The entry-copy loop is shared without changing the old checks.
- `CompoundTarArchive` owns the original compressed file handle and the
  immutable decoded Vec privately. All metadata callbacks, preview,
  copy and outer-integrity queries check original compressed source before
  and after their use. Callback borrows cannot escape through the immediate
  result; app sessions own the original source and check freshness again
  before staged publication. The core receives the original compressed
  path and held file for quarantine/zone provenance, never a surrogate
  or decoded scratch file. Existing core path/collision/type/actual byte
  limits, cancellation, ACL/provenance, stage membership and exclusive
  no-overwrite publication remain. No cryptographic snapshot/authentication
  claim and no per-file TAR checksum claim.
- Outer integrity is explicit: verified entire GZIP CRC32 and ISIZE,
  verified complete Zstandard frame checksum if present, or complete
  Zstandard frame without checksum. Inner TAR is structural only;
  partial preview remains partial.
- `CompoundTarSession` provides guarded metadata/index queries, bounded
  preview, structural verification and selected/full staged extraction.
  The old core remains the only destination writer.
- `create_compound_tar` uses the existing validated source collection and
  exact held-source TAR input loop with either USTAR or explicit PAX writer.
  It streams to accepted bounded GZIP/Zstandard writer inside the existing
  exclusive staged publisher. Inner writer finish and flush must precede
  outer terminal finish; no success/publication on an error, cancellation
  or limit breach. The writer uses the same 128 MiB actual TAR stream cap
  as the reader, including all framing. No change to default ZIP or plain
  TAR writing semantics. The destination suffix must match the explicit compound codec: `.tar.gz`, `.tar.gzip`, `.tgz` or `.tar.zst`, `.tar.zstd`, `.tzst` (case-insensitive, nonempty basename).

## Native acceptance (not yet executed)

1. Independently review the exact compound-only diff relative to the staged
   prerequisite union, then rebase onto accepted dialect and compressed
   integration. Review source identity/provenance, cap, full terminal
   validation, retained inner scanner/entry-copy/source-input loop, new
   feature gates and unchanged old source. No user data or disk plaintext.
2. Native Rust 1.89 locked tests and strict Clippy/fmt on Mac and Windows,
   both default and enabled Zstandard paths and desktop configs, release
   artifacts only in isolated scratch. Compare ordinary existing ZIP,
   Parallel, USTAR/PAX and direct GZIP/Zstandard outputs to accepted
   same-work baseline, exact raw bytes/content where expected.
3. Generate ordinary USTAR/PAX/GNU regular files and dirs including empty
   entries, Unicode/long names and known records in normal archives with
   Python/native tools. Wrap with genuine gzip and supported zstd frame.
   Exercise exact inner entries/ordinals, bounded preview, explicit
   whole-frame status and structural verification, selected and full
   staged extraction, native reader readback of created compressed TAR.
   Native filename/charset/metadata caveats are disclosed separately.
4. Test unknown actual decoded cap at, below, above a small configured
   test threshold including TAR framing and end marker. Confirm complete
   outer frame before inner parse (ordinary incomplete stream and complete
   compressed ordinary text, not TAR, return error). Exact Zstd frame with
   checksum and ordinary frame without checksum use distinct labels.
   Test pre-cancel, source changed after open, output existing, staged
   rollback and fresh source SHA/length/content. Ordinary marked source
   provenance must be propagated by existing core with strict fallback.
   The 128 MiB real boundary is a separate approved native test; no large
   or unverified fixture claim. No per-entry re-decode or claimed universal
   performance.
5. Larger compound TAR support is deferred until a separately reviewed
   native private held spool or equivalent ordered streaming extraction
   transaction exists. No path-extractor shortcut or unsafe fallback.

No main merge or public changes from this source-only preparation.

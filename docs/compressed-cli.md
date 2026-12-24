# Compressed archive command profiles

The explicit command-line routes use the existing bounded application services.
Default ZIP and plain TAR commands retain their previous syntax and semantics.
No suffix-based automatic dispatch or generic third-party archive parser is added.

## Single-stream GZIP and Zstandard

```sh
quark gzip-create backup.gz input.txt
quark gzip-list backup.gz
quark gzip-verify backup.gz
quark gzip-extract backup.gz restored.txt
```

Use the corresponding `zstd-create`, `zstd-list`, `zstd-verify`, and
`zstd-extract` commands for a supported `.zst` or `.zstd` source.
Single-stream create requires exactly one ordinary regular file.
The payload display name derives from the caller-selected archive basename
(with the matching suffix removed), not any embedded GZIP filename. The
single-stream service refuses compound extensions. The extraction destination
is an explicit new regular file, never an embedded path.

Listing emits TSV `id\tlogical-size\tcompressed-container-size\tname`.
Logical size is `?` after the bounded header probe, not a claimed zero or a
guess from truncated metadata. A successful verification requires the complete
stream, exact terminal consumption, decoded byte count and the actual
checksum status:

- GZIP: CRC32 and ISIZE modulo 2^32 checked.
- Zstandard: complete frame checksum checked if present, or explicit
  complete frame with no checksum present.

One supported ordinary member/frame only. Unsupported concatenation,
dictionary/legacy frame profiles and trailing data are refused. The actual
decoded size remains bounded by the existing application limits. Extraction
uses strict single-file synchronization and the existing staging, source
identity, cancellation, provenance and no-overwrite transaction.

## Bounded compound TAR

```sh
quark tar-gzip-create-pax archive.tar.gz input.txt folder
quark tar-gzip-list archive.tar.gz
quark tar-gzip-verify archive.tar.gz
quark tar-gzip-preview archive.tar.gz 0
quark tar-gzip-extract archive.tar.gz new-directory
```

Use `tar-zstd-*` for the corresponding Zstandard compound container.
`*-create` uses USTAR, `*-create-pax` explicitly enables PAX creation. Existing
supported USTAR/PAX/GNU regular files and directories are read through the
bounded immutable compound service. Source suffixes for compound creation are
`.tar.gz`, `.tar.gzip`, `.tgz` and `.tar.zst`, `.tar.zstd`, `.tzst`.
The explicit command chooses the decoder; source content must match it.

The complete outer stream and inner TAR structure are validated at open.
Decoded TAR including framing is capped at 128 MiB; source metadata and
index allocations have separate existing bounds. No plaintext disk spool.
The list TSV has the same four columns as plain TAR; member compressed size
is `?` because the outer compressed stream is shared. The whole outer
checksum is not a per-file TAR checksum. Verification reads the selected
members (or all by default); preview emits a bounded prefix as hex. Extraction
supports an explicit list of entry IDs and is strict, using original compressed
source provenance and staged no-overwrite publication.

## Feature and validation

Default feature behavior is unchanged: GZIP/TAR.GZ enabled; Zstandard/TAR.ZST
requires the existing accepted codec feature forwarded by the CLI:

```sh
cargo run -p quark-cli --features zstd-streams --locked -- help
cargo test -p quark-cli --no-default-features --locked
cargo test -p quark-cli --features zstd-streams --locked
```

The help command reports whether Zstandard is enabled in the current binary;
commands return a clear unsupported-feature error when disabled. The separate
desktop routing is unchanged. Source implementation alone does not establish
native interoperability, release binaries or performance. Before integration,
run default and enabled tests/strict Clippy/fmt on both platforms; roundtrip
ordinary native gzip/zstd/7-Zip or native TAR as applicable, including a
checksum-free ordinary Zstandard frame, verify exact payload CRC/SHA, selected
compound entries, no-overwrite and existing source/strict durability tests.
See [compound memory profile](compound-tar-memory.md).

### Native checksum-free fixtures

Two tiny ordinary fixtures in `crates/quark-cli/tests/fixtures/` were generated
with the installed official Zstandard CLI 1.5.7 using `--no-check -q -c`,
then independently decoded with `zstd -d -q -c` and compared byte-for-byte.
The frame-header checksum-present bit is unset in both. The payload is
the ordinary UTF-8 line `An ordinary checksum-free Zstandard note.\n` (42 bytes).
The compound source is a Python stdlib USTAR archive with one regular
`note.txt`, mode 0644, mtime 1700000000, 10240 decoded bytes.

| Fixture | Encoded bytes | SHA256 |
|---|---:|---|
| checksum-free.zst | 51 | a46490c5af827f1829d2b542e649f2eb357b282362bd628941b2b38ccdbb7a2d |
| checksum-free.tar.zst | 119 | 1ed258e1e631bb99e955fea9db41505ded60e695cb13a9a1a6dd7abe5560e55b |
| Decoded payload | 42 | 52bfeba8346aed2765936c7245ce9bd4010b121068d2dfab7e80d3a1426feafb |
| Decoded USTAR | 10240 | 3defb792728eae5337b30eff00e12e7e2976fd9185f956f470a255860d33baaa |

The feature-enabled integration test must read/verify/extract both fixtures and
explicitly report no checksum present. This test does not depend on an installed
external codec on the test host. External validation of the fixture generation
is not a substitute for running the Quark native tests.

### Native interoperability and parity gate

Use fresh owned ordinary input fixtures and fresh destination paths; use
the installed trusted native codec tools or an independently verified official
CLI artifact in isolated scratch. No installer/global setting changes. For both
default and feature builds, perform the full CLI tests above including disabled
feature exit codes, selected extraction, existing output rejection, exact byte
roundtrips and check the help status. Independently decode Quark `gzip-create`
and `zstd-create` outputs with native `gzip -dc` / `zstd -dc`, compare full
payload SHA256 and length. For compound outputs, native-decode the complete frame
to owned scratch, list the inner TAR with native `tar -tf` / 7-Zip, compare exact
supported entry paths, sizes, and extracted payload SHA256; also create ordinary
native USTAR/PAX and wrap with gzip/zstd, verify/list/preview/extract using Quark.
Use native checksum-free Zstd `--no-check` and checksum-enabled frames for both
single stream and compound. No per-file TAR checksum claim. Preserve exact
source SHA, all command exit codes, raw output, and no extra destination files.
For control, build exact private pre-patch 773b69b and candidate in isolated
targets using the same Rust1.89 locked compiler/options. With the same ordinary
input paths/bytes/mtimes, compare actual archive bytes and SHA for `create`,
`create-parallel`, existing ZIP presets and `tar-create` / `tar-create-pax`.
Verify/list/search/extract on same canonical archives, compare exact output rows
and all extracted payload bytes/names. Desktop flags unchanged. Test on Mac and
Windows, default and feature-enabled. No timing/performance claim from these
correctness checks.

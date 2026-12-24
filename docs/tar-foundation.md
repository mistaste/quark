# Initial TAR foundation (historical USTAR checkpoint)

See [ordinary TAR dialect expansion](tar-dialect-expansion.md) for the separate, not-yet-verified PAX/GNU candidate.

The current ZIP engine and default commands remain unchanged. The independent
adapter initially supports strict, uncompressed POSIX ustar regular files and
directories. GNU/PAX extensions, sparse files, links, devices and other
special records are not supported in this candidate and produce explicit errors.
Full TAR compatibility, native desktop integration and compressed TAR are
subsequent gates, not claims made by this implementation.

The format adapter reads bounded 512-byte records using the held regular file's
positional reader. It checks header checksums, numeric fields, record extents,
entry/aggregate/metadata budgets, complete end markers and bounded end padding.
Plain ustar supports sizes through 8 GiB minus one byte; the current subset
validates mode, uid, gid and mtime but does not restore them. Device fields
are ignored for ordinary entries. Conventional root aliases such as ./ are
not normalized and remain subject to the existing strict path policy. The
metadata limit bounds final tracked allocation, not transient allocator peak.
Its metadata carries `Integrity::StructureOnly`, never fabricated CRC or
cryptographic authentication. File contents can be read to their recorded length,
but plain TAR has no per-file payload checksum. A changed source is rejected
before/after reads and before staged extraction publication. It supplies bytes,
not output paths. Preview is at most 64 KiB.

The separate app service `TarSession` gives stable ordinal metadata, existing
index, explicit selection, structural verification and staged extraction. It
reuses existing core limits, destination plan, permission/provenance policy,
cancellation and no-replacement publication. Creation uses held source
inputs, bounded readers and exclusive, durable output publication. The ustar
writer preserves UTF-8 name bytes, but ustar has no mandatory encoding tag.
On Windows, native bsdtar default decoded an ordinary café filename differently;
explicit native `--options hdrcharset=UTF-8` preserved all names and bytes,
without changing operating system encoding settings. The writer currently uses
deterministic basic file/directory mode and timestamp zero; preservation of richer metadata is not implemented. Explicit TAR
commands avoid changing existing ZIP CLI semantics or default performance.

`tar-list`, `tar-preview`, `tar-verify`, `tar-extract`, `tar-create` are isolated
development entry points, pending native test gates. `tar-extract` currently
uses strict synchronization. No third-party TAR parser dependency was added.
Additional supported tar dialects must use bounded parser extensions or a
reviewed parser dependency, never its direct path extractor.

Before integration: independent code review; exact default and desktop tests,
strict Clippy and format checks on both hosts; ordinary generated native
ustar archive round trips in both directions (names, sizes, CRC/SHA oracle,
directory structure, source preservation), cancellation, existing destination
and exact old ZIP controls. Ensure format error messages and integrity labels
remain honest. No direct comparison or public distribution claims are made.

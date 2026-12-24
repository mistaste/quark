# Ordinary TAR dialect extension — isolated development candidate

This source-only candidate begins with the independently tested USTAR
foundation on private main 6d3672a, rebased patch 8ae2fb85… . It does not
replace ZIP handling, core output security, source identity guards or default
ZIP/Parallel operations. Native Windows and macOS gates are still pending.

## Reader scope and budgets

* POSIX USTAR, bounded ordinary PAX extended (x) and global (g) records, and
  ordinary old GNU headers with long-name (L) records. GNU long-link (K),
  actual link entries, sparse, devices and other special entries are rejected.
  No cross-dialect structural metadata precedence is guessed.
* Header checksum is mandatory; octal fields require their terminator. GNU
  positive binary numerals are range checked. PAX decimal sizes override
  base member sizes within the same 64 GiB file and 256 GiB aggregate limits
  as the existing core. USTAR still has an 8 GiB minus one field limit.
* PAX records are limited to 64 KiB per extension, at most two million physical
  headers, one million logical members, and combined 128 MiB cumulative
  extension/name/entry allocation budget. Names are bounded to 4096 bytes and
  PAX and GNU long names must be valid UTF-8; no lossy conversion. Raw USTAR
  names remain unchanged and are subject to the existing strict destination
  path policy. No header record creates a visible file. End and entry padding
  checks and cooperative cancellation are retained. The bound does not promise
  an absolute process peak including allocator transients and application index.
* Global path/size records affect subsequent members; local values override
  global values and reset after the member. Only named recognized metadata
  keywords may be parsed as inert (uid, gid, uname, gname, timestamps, comment,
  charset). No permission, ownership, xattrs, ACLs or special metadata are
  restored. Empty structural path/size deletion and empty numeric/time metadata deletion, and unknown encoding/keywords,
  including sparse and link semantics, fail explicitly instead of guessing.
* All extraction still goes through the shared path/collision/byte limits,
  source provenance, staging, cancellation and no-replace publication.
  TAR verification remains structural: plain TAR does not authenticate
  or checksum file payloads. No false CRC success.

## Creation

The existing `tar-create` path remains USTAR and retains the same deterministic
basic header and regular-file data layout. New explicit `tar-create-pax`
creates PAX path/size records only when an ordinary file's name needs a
UTF-8 descriptor or exceeds USTAR name fields, or its size exceeds USTAR's
field. It preserves exact UTF-8 path bytes and uses the original validated
source plan, held inputs and staged publication. Ordinary ASCII USTAR
members retain byte-identical output. GNU creation and rich metadata/links
are not claimed. Neither mode changes the default ZIP commands.

## Independent native gate (not run)

1. Verify exact current-base ZIP and Parallel output/list/verify controls
   against the previously accepted native release on the same ordinary
   generated fixtures. Default and desktop native suites, strict Clippy
   and fmt on both hosts, no unrelated code or dependency changes.
2. Generate ordinary ASCII named-root folders, nested and empty dirs,
   empty files, 511/512/513-byte members, UTF-8 names and a path over USTAR
   fields with Python standard `tarfile` PAX/GNU and native `tar` supported
   format flags. No user data. Use exact manifest names, bytes and independent
   SHA/CRC oracle. Test native readers for new Quark USTAR and PAX output.
   Native USTAR encoding may require explicit UTF-8 charset; Mac native
   filesystem Unicode normalization is separately recorded, not silently
   equated. Quark/Python raw UTF-8 path and payload checks remain exact.
3. Exercise global/local PAX size/path precedence using ordinary regular
   entries with the native or Python positive fixture, including global path through list/preview, per-file reset,
   and native GNU long-name. Verify actual CLI list ordinals, bounded preview
   (hex, structural-only label), full verify and selected/full extraction.
4. Standard regular fixtures for unsupported rich metadata or ordinary
   symlink entries must report explicit refusal without publication.
   Pre-cancel, existing destination and staged rollback tests remain.
   Existing USTAR ordinary archive bytes must match prior release; optional
   PAX archive contents must match source. An over-8-GiB ordinary extension
   claim requires separately approved native large-file readback; absent
   that receipt, only small structural examples are validated.
5. No production/public changes before independent exact gate. No unsafe
   code, downloads or builds in this source-only stage.

Upstream format references: GNU tar manual appendix E, POSIX pax extended
header standard grammar and precedence. No competitor source code copied.

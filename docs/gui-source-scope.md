# Desktop source preview: supported scope

This document describes the tested source snapshot identified in [gui-source-manifest.json](gui-source-manifest.json), not a downloadable desktop build. The manifest pins the 191 files before this documentation-only update, including the exact Cargo lockfile. The separately published [CLI beta.2](https://github.com/mistaste/quark/releases/tag/v0.1.0-beta.2) retains its own corresponding source and narrower feature set.

| Format | Desktop source scope |
|---|---|
| ZIP / ZIP64 | Ordinary supported Store and Deflate entries: creation, listing/search, preview, CRC/size verification, staged extraction. |
| TAR | Supported ordinary USTAR/PAX/GNU regular-file and directory subset; structure and lengths, not a per-file payload CRC. |
| GZIP / TAR.GZ | Supported single-stream and ordinary compound profiles. |
| Zstandard / TAR.ZST | Optional stream feature; not included in the default CLI download. |
| RAR5 | Experimental, default-off. Read algorithm version 0 Store and compression methods 1–5 for admitted ordinary CRC-bearing files with a bounded dictionary; no filters, solid archives, encryption, multi-volume/split members, later algorithm versions, or unadmitted checksums. Listing checks metadata, not decoded payload CRC. Creation supports Store and Method 1; files smaller than 256 bytes are stored. Some archives may be larger. |
| 7z / encrypted archives | Not included in this source snapshot. |

The feature experimental-rar5-read enables the limited reader. The separate experimental-rar5-store adds Store creation; experimental-rar5-compressed adds Method 1 creation and implies the preceding features. These are developer-only experimental modes, not promises of general RAR compatibility.

The desktop uses native OS language preferences in supported order, with English fallback. Eleven locales cover the catalog: English, Russian, Ukrainian, Polish, German, French, Spanish, Portuguese, Turkish, Simplified Chinese, and Traditional Chinese. Technical diagnostics may remain in their original language.

## Correctness and release limits

The exact 191-file source snapshot (tree `cff9d455df553e30808a94536204925e1df46601`) passed locked/offline native tests, formatting and strict Clippy with Rust/Cargo/Clippy 1.89.0 on the development Mac (Apple silicon) and Windows (x64). The individual test-suite results are shown below; these profiles overlap, so they are not a count of distinct tests.

| Native source profile | macOS passed / ignored | Windows passed / ignored |
|---|---:|---:|
| Default | 262 / 3 | 254 / 3 |
| Desktop, optional Zstandard enabled | 296 / 3 | 288 / 3 |
| Desktop + experimental RAR5 reader | 323 / 6 | 315 / 6 |
| Desktop + experimental RAR5 Store writer | 324 / 6 | 316 / 6 |
| Desktop + experimental RAR5 Method 1 writer | 331 / 7 | 323 / 7 |

All five configurations had zero failing tests and passed strict Clippy on each host. Separate, explicitly selected native checks passed for active cancellation, source identity protection (including Windows held-input denial), strict single-file extraction/no-overwrite, and read-only OS language selection. Independent ordinary RAR5 Store/Method 1 payloads were compared by name, length, CRC and SHA-256 on both hosts; the Windows fixture included 27 entries, 24 regular files and 1,860,197 decoded bytes, with exact typed and native UnRAR/7-Zip extraction. The two generated RAR archives matched across hosts. These are scoped development-source checks, not full RAR compatibility or interactive visual QA.

No signed/notarized desktop release, installer, clean-host compatibility, complete GUI license/notice audit, or release-specific performance claim is made. Neither development GUI executable is approved for distribution: privacy and dependency, asset and native runtime notice reviews remain incomplete. No visible GUI launch was part of these native correctness gates.

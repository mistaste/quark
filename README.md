<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/quark-header-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/quark-header-light.svg">
    <img src="assets/quark-header-light.svg" width="520" alt="Quark — Native Archive Manager">
  </picture>
</p>
<p align="center"><strong>Archives that feel at home.</strong></p>
<p align="center">A native Rust archive manager for macOS and Windows, in early development.</p>
<p align="center">
  <a href="#download">Download CLI</a> · <a href="#build-from-source">Build</a> · <a href="#supported-scope">Formats</a> · <a href="#historical-development-benchmarks">Benchmarks</a> · <a href="#license">License</a>
</p>

## Download

**CLI beta.2 — developer preview**

- [macOS Apple silicon (arm64)](https://github.com/mistaste/quark/releases/download/v0.1.0-beta.2/quark-cli-v0.1.0-beta.2-macos-arm64.zip)
- [Windows x64](https://github.com/mistaste/quark/releases/download/v0.1.0-beta.2/quark-cli-v0.1.0-beta.2-windows-x64.zip)
- [Release notes, checksums and exact corresponding source](https://github.com/mistaste/quark/releases/tag/v0.1.0-beta.2)

The downloads are command-line tools, not the desktop app. The macOS executable is ad hoc signed, not Developer ID signed or notarized; Windows is unsigned and requires a compatible Microsoft Visual C++ v14 x64 runtime. Clean-system and older OS compatibility are not established. Do not disable platform security controls.

## Desktop source preview

The repository includes the native desktop workflow, Finder-inspired browsing, list/grid/columns and Gallery views, selection, search, preview, creation, verification, extraction, and optional experimental RAR5 support. The desktop selects the first supported OS-preferred language: English, Russian, Ukrainian, Polish, German, French, Spanish, Portuguese, Turkish, Simplified Chinese or Traditional Chinese, with English fallback.

**No downloadable desktop release is available.** The earlier screenshot below is a historical development preview with synthetic files; it does not depict the exact downloadable CLI or certify the current desktop source on either operating system.

<p align="center"><img src="assets/screenshots/mac-grid-interim.png" alt="Historical native macOS desktop development preview using synthetic test files"></p>

The exact development source snapshot passed native functional tests and strict Clippy with Rust 1.89 on both macOS (Apple silicon) and Windows (x64). These checks do not establish the behavior of a released GUI or replace interactive desktop, signing, installer and clean-host validation.

See [format coverage and validation scope](docs/gui-source-scope.md) and the [tested source snapshot inventory](docs/gui-source-manifest.json).

## Build from source

Use Rust 1.89 or newer, Cargo, and the native platform toolchain. The source workspace uses the committed lockfile.

```sh
cargo build -p quark-cli --locked --release
cargo run -p quark-cli --locked -- help
cargo test --workspace --no-default-features --locked
cargo clippy --workspace --all-targets --no-default-features --locked -- -D warnings
cargo run -p quark-desktop --features desktop --locked
# Optional Zstandard and TAR.ZST support in each source build:
cargo build -p quark-cli --features zstd-streams --locked --release
cargo run -p quark-desktop --features desktop,quark-app/zstd-streams --locked
# Optional experimental RAR5 read, Store and Method 1 creation:
cargo run -p quark-desktop --features desktop,experimental-rar5-compressed --locked
```

The desktop build is a developer preview, not an installer. Native signing, distribution and clean-host checks are separate release milestones. Do not disable your operating system's security controls to run development artifacts.

## Supported scope

- ZIP and ZIP64: creation, listing and search, CRC and size verification, and staged extraction to a new destination.
- Plain TAR: ordinary regular files/directories in the supported USTAR/PAX/GNU subset through explicit CLI routes. TAR structure and member lengths are checked; TAR does not provide a per-file payload CRC.
- GZIP and TAR.GZ: ordinary supported single-stream/compound CLI routes with explicit integrity and bounded compound handling. Zstandard and TAR.ZST require the optional `zstd-streams` CLI feature; check the exact built binary's help.
- Experimental desktop RAR5: ordinary single-volume, non-solid algorithm version 0 regular files/directories only. Feature-gated reader and separate Store/Method 1 creation. Full integrity verification requires reading the payload; listing is header-only. Encrypted, solid, multi-volume, filtered and other unsupported profiles are refused.
- 7z, encryption and unadmitted ZIP methods are not included in this source preview. The published CLI beta.2 includes neither RAR nor 7z.

See [compressed CLI profiles](docs/compressed-cli.md) and [TAR scope](docs/tar-foundation.md). The command line and desktop may expose different supported features.

## Extraction guarantees

Quark validates the archive and selected paths, stages output instead of silently overwriting existing destinations, and offers explicit per-file OS synchronization. Eligible ordinary unmarked multi-file ZIP extraction is OS-buffered by default. Power loss can lose recently written data and delayed writeback failures might not be reported. Marked archives, a single-file extraction, and creation retain stricter handling. Per-file sync is not a complete crash-recovery guarantee.

## Historical development benchmarks

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="assets/metric-large-create-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/metric-large-create-light.svg"><img src="assets/metric-large-create-light.svg" width="250" alt="13.4× large ZIP creation vs 7-Zip on Windows, 128 MiB text, historical differing size and compression settings"></picture>
  <picture><source media="(prefers-color-scheme: dark)" srcset="assets/metric-mixed-apple-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/metric-mixed-apple-light.svg"><img src="assets/metric-mixed-apple-light.svg" width="250" alt="11.9× mixed ZIP verification vs Apple UnZip on macOS, same canonical archive"></picture>
  <picture><source media="(prefers-color-scheme: dark)" srcset="assets/metric-mixed-winrar-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/metric-mixed-winrar-light.svg"><img src="assets/metric-mixed-winrar-light.svg" width="250" alt="5.8× mixed ZIP verification vs WinRAR on Windows, same canonical archive"></picture>
</p>

These are selected **historical development results, 24 December 2026**, not measurements of the published CLI beta.2 or this desktop source snapshot. The 128 MiB creation case used different compression settings and archive sizes; the verification cases used the same canonical archive. Quark was slower on several other operations. No universal speed multiplier is claimed.

| Historical workload | Quark | Comparison |
|---|---:|---|
| Windows, 512 × 4 KiB ZIP create | 182.919 ms | 7-Zip 68.295 ms (Quark 0.37×) |
| Windows, 512 × 4 KiB ZIP verify | 49.504 ms | 7-Zip 27.982 ms (Quark 0.57×) |
| Windows, mixed ZIP create | 255.778 ms | 7-Zip 209.187 ms (Quark 0.82×) |
| Windows, 128 MiB text ZIP create | 588.264 ms | WinRAR 551.132 ms (Quark 0.94×) |
| macOS, 512 × 4 KiB ZIP create | 50.078 ms | Apple Zip 41.986 ms (Quark 0.84×) |

See [all Windows results and conditions](docs/benchmarks-windows.md) and [all macOS results and conditions](docs/benchmarks.md), including archive sizes and strict extraction separately from buffered extraction. Windows RustyRAR results are a distinct historical snapshot; do not combine unmatched runs. Release-specific performance measurements will be published only with the exact build, fixture manifest, commands, output sizes and timing evidence.

## License

Quark's own software is licensed under GNU GPL v3 only; see [LICENSE](LICENSE). Third-party code and materials retain their original licenses. Existing notices are in the applicable crate directories under `third-party-notices`. The committed Cargo lockfile is not itself a complete binary distribution notice bundle. Signed/distributable binary packaging and its complete dependency and asset notice audit are separate release gates.

No automatic updater or production installer is included in this source preview. The desktop binary distribution notice audit and privacy review are not complete.

## Star History

<a href="https://www.star-history.com/?repos=mistaste%2Fquark&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=mistaste/quark&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=mistaste/quark&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=mistaste/quark&type=date&legend=top-left" />
 </picture>
</a>

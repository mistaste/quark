<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/quark-header-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/quark-header-light.svg">
    <img src="assets/quark-header-light.svg" width="520" alt="Quark — Native Archive Manager">
  </picture>
</p>
<p align="center"><strong>Archives that feel at home.</strong></p>
<p align="center">An early source preview of a native archive manager for macOS and Windows.</p>
<p align="center">
  <a href="#build-from-source">Build</a> · <a href="#supported-scope">Formats</a> · <a href="#historical-development-benchmarks">Benchmarks</a> · <a href="#license">License</a>
</p>

> [!NOTE]
> This repository is the early source preview. The interface shown below is a **separate development preview**, not the desktop build included in this source snapshot. No signed or notarized beta binaries are distributed yet.

<p align="center"><img src="assets/screenshots/mac-grid-interim.png" alt="Separate native macOS development UI preview displaying a synthetic showcase archive, not the released source-preview desktop"></p>
<p align="center"><sub>Actual macOS native development screenshot with synthetic test files. This later interface is not yet part of the source preview.</sub></p>

Quark is a native Rust archive manager under development for Windows x64 and macOS Apple silicon. This source preview includes the shared archive engine, command-line client, and desktop source. It does not claim the latest experimental desktop designs or a signed installable release.

## Build from source

Use Rust 1.89 or newer, Cargo, and the native platform toolchain. The source workspace uses the committed lockfile.

```sh
cargo build -p quark-cli --locked --release
cargo run -p quark-cli --locked -- help
cargo test --workspace --no-default-features --locked
cargo clippy --workspace --all-targets --no-default-features --locked -- -D warnings
cargo run -p quark-desktop --features desktop --locked
```

The desktop build is a developer preview, not an installer. Native signing, distribution and clean-host checks are separate release milestones. Do not disable your operating system's security controls to run development artifacts.

## Supported scope

- ZIP and ZIP64: creation, listing and search, CRC and size verification, and staged extraction to a new destination.
- Plain TAR: ordinary regular files/directories in the supported USTAR/PAX/GNU subset through explicit CLI routes. TAR structure and member lengths are checked; TAR does not provide a per-file payload CRC.
- GZIP and TAR.GZ: ordinary supported single-stream/compound CLI routes with explicit integrity and bounded compound handling. Zstandard and TAR.ZST require the optional `zstd-streams` CLI feature; check the exact built binary's help.
- RAR, 7z, encrypted, solid and multi-volume archives, and ZIP methods other than the supported Store/Deflate subset are not advertised as working production modes.

See [compressed CLI profiles](docs/compressed-cli.md) and [TAR scope](docs/tar-foundation.md). The command line and desktop may expose different supported features.

## Extraction guarantees

Quark validates the archive and selected paths, stages output instead of silently overwriting existing destinations, and offers explicit per-file OS synchronization. Eligible ordinary unmarked multi-file ZIP extraction is OS-buffered by default. Power loss can lose recently written data and delayed writeback failures might not be reported. Marked archives, a single-file extraction, and creation retain stricter handling. Per-file sync is not a complete crash-recovery guarantee.

## Historical development benchmarks

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="assets/metric-large-create-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/metric-large-create-light.svg"><img src="assets/metric-large-create-light.svg" width="250" alt="13.4× large ZIP creation vs 7-Zip on Windows, 128 MiB text, historical differing size and compression settings"></picture>
  <picture><source media="(prefers-color-scheme: dark)" srcset="assets/metric-mixed-apple-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/metric-mixed-apple-light.svg"><img src="assets/metric-mixed-apple-light.svg" width="250" alt="11.9× mixed ZIP verification vs Apple UnZip on macOS, same canonical archive"></picture>
  <picture><source media="(prefers-color-scheme: dark)" srcset="assets/metric-mixed-winrar-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/metric-mixed-winrar-light.svg"><img src="assets/metric-mixed-winrar-light.svg" width="250" alt="5.8× mixed ZIP verification vs WinRAR on Windows, same canonical archive"></picture>
</p>

These are selected **historical development results, 24 December 2026**, not tests of this source-preview build. The 128 MiB creation case used different compression settings and archive sizes; the verification cases used the same canonical archive. Quark was slower on several other operations. No universal speed multiplier is claimed.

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

No automatic updater or production installer is included in this source preview.

## Star History

<a href="https://www.star-history.com/?repos=mistaste%2Fquark&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=mistaste/quark&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=mistaste/quark&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=mistaste/quark&type=date&legend=top-left" />
 </picture>
</a>

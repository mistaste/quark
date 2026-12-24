# Quark — early source preview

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

## Performance

Historical development measurements showed both wins and losses against other archivers. Compression settings and archive sizes differ, and OS-buffered and strict extraction are not equivalent durability modes. This snapshot is not a claimed new record or a universal performance multiplier. Release-specific numbers will be published only with the exact build, test fixtures, commands, output sizes and timing evidence.

## License

Quark's own software is licensed under GNU GPL v3 only; see [LICENSE](LICENSE). Third-party code and materials retain their original licenses. Existing notices are in the applicable crate directories under `third-party-notices`. The committed Cargo lockfile is not itself a complete binary distribution notice bundle. Signed/distributable binary packaging and its complete dependency and asset notice audit are separate release gates.

No automatic updater or production installer is included in this source preview.

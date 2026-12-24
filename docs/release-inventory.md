# Offline release dependency inventory

This small developer tool records the **complete locked package inventory** and, optionally, a **target-filtered resolved Cargo dependency graph**. It does not identify which code or assets actually ship, validate SPDX syntax, evaluate license obligations, grant distribution permission, or generate a formally compliant SBOM. The project license, actual third-party notice bundle and linked/native component review remain separate release gates.

## Lock-only inventory

Use Python 3.11 or later (standard library only), Git and a clean tracked checkout. The tool reads the canonical `HEAD:Cargo.lock` blob, records its SHA-256 and the exact Git commit/tree IDs, and writes JSON to stdout. It runs no Cargo or network commands. A missing declaration is represented explicitly as unknown; no license is inferred from a package name.

```text
python tools/release_inventory.py --repo . > inventory-lock.json
python -m unittest discover -s tools -p test_release_inventory.py
```

The repository must be clean for tracked content. Keep generated inventory and raw captures outside the source checkout; untracked output is not part of the recorded tree. The JSON records public crates.io source identity, package IDs local to the report, versions and registry checksums where declared. Other registries and Git sources are classified but their locations are redacted, as are local/path identities. It does not include raw Cargo package IDs, manifest/target/license-file paths, source URLs beyond the allowlisted public registry, environment variables, or credentials. Custom/ambiguous sources need manual reconciliation. Registry checksums are copied declarations, not a hash verification of unpacked files.

## Capture the native resolver during the next reviewed build

Before the build cache is cleaned, capture from the same exact clean checkout and the same target/features used by the candidate. `cargo metadata` resolves dependencies for the workspace (including build and dev dependencies); target filtering narrows the resolver but still is not a linked binary inventory. Use native target `x86_64-pc-windows-msvc` on Windows or `aarch64-apple-darwin` on the verified arm64 Mac. These commands can reuse an already-populated offline cache; do not fetch or install tooling as part of inventory. If dependencies are unavailable offline, record a blocker rather than inventing metadata.

```text
cargo metadata --format-version 1 --locked --offline --filter-platform <target> --no-default-features --features quark-desktop/desktop > metadata.json
cargo tree --locked --offline --target <target> -p quark-desktop --features desktop -e normal > desktop-normal.txt
cargo tree --locked --offline --target <target> -p quark-cli --no-default-features -e normal > cli-normal.txt
cargo tree --locked --offline --target <target> -p quark-desktop --features desktop -e build,dev > desktop-build-dev.txt
cargo tree --locked --offline --target <target> -p quark-cli --no-default-features -e build,dev > cli-build-dev.txt
```

Save the exact capture commit (`git rev-parse HEAD`) and target alongside private raw evidence. Use UTF-8 redirection. Raw metadata/tree may include absolute machine paths or custom registry URLs; keep them local, not in Git or distribution packages. The tool accepts those existing files, includes their SHA-256 receipts without outputting their contents or paths, and requires the declared capture commit to equal the inventory checkout. Capture receipts establish the input bytes, not independent proof of the capture command or target filtering.

```text
python tools/release_inventory.py --repo . --metadata metadata.json --target <target> --root quark-desktop --root quark-cli --capture-commit <exact-commit> --tree-normal desktop-normal.txt --tree-normal cli-normal.txt --tree-build-dev desktop-build-dev.txt --tree-build-dev cli-build-dev.txt > inventory-target.json
```

For each root, `normal_resolved` follows normal dependency edges, including proc macros that are not necessarily runtime code. `build_reachable` includes build dependencies of normal-reachable packages and their normal/build dependencies. `root_dev_reachable` includes that workspace root's development dependencies and their normal/build dependencies; it does not recursively add arbitrary dependencies' dev-only trees. Groups may overlap. Component references map back to the entire locked inventory. Sanitized package-to-package edges retain their normal/build/dev class; edges with unknown or ambiguous endpoints are counted separately. The tool reports ambiguous/unmatched resolver identities and unknown dependency edges; do not interpret an incomplete graph as proof of absence. Metadata license expressions are declarations only, not verified SPDX syntax or reviewed license text. Historical slash-separated declarations are retained only for the known expressions in the preliminary inventory; unusual declarations remain unresolved. A declared license-file flag is not evidence that its contents were inspected. Vendor-specific/custom source metadata may require separate review.

## Distribution checks still required

For each reviewed native candidate, inspect the actual dependency license/notice texts, distinguish normal/proc-macro/build-only/dev components, and audit linked native libraries plus embedded fonts, shaders, images and generated assets. Resolve missing and ambiguous notices with their exact source/version. Do not silently exclude flagged items. Prepare reviewed platform-specific third-party notices and an actual component/dependency manifest only after checking the precise shipping files. Establish the owner's own product licensing decision separately. Include reviewed notices in the portable archive and app bundle resources, then verify the contents and checksums of the staged package. Keep native signing, notarization, installer verification and clean-system UX acceptance gates unchanged.

For build reproducibility, retain the exact source tree/lock hash, target, compiler/toolchain and SDK versions, build commands/features, compiler flags, staged binary and package digests. Record build-specific generated/native inputs without publishing private paths or secrets. Compare independently repeated clean builds on the same reviewed target before claiming reproducibility. This inventory alone cannot establish it, validate the source checksums, or clear distribution rights.

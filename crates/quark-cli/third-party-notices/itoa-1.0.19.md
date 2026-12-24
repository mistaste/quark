# itoa 1.0.19

Fast integer primitive to string conversion, by David Tolnay, as declared in
the original package manifest. Upstream: https://github.com/dtolnay/itoa.
Original package from crates.io, SHA-256
`3bd1574e617a9a6c1f8f8181bd7e841e1f20e4277607ef28945765188d6284d4`.
Declared license: MIT OR Apache-2.0. The accompanying two texts are copied
verbatim from the exact locked package:

- `itoa-1.0.19-LICENSE-MIT.txt`: SHA-256 `23f18e03dc49df91622fe2a76176497404e46ced8a715d9d2b67a7446571cca3`.
- `itoa-1.0.19-LICENSE-APACHE.txt`: SHA-256 `62c7a1e35f56406896d7aa7ca52d0cc0d272ac022b5d2796e7d6905db8a3636a`.

The only new direct dependency edge is from the CLI. Quark calls the safe
bounded integer formatting API; the upstream crate has internal unsafe
implementation code. No upstream source was modified. These records
preserve the package attribution and license texts, not a complete linked
binary notice inventory, legal conclusion or assurance assessment.

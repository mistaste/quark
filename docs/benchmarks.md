# Historical ZIP benchmark: 24 December 2026

This is a development snapshot on one Apple M4 macOS test machine. The separate development log identifies the test Mac as Apple M4; exact RAM is not retained in this benchmark's preregistration. The measured binaries were pinned and verified before testing. No result is represented as a current or public release.

- Apple Zip 3.0: normal level 6, recursive, quiet CLI. Apple UnZip 6.00: native test and extraction.
- Quark: standard Balanced ZIP creation; normal verification/extraction. Strict extraction was recorded separately. Normal extraction for eligible unmarked multi-file archives uses OS-buffered writes; strict extraction synchronizes each file. Archive creation and single-file extraction preserve synchronization.
- One warm-up followed by three rotated, measured whole CLI invocations per variant. Median of those three timings, in milliseconds. Fresh CLI processes, no OS-cache purge, low process priority; not cold-disk or foreground-latency results.
- 84 invocations, 63 measured, across the nine operation/workload combinations and three strict extraction controls. Every output archive/extracted member was checked for sizes, CRC/SHA and count; native UnZip tested generated ZIPs.
- Small: 512 files of 4 KiB each. Mixed: 16 files totalling 32,854,268 bytes (text, random bytes, valid PNG, gzip). Large: one 128 MiB repetitive report-text file.
- Creation used the same logical inputs, but compression implementations, archive metadata and durability guarantees differ. It is not an equal-byte or equal-durability comparison. Verification and extraction used the identical canonical ZIP within each workload on this host.
- No independent Windows or competitor comparison is asserted on this page. No p95, power, RAM, cross-device or universal performance claims.

| Workload | Operation | Quark (ms) | Apple (ms) | Apple / Quark | Quark archive bytes | Apple archive bytes | Quark strict (ms) |
|---|---|---:|---:|---:|---:|---:|---:|
| Small | Create | 50.078 | 41.986 | 0.838 | 410,902 | 447,704 | — |
| Small | Verify | 10.580 | 15.073 | 1.425 | 420,940 | 420,940 | — |
| Small | Extract | 88.474 | 99.641 | 1.126 | 420,940 | 420,940 | 1,306.093 |
| Mixed | Create | 330.307 | 710.102 | 2.150 | 25,699,395 | 25,802,309 | — |
| Mixed | Verify | 15.092 | 179.773 | 11.912 | 25,805,846 | 25,805,846 | — |
| Mixed | Extract | 24.305 | 210.481 | 8.660 | 25,805,846 | 25,805,846 | 83.723 |
| Large | Create | 650.414 | 2,120.799 | 3.261 | 19,211,870 | 21,023,005 | — |
| Large | Verify | 232.311 | 708.884 | 3.051 | 21,034,688 | 21,034,688 | — |
| Large | Extract | 319.169 | 826.219 | 2.589 | 21,034,688 | 21,034,688 | 299.715 |


A ratio above 1 means the Apple tool took longer; below 1 means Quark took longer. In this snapshot, small ZIP creation was slower in Quark. The two extraction modes have different durability characteristics, so the normal and strict results are intentionally separate. In particular, strict small-file extraction took 1,306.093 ms against Apple UnZip at 99.641 ms (0.076× by elapsed-time ratio); this comparison does not establish equivalent durability. The benchmark used only synthetic fixtures.

The CSV accompanying this note contains aggregate medians rather than internal command lines, source locations, or private commit metadata. This is an evidence summary, not an independent reproducibility package.

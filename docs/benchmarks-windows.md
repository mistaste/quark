# Historical Windows ZIP benchmarks: 24 December 2026

Both scorecards are from one Ryzen 7 7800X3D Windows development machine. They use different Quark development snapshots, so comparisons between competitors are valid only within each scorecard. No public release is represented.

## Snapshot A: Quark, 7-Zip 26.05 and WinRAR 7.20

120 warm/timed CLI invocations, 90 measured. One warm-up, three rotated fresh-process measurements per variant, median wall time, warm filesystem. CPU load guarded; no cold-disk or high-tail latency claim. Normal creation settings: Quark Balanced, 7-Zip ZIP Deflate -mx=5 and WinRAR ZIP -m3. Compression ratios, implementation, metadata and native durability differ. Verification and extraction use identical canonical ZIP bytes for every tool per workload. Every generated archive was independently checked using member CRC/SHA/count and native 7-Zip; extraction verified full member hashes and counts. Small = 512 × 4 KiB; mixed = 16 files / 32,854,268 bytes; large = 128 MiB text.

| Workload | Operation | Quark ms | 7-Zip ms | WinRAR ms | 7-Zip / Q | WinRAR / Q | Q archive bytes | 7-Zip archive bytes | WinRAR archive bytes | Q strict extract ms |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Small | Create | 182.919 | 68.295 | 189.554 | 0.37× | 1.04× | 410,902 | 412,860 | 424,257 | — |
| Small | Verify | 49.504 | 27.982 | 88.044 | 0.57× | 1.78× | 420,940 | 420,940 | 420,940 | — |
| Small | Extract | 158.835 | 165.091 | 281.607 | 1.04× | 1.77× | 420,940 | 420,940 | 420,940 | 186.604 |
| Mixed | Create | 255.778 | 209.187 | 252.595 | 0.82× | 0.99× | 25,699,395 | 25,635,127 | 25,741,833 | — |
| Mixed | Verify | 23.515 | 42.288 | 136.465 | 1.80× | 5.80× | 25,805,846 | 25,805,846 | 25,805,846 | — |
| Mixed | Extract | 29.687 | 58.621 | 151.281 | 1.97× | 5.10× | 25,805,846 | 25,805,846 | 25,805,846 | 34.975 |
| Large | Create | 588.264 | 7,892.840 | 551.132 | 13.42× | 0.94× | 19,211,870 | 18,010,093 | 19,902,346 | — |
| Large | Verify | 139.655 | 256.565 | 272.746 | 1.84× | 1.95× | 21,034,688 | 21,034,688 | 21,034,688 | — |
| Large | Extract | 205.996 | 290.551 | 303.014 | 1.41× | 1.47× | 21,034,688 | 21,034,688 | 21,034,688 | 207.263 |


Quark is slower than 7-Zip for small creation, small verification and mixed creation; slower than WinRAR for mixed and large creation on these data. The large-creation result is particularly dependent on the text fixture and different compression sizes. Quark was faster than 7-Zip on it but slower than WinRAR. The same-operation comparison is not an equal-compression-ratio or equal-durability result.

## Snapshot B: Quark and RustyRAR 0.3.1

112 warm/timed invocations, 84 measured, fixed one warm-up and three measured samples per variant. Original sources and independent canonical ZIPs were checked; creation archives were independently verified for data and archive structure, including CRC, SHA, count and native 7-Zip; extraction compared full output bytes and paths. Small, mixed and large as above; moderate = 128 × 1 MiB. Default ordinary Quark creation is shown; its explicit Parallel creation time is included separately. Parallel archive output was byte-identical to the ordinary output. The tested RustyRAR writes directly and flushes; Quark's staged publication and source checks differ. Neither mode is asserted to have equivalent durability or security guarantees.

| Workload | Operation | Quark ms | RustyRAR ms | RustyRAR / Q | Q archive bytes | RustyRAR archive bytes | Q Parallel create ms |
|---|---|---:|---:|---:|---:|---:|---:|
| Small | Create | 176.779 | 55.916 | 0.32× | 410,902 | 392,181 | 135.285 |
| Small | Verify | 46.644 | 31.640 | 0.68× | 420,940 | 420,940 | — |
| Small | Extract | 158.706 | 348.492 | 2.20× | 420,940 | 420,940 | — |
| Mixed | Create | 252.097 | 423.009 | 1.68× | 25,699,395 | 25,793,385 | 259.167 |
| Mixed | Verify | 21.890 | 34.253 | 1.56× | 25,805,846 | 25,805,846 | — |
| Mixed | Extract | 30.438 | 56.398 | 1.85× | 25,805,846 | 25,805,846 | — |
| Large | Create | 593.245 | 993.247 | 1.67× | 19,211,870 | 20,790,186 | 587.410 |
| Large | Verify | 138.831 | 129.596 | 0.93× | 21,034,688 | 21,034,688 | — |
| Large | Extract | 205.720 | 130.448 | 0.63× | 21,034,688 | 21,034,688 | — |
| Moderate | Create | 870.394 | 1,419.349 | 1.63× | 76,831,261 | 77,574,080 | 870.938 |
| Moderate | Verify | 44.450 | 102.360 | 2.30× | 77,686,835 | 77,686,835 | — |
| Moderate | Extract | 77.662 | 111.936 | 1.44× | 77,686,835 | 77,686,835 | — |


Quark ordinary mode wins 8 of the 12 measured operation/workload cells and loses 4. The losses are small creation and verification, and large single-file verification and extraction. This is a finite synthetic benchmark, not proof Quark is generally faster. The ratios in both tables divide competitor median wall time by ordinary Quark median wall time; below 1 means Quark took longer.

Quark default unmarked multi-file extraction is buffered where eligible. Strict per-file synchronization has a different durability contract and is separately recorded in snapshot A. No universal speed, equal compression ratio, identical safety guarantees, p95, system-wide memory or cold-disk claim is made. The accompanying CSV is a sanitized aggregate table, not an independent reproducibility package. No private command paths or source history are included.

Project reference: [RustyRAR](https://github.com/Sujalx77/Rustyrar).

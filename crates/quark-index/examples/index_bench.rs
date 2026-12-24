//! In-memory archive metadata only; excludes ZIP parsing, disk IO, GUI and input generation.
use quark_index::{Index, Limits};
use std::hint::black_box;
use std::time::Instant;

const N: usize = 200_000;
const WARM: usize = 3;
const RUNS: usize = 21;

fn fixture(dirs: usize, shuffled: bool) -> Vec<(u64, Vec<u8>, bool)> {
    let mut order = (0..N).collect::<Vec<_>>();
    if shuffled {
        let mut state = 0x1234abcd_u64;
        for i in (1..N).rev() {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            order.swap(i, (state >> 16) as usize % (i + 1));
        }
    }
    order
        .into_iter()
        .map(|i| {
            let path = format!("project/src/mod_{:06}/asset_{i:06}.rs", i / (N / dirs));
            (i as u64, path.into_bytes(), false)
        })
        .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("dataset,run,build_ms,retained_bytes,search_ms,search_matches");
    for (label, dirs, shuffled) in [
        ("grouped_2k", 2000, false),
        ("shuffled_2k", 2000, true),
        ("shuffled_100k", 100_000, true),
    ] {
        let data = fixture(dirs, shuffled);
        for run in 0..WARM + RUNS {
            let start = Instant::now();
            let index = Index::build(
                data.iter().map(|(id, path, d)| (*id, path.as_slice(), *d)),
                Limits::default(),
            )?;
            let build_ms = start.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(index.entry_count(), N);
            assert_eq!(index.node_count(), N + dirs + 3);
            let start = Instant::now();
            let search = index.search("asset_123", 1001)?;
            let search_ms = start.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(search.nodes.len(), 1000);
            assert!(!search.truncated);
            black_box(&search);
            if run >= WARM {
                println!(
                    "{label},{},{build_ms:.3},{},{search_ms:.3},{}",
                    run - WARM + 1,
                    index.retained_bytes(),
                    search.nodes.len()
                );
            }
        }
    }
    Ok(())
}

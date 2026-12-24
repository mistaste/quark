//! Warm list-page ordering of ordinary synthetic file names; no archive or disk I/O.
use quark_index::{Index, Limits, SortOrder};
use std::hint::black_box;
use std::time::Instant;

const WARM: usize = 3;
const RUNS: usize = 21;
const PAGE: usize = 256;

fn fixture(count: usize, shuffled: bool) -> Vec<(u64, Vec<u8>, bool)> {
    let mut order: Vec<usize> = (0..count).collect();
    if shuffled {
        let mut state = 0x1234abcd_u64;
        for i in (1..count).rev() {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            order.swap(i, (state >> 16) as usize % (i + 1));
        }
    }
    order
        .into_iter()
        .map(|i| {
            let name = if i % 10 == 0 {
                format!("Café_{i:06}.txt")
            } else {
                format!("asset_{i:06}.jpg")
            };
            (i as u64, name.into_bytes(), false)
        })
        .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("count,shuffled,offset,run,baseline_ms,page_ms,retained_bytes");
    for count in [2_000, 10_000, 100_000, 200_000] {
        for shuffled in [false, true] {
            let data = fixture(count, shuffled);
            let index = Index::build(
                data.iter()
                    .map(|(id, name, dir)| (*id, name.as_slice(), *dir)),
                Limits::default(),
            )?;
            let root = index.root();
            let sort = SortOrder::NameAscending;
            for offset in [0, PAGE, count / 2, count - PAGE] {
                let end = (offset + PAGE).min(count);
                for run in 0..WARM + RUNS {
                    let baseline = || -> Result<_, Box<dyn std::error::Error>> {
                        let t = Instant::now();
                        let full = index.sorted_children(root, sort)?;
                        let ms = t.elapsed().as_secs_f64() * 1000.0;
                        Ok((full, ms))
                    };
                    let candidate = || -> Result<_, Box<dyn std::error::Error>> {
                        let t = Instant::now();
                        let page = index.sorted_children_range(root, sort, offset..end)?;
                        let ms = t.elapsed().as_secs_f64() * 1000.0;
                        Ok((page, ms))
                    };
                    let ((full, base_ms), (page, page_ms)) = if run % 2 == 0 {
                        (baseline()?, candidate()?)
                    } else {
                        let page = candidate()?;
                        (baseline()?, page)
                    };
                    assert_eq!(full.len(), count);
                    assert_eq!(page, &full[offset..end]);
                    black_box(&page);
                    if run >= WARM {
                        println!(
                            "{count},{shuffled},{offset},{},{base_ms:.6},{page_ms:.6},{}",
                            run - WARM + 1,
                            index.retained_bytes()
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

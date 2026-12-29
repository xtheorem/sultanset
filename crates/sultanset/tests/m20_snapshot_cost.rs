//! Opening and query costs. Prints CSV and checks answers, not times.
//! cargo test --release --features snapshots --test m20_snapshot_cost -- --ignored --nocapture
#![cfg(feature = "snapshots")]
use std::{hint::black_box, time::Instant};
use sultanset::{
    Domain, Set,
    snapshot::{IndexLimits, InventoryIndex, InventoryView, Limits, decode, encode},
};

fn mix(i: u64) -> u64 {
    let mut z = i.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z ^ (z >> 27)
}

/// Median nanoseconds of nine runs.
fn time<T>(mut f: impl FnMut() -> T) -> f64 {
    let mut runs: Vec<_> = (0..9)
        .map(|_| {
            let t = Instant::now();
            black_box(f());
            t.elapsed().as_nanos() as f64
        })
        .collect();
    runs.sort_by(f64::total_cmp);
    runs[4]
}

#[test]
#[ignore = "measurement"]
fn cost() {
    const PROBES: usize = 20_000;
    let d = Domain::new(1024).unwrap();
    let limits = Limits {
        max_bytes: usize::MAX,
        max_key_bytes: usize::MAX,
        ..Limits::default()
    };
    println!(
        "shape,members,wire,expanded,budget,index,view_open_us,index_open_us,restore_us,\
         scan_probe_ns,index_probe_ns,restored_probe_ns,select_ns"
    );
    for (shape, n) in [
        ("clustered", 20_000usize),
        ("clustered", 200_000),
        ("scattered", 200_000),
    ] {
        // Clustered keys vary in five middle bytes. Scattered ones vary everywhere.
        let mut rows: Vec<[u8; 128]> = (0..n as u64)
            .map(|i| {
                let mut key = [0x5a; 128];
                if shape == "clustered" {
                    key[90..95].copy_from_slice(&mix(i).to_be_bytes()[..5]);
                } else {
                    for (j, word) in key.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                        *word = mix(i * 16 + j as u64 + 1).to_be_bytes();
                    }
                }
                key
            })
            .collect();
        rows.sort_unstable();
        rows.dedup();
        let set = Set::from_sorted_bytes(d, rows.concat()).unwrap();
        let wire = encode(&set, limits).unwrap();
        // Half members, half keys with a changed last byte.
        let probes: Vec<_> = (0..PROBES)
            .map(|i| {
                let mut key = rows[mix(i as u64 + 77) as usize % rows.len()];
                key[127] ^= (i % 2) as u8;
                key
            })
            .collect();
        let view = InventoryView::new(&wire, limits).unwrap();
        let view_open = time(|| InventoryView::new(&wire, limits).unwrap().len());
        let restore = time(|| decode(&wire, limits).unwrap());
        let few = 40;
        let scan = time(|| {
            let hit = |k: &&[u8; 128]| view.contains_bytes(&k[..]).unwrap();
            assert_eq!(probes[..few].iter().filter(hit).count(), few / 2);
        }) / few as f64;
        let restored = time(|| {
            let hit = |k: &&[u8; 128]| set.contains_bytes(&k[..]).unwrap();
            assert_eq!(probes.iter().filter(hit).count(), PROBES / 2);
        }) / PROBES as f64;
        for budget in [4 << 10, 64 << 10, 1 << 20] {
            let options = IndexLimits {
                max_bytes: usize::MAX,
                max_index_bytes: budget,
            };
            let open = time(|| InventoryIndex::new(&wire, options).unwrap().len());
            let index = InventoryIndex::new(&wire, options).unwrap();
            let probe = time(|| {
                let hit = |k: &&[u8; 128]| index.contains_bytes(&k[..]).unwrap();
                assert_eq!(probes.iter().filter(hit).count(), PROBES / 2);
            }) / PROBES as f64;
            let select = time(|| {
                for i in 0..PROBES {
                    black_box(index.select(mix(i as u64) % rows.len() as u64).unwrap());
                }
            }) / PROBES as f64;
            println!(
                "{shape},{},{},{},{budget},{},{:.0},{:.0},{:.0},{scan:.0},{probe:.0},{restored:.0},{select:.0}",
                rows.len(),
                wire.len(),
                rows.len() * 128,
                index.index_bytes(),
                view_open / 1e3,
                open / 1e3,
                restore / 1e3,
            );
        }
    }
}

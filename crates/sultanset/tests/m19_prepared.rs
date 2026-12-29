//! M19 differential tests for skewed sparse intersections, range clipping,
//! batched chunk search, mixed Flat-vs-Blocks counts, and skewed directories.
//!
//! Universe: full `u32` (0..=u32::MAX). Membership: explicit distinct keys.
//! Every `Prepared32::intersection_count` call is checked in both operand
//! orders against an independent two-pointer merge over sorted `Vec<u32>`.
use sultanset::Prepared32;

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u32) -> u32 {
        (((self.next_u64() >> 32) * u64::from(n)) >> 32) as u32
    }
}

fn oracle(a: &[u32], b: &[u32]) -> usize {
    let (mut i, mut j, mut count) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                count += 1;
                i += 1;
                j += 1;
            }
        }
    }
    count
}

fn verify_pair(label: &str, a: &[u32], b: &[u32]) {
    let pa = Prepared32::from_sorted(a).unwrap();
    let pb = Prepared32::from_sorted(b).unwrap();
    let expected = oracle(a, b);
    assert_eq!(pa.intersection_count(&pb), expected, "{label} (a & b)");
    assert_eq!(pb.intersection_count(&pa), expected, "{label} (b & a)");
    assert_eq!(pa.intersection_count(&pa), a.len(), "{label} (a & a)");
    assert_eq!(pb.intersection_count(&pb), b.len(), "{label} (b & b)");
}

fn make_multi_block(blocks: u32, mut per_block: impl FnMut(u32) -> Vec<u16>) -> Vec<u32> {
    let mut out = Vec::new();
    for blk in 0..blocks {
        let base = blk << 16;
        let mut lows = per_block(blk);
        lows.sort_unstable();
        lows.dedup();
        out.extend(lows.into_iter().map(|lo| base | u32::from(lo)));
    }
    out
}

#[test]
fn m19_skew_ratios_and_batch_remainders() {
    // 16 blocks keeps allowance = 512 words so spread lists up to 2,000/block
    // stay Lows::List, exercising every array::count and x86::skewed path.
    let mut rng = Rng(0x1900_0001);
    let long = make_multi_block(16, |_| {
        let mut v = Vec::with_capacity(1600);
        while v.len() < 1600 {
            v.push(rng.below(65536) as u16);
            if v.len() == 1600 {
                v.sort_unstable();
                v.dedup();
            }
        }
        v
    });
    // Include leading zero and u16::MAX in block 0, plus partial batch sizes
    // modulo 4 (1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 23, 24, 25, 31, 32, 33, ...).
    for &na in &[
        1usize, 2, 3, 4, 5, 6, 7, 8, 9, 12, 15, 16, 17, 23, 24, 25, 31, 32, 33, 48, 63, 64, 65,
        100, 200, 267, 400, 533, 800, 1200, 1600,
    ] {
        let short = make_multi_block(16, |blk| {
            let mut v = Vec::with_capacity(na);
            if blk == 0 {
                v.push(0);
                if na >= 2 {
                    v.push(u16::MAX);
                }
            }
            while v.len() < na {
                v.push(rng.below(65536) as u16);
                if v.len() >= na {
                    v.sort_unstable();
                    v.dedup();
                }
            }
            v
        });
        verify_pair(&format!("skew {na}x1600"), &short, &long);
    }
}

#[test]
fn m19_range_clipping_and_clustered_adversarial() {
    let mut rng = Rng(0x1900_0002);
    let long = make_multi_block(16, |_| {
        let mut v: Vec<u16> = (0..1536).map(|i| (i * 42 + 7) as u16).collect();
        v[0] = 0;
        *v.last_mut().unwrap() = u16::MAX;
        v
    });

    // Front, middle, tail, exact-gap (empty after clip), and clipped-shorter-than-s.
    let windows: [(&str, u32, u32, usize); 9] = [
        ("front_tiny", 0, 500, 40),
        ("front_swap", 0, 2000, 200),
        ("mid_narrow", 30_000, 32_000, 80),
        ("tail_last_rem", 65_200, 65_536, 40),
        ("tail_wide", 58_000, 65_536, 150),
        ("gap_between_keys", 10, 40, 20),
        ("single_boundary_0", 0, 1, 1),
        ("single_boundary_max", 65_535, 65_536, 1),
        ("quarter_edge", 16_300, 49_200, 300),
    ];
    for (name, lo, hi, count) in windows {
        let span = (hi - lo) as usize;
        let take = count.min(span);
        let short = make_multi_block(16, |_| {
            let mut v = Vec::with_capacity(take);
            while v.len() < take {
                v.push((lo + rng.below(hi - lo)) as u16);
                if v.len() >= take {
                    v.sort_unstable();
                    v.dedup();
                }
            }
            v
        });
        verify_pair(name, &short, &long);
    }

    // Force clipped `l` to become shorter than `s` (triggers swap after clipping).
    let sparse_long = make_multi_block(16, |_| {
        let mut v: Vec<u16> = (0..100).map(|i| i * 10).collect();
        v.push(30_000);
        v.push(30_050);
        v.extend((0..100).map(|i| 60_000 + i * 10));
        v
    });
    let dense_mid = make_multi_block(16, |_| (30_000..30_120).collect());
    verify_pair("clipped_l_shorter_than_s", &dense_mid, &sparse_long);
}

#[test]
fn m19_mixed_flat_vs_blocks_dense_and_sparse_dirs() {
    let mut rng = Rng(0x1900_0003);

    // Dense directory of List blocks (highs 10..26).
    let mut dense_list_blocks = Vec::new();
    for h in 10u32..26 {
        for i in 0..400u32 {
            dense_list_blocks.push((h << 16) | (i * 150 + (h % 7)));
        }
    }

    // Sparse directory of List blocks (non-contiguous highs).
    let mut sparse_list_blocks = Vec::new();
    for h in [2u32, 7, 19, 100, 101, 500, 65_534, 65_535] {
        for i in 0..300u32 {
            sparse_list_blocks.push((h << 16) | (i * 200 + 3));
        }
    }

    // Dense directory of full Bits blocks + trimmed Bits blocks.
    let mut dense_bits_blocks = Vec::new();
    for h in 4u32..8 {
        for i in 0..16_000u32 {
            dense_bits_blocks.push((h << 16) | (i * 4 + (h & 3)));
        }
    }
    let mut trimmed_bits_blocks = Vec::new();
    for h in [0u32, 3, 9, 15] {
        for i in 0..2_000u32 {
            trimmed_bits_blocks.push((h << 16) | (20_000 + i * 2));
        }
    }

    // Flat sets: len <= 32, and len < groups * 8 (including >64 keys in one block
    // combined with many isolated blocks so Flat chunked-64 path is also exercised).
    let flat_small: Vec<u32> = (0..28)
        .map(|i| ((i % 30) << 16) | (rng.below(65536)))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let flat_one_per_blk: Vec<u32> = (0u32..32).map(|h| (h << 16) | (h * 150 + 1)).collect();
    let flat_6_per_blk = make_multi_block(20, |h| {
        (0..6).map(|k| (k * 10_000 + h * 13) as u16).collect()
    });
    // Force Flat with a 90-key group in one prefix (requires groups > len / 8, so 20 isolated highs).
    let mut flat_big_group: Vec<u32> = (0..90u32).map(|i| (12 << 16) | (i * 300)).collect();
    for h in 100..130u32 {
        flat_big_group.push((h << 16) | 7);
    }
    flat_big_group.sort_unstable();

    let flats = [
        ("flat_small", &flat_small),
        ("flat_1per", &flat_one_per_blk),
        ("flat_6per", &flat_6_per_blk),
        ("flat_big_group", &flat_big_group),
    ];
    let blocks = [
        ("dense_list", &dense_list_blocks),
        ("sparse_list", &sparse_list_blocks),
        ("dense_bits", &dense_bits_blocks),
        ("trimmed_bits", &trimmed_bits_blocks),
    ];
    for (fnm, f) in flats {
        for (bnm, b) in blocks {
            verify_pair(&format!("{fnm}_vs_{bnm}"), f, b);
        }
    }
}

#[test]
fn m19_skewed_directories_dense_and_sparse() {
    let mut rng = Rng(0x1900_0004);
    // Dense 512-block directory (highs 100..612).
    let mut dense_512 = Vec::new();
    for h in 100u32..612 {
        for k in 0..40u32 {
            dense_512.push((h << 16) | (k * 1000 + (h % 5)));
        }
    }
    // Sparse 512-block directory (every 3rd high).
    let mut sparse_512 = Vec::new();
    for i in 0..512u32 {
        let h = i * 3 + 10;
        for k in 0..40u32 {
            sparse_512.push((h << 16) | (k * 1000 + (h % 5)));
        }
    }
    // Small block directories hitting before, inside, and after the large span.
    let small_highs: [&[u32]; 4] = [
        &[0, 1, 50, 99, 100, 250, 611, 612, 900, 65_535],
        &[10, 13, 19, 100, 310, 1543, 1546, 2000],
        &[0, 1, 2, 3, 4, 5, 6, 7],
        &[65_000, 65_100, 65_200, 65_535],
    ];
    for (idx, highs) in small_highs.iter().enumerate() {
        let mut small = Vec::new();
        for &h in *highs {
            for k in 0..32u32 {
                small.push((h << 16) | (k * 1000 + (rng.below(6))));
            }
        }
        small.sort_unstable();
        small.dedup();
        verify_pair(&format!("dir_dense_{idx}"), &small, &dense_512);
        verify_pair(&format!("dir_sparse_{idx}"), &small, &sparse_512);
    }
}

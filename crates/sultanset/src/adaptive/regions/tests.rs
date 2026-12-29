//! Direct overlap against a sorted-list model that knows nothing about
//! leaves. The model merges two key lists. The reference timing is the
//! fallback this replaces: enumerate one set and probe the other.
use super::{Kind, Plan, Regions};
use std::collections::BTreeSet;

type Keys = BTreeSet<Vec<u8>>;

fn build(width: usize, keys: &Keys) -> Regions {
    let raw = keys.iter().flatten().copied().collect::<Vec<_>>();
    Plan::search(&raw, width)
        .unwrap()
        .build(&raw, width, usize::MAX)
        .unwrap()
}

fn wide(width: usize, head: u8, x: u64) -> Vec<u8> {
    let mut key = vec![head; width];
    let n = width.min(8);
    key[width - n..].copy_from_slice(&x.to_be_bytes()[8 - n..]);
    key
}

fn set(width: usize, head: u8, xs: impl IntoIterator<Item = u64>) -> Keys {
    xs.into_iter().map(|x| wide(width, head, x)).collect()
}

fn kinds(r: &Regions) -> String {
    r.entries
        .iter()
        .map(|e| match e.kind {
            Kind::Suffix(_) => 'S',
            Kind::Bitmap(_) => 'B',
            Kind::Progression(_) => 'P',
        })
        .collect()
}

fn check(width: usize, a: &Keys, b: &Keys) -> (String, String) {
    let (x, y) = (build(width, a), build(width, b));
    let expected = a.intersection(b).count();
    assert_eq!(x.overlap(&y), expected, "{} {}", kinds(&x), kinds(&y));
    assert_eq!(y.overlap(&x), expected, "{} {}", kinds(&y), kinds(&x));
    assert_eq!(x.overlap(&x), a.len());
    assert_eq!(x.overlap(&build(width, a)), a.len());
    (kinds(&x), kinds(&y))
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[test]
fn every_pair_of_small_subsets() {
    let sets: Vec<_> = (0..256u32)
        .map(|bits| {
            set(
                1,
                0,
                (0..8).filter(|i| bits & (1 << i) != 0).map(|i| i * 31),
            )
        })
        .collect();
    let built: Vec<_> = sets.iter().map(|s| build(1, s)).collect();
    for (i, x) in built.iter().enumerate() {
        for (j, y) in built.iter().enumerate() {
            assert_eq!(x.overlap(y), (i & j).count_ones() as usize, "{i} {j}");
        }
    }
}

#[test]
fn progressions_meet_by_residue() {
    let cases = [
        (0, 6, 500, 3, 10, 400),
        (5, 6, 500, 0, 10, 400),
        (1, 6, 500, 0, 10, 400),
        (7, 1, 9000, 1000, 13, 300),
        (0, 12345, 4000, 12345 * 3999, 7, 5000),
        (u64::MAX - 5000 * 3, 3, 5001, u64::MAX - 5000 * 7, 7, 5001),
        (9, 1 << 62, 3, 9, (1 << 62) + 1, 2),
        (0, u64::MAX / 3, 4, 1, u64::MAX / 3 - 1, 3),
        (100, 4, 50, 300, 4, 50),
        (100, 4, 50, 304, 4, 50),
    ];
    for width in [8, 16] {
        for (a, s, n, b, t, m) in cases {
            let x = set(width, 9, (0..n).map(|i| a + i * s));
            let y = set(width, 9, (0..m).map(|i| b + i * t));
            assert_eq!(check(width, &x, &y), ("P".into(), "P".into()));
        }
    }
    // Equal low words under different upper bytes share nothing.
    let x = set(16, 3, (0..900).map(|i| i * 5));
    let y = set(16, 4, (0..900).map(|i| i * 5));
    assert_eq!(build(16, &x).overlap(&build(16, &y)), 0);
}

#[test]
fn bitmaps_shift_stride_and_miss() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for round in 0..400 {
        let width = [2, 8, 12][round % 3];
        let limit = if width == 2 { 60 } else { 3000 };
        let (s, t) = (1 + rng.below(9), 1 + rng.below(9));
        let (a, b) = (rng.below(limit), rng.below(limit));
        let x = set(
            width,
            1,
            (0..limit).filter(|_| rng.below(4) != 0).map(|i| a + i * s),
        );
        let y = set(
            width,
            1,
            (0..limit).filter(|_| rng.below(3) != 0).map(|i| b + i * t),
        );
        check(width, &x, &y);
        let z = set(width, 1, (0..limit / 2).map(|i| b + i * t));
        check(width, &x, &z);
    }
    // Same stride, one coordinate out of phase: no key in common.
    let x = set(8, 0, (0..5000).filter(|i| i % 5 != 2).map(|i| i * 6));
    let y = set(8, 0, (0..5000).filter(|i| i % 7 != 2).map(|i| i * 6 + 3));
    assert_eq!(check(8, &x, &y), ("B".into(), "B".into()));
    assert_eq!(build(8, &x).overlap(&build(8, &y)), 0);
    // Unaligned shift of 13 coordinates across word boundaries.
    let y = set(8, 0, (13..4000).filter(|i| i % 3 != 0).map(|i| i * 6));
    assert_eq!(check(8, &x, &y), ("B".into(), "B".into()));
}

#[test]
fn mixed_directories_agree_with_the_model() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let mut seen = BTreeSet::new();
    for round in 0..300 {
        let width = [1, 3, 8, 9, 20][round % 5];
        let mut pair = [BTreeSet::new(), BTreeSet::new()];
        let groups = 1 + rng.below(6);
        for side in &mut pair {
            for _ in 0..groups {
                let head = rng.below(4) as u8;
                let base = rng.below(1 << 20) << rng.below(30);
                let n = rng.below(700);
                let step = 1 + rng.below(40);
                match rng.below(4) {
                    0 => side.extend(set(width, head, (0..n).map(|i| base + i * step))),
                    1 => side.extend(set(
                        width,
                        head,
                        (0..n).filter(|i| i % 5 != 1).map(|i| base + i * step),
                    )),
                    2 => side.extend(set(width, head, (0..n / 8).map(|_| rng.next()))),
                    _ => side.extend(set(width, head, (0..n).map(|_| base + rng.below(4096)))),
                }
            }
        }
        // Share some keys exactly, including the extremes of each side.
        let shared: Vec<_> = pair[0].iter().step_by(3).cloned().collect();
        pair[1].extend(shared);
        if let Some(last) = pair[1].last().cloned() {
            pair[0].insert(last);
        }
        let (x, y) = check(width, &pair[0], &pair[1]);
        seen.extend(x.chars().chain(y.chars()));
        check(width, &pair[0], &BTreeSet::new());
    }
    assert_eq!(seen.len(), 3, "{seen:?}");
}

#[test]
fn suffix_lists_merge_and_probe() {
    let mut rng = Rng(77);
    for (n, m) in [(1, 1), (1, 900), (40, 900), (900, 900), (3000, 20)] {
        let x: BTreeSet<_> = (0..n).map(|_| wide(24, 5, rng.next() >> 20)).collect();
        let mut y: BTreeSet<_> = (0..m).map(|_| wide(24, 5, rng.next() >> 20)).collect();
        y.extend(x.iter().step_by(2).cloned());
        check(24, &x, &y);
        // A progression inside the list's interval, with shared keys.
        let z = set(24, 5, (0..2000).map(|i| (1 << 43) + i * 977));
        y.extend(z.iter().step_by(7).cloned());
        check(24, &y, &z);
    }
}

// cargo test --release --lib regions::tests::timing -- --ignored --nocapture
#[test]
#[ignore = "prints timings"]
fn timing() {
    use std::hint::black_box;
    use std::time::Instant;
    let mut rng = Rng(0x00c0_ffee_1234_5678);
    let holes = |rng: &mut Rng, base: u64, step: u64, n: u64| -> Keys {
        set(
            8,
            0,
            (0..n)
                .filter(|_| rng.below(10) != 0)
                .map(|i| base + i * step),
        )
    };
    let many = |f: &dyn Fn(u64) -> Keys| -> Keys { (0..32).flat_map(|g| f(g << 40)).collect() };
    let cases: Vec<(&str, Keys, Keys)> = vec![
        (
            "progression 6 x progression 10",
            set(8, 0, (0..200_000).map(|i| i * 6)),
            set(8, 0, (0..200_000).map(|i| i * 10)),
        ),
        (
            "disjoint halves",
            many(&|g| set(8, 0, (0..4000).map(|i| g + i * 3))),
            many(&|g| set(8, 0, (0..4000).map(|i| g + (1 << 30) + i * 3))),
        ),
        (
            "aligned hole bitmaps",
            many(&|g| holes(&mut Rng(g + 1), g, 12345, 4000)),
            many(&|g| holes(&mut Rng(g + 2), g + 12345 * 17, 12345, 4000)),
        ),
        (
            "hole bitmap x progression",
            many(&|g| holes(&mut Rng(g + 3), g, 12345, 4000)),
            many(&|g| set(8, 0, (0..4000).map(|i| g + i * 12345))),
        ),
        (
            "hole bitmaps, strides 2 and 3",
            many(&|g| holes(&mut Rng(g + 4), g, 2, 60_000)),
            many(&|g| holes(&mut Rng(g + 5), g, 3, 40_000)),
        ),
        (
            "hole bitmaps out of phase",
            many(&|g| holes(&mut Rng(g + 6), g, 6, 20_000)),
            many(&|g| holes(&mut Rng(g + 7), g + 3, 6, 20_000)),
        ),
        (
            "random lists, equal size",
            (0..60_000).map(|_| wide(8, 0, rng.next())).collect(),
            (0..60_000).map(|_| wide(8, 0, rng.next())).collect(),
        ),
        (
            "random lists, 1:64",
            (0..1000).map(|_| wide(8, 0, rng.next())).collect(),
            (0..64_000).map(|_| wide(8, 0, rng.next())).collect(),
        ),
        (
            "random lists, 1:16",
            (0..4000).map(|_| wide(8, 0, rng.next())).collect(),
            (0..64_000).map(|_| wide(8, 0, rng.next())).collect(),
        ),
        (
            "random list x sparse progression",
            (0..60_000).map(|_| wide(8, 0, rng.next() >> 24)).collect(),
            set(8, 0, (0..500).map(|i| i * 2_000_000_011)),
        ),
    ];
    println!("case,kinds,keys_a,keys_b,common,direct_ns,probe_ns");
    for (name, a, b) in cases {
        let (x, y) = (build(8, &a), build(8, &b));
        let expected = a.intersection(&b).count();
        let probe = || {
            let (small, large) = if x.len <= y.len { (&x, &y) } else { (&y, &x) };
            small.count(|key| large.contains(key))
        };
        assert_eq!(x.overlap(&y), expected);
        assert_eq!(probe(), expected);
        let mut times = [Vec::new(), Vec::new()];
        for trial in 0..11 {
            for which in if trial % 2 == 0 { [0, 1] } else { [1, 0] } {
                let start = Instant::now();
                let n = if which == 0 {
                    black_box(&x).overlap(black_box(&y))
                } else {
                    probe()
                };
                times[which].push(start.elapsed().as_nanos());
                assert_eq!(black_box(n), expected);
            }
        }
        times.iter_mut().for_each(|t| t.sort_unstable());
        let leaves = |r: &Regions| {
            let k = kinds(r);
            format!("{}x{}", k.len(), k.chars().next().unwrap_or('-'))
        };
        println!(
            "{name},{}/{},{},{},{expected},{},{}",
            leaves(&x),
            leaves(&y),
            a.len(),
            b.len(),
            times[0][5],
            times[1][5]
        );
    }
}

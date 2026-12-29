//! Warm counts and one-shot construction from identical sorted u32 slices.
use croaring::Bitmap;
use roaring::RoaringBitmap;
use std::{hint::black_box as bb, time::Instant};
use sultanset::{AdaptiveSet, Domain, Prepared32};

fn sample(mut f: impl FnMut() -> usize, expected: usize) -> f64 {
    assert_eq!(f(), expected);
    let start = Instant::now();
    for _ in 0..8 {
        bb(f());
    }
    let n = (2_400_000 / start.elapsed().as_nanos().max(1)).clamp(1, 65536) as usize;
    let mut total = 0usize;
    let start = Instant::now();
    for _ in 0..n {
        total = total.wrapping_add(bb(f()));
    }
    let ns = start.elapsed().as_nanos() as f64 / n as f64;
    assert_eq!(total, n.wrapping_mul(expected));
    ns
}

fn adaptive(a: &[u32]) -> AdaptiveSet {
    let bytes = a.iter().flat_map(|k| k.to_be_bytes()).collect();
    AdaptiveSet::from_sorted(Domain::new(32).unwrap(), bytes).unwrap()
}

fn rust(a: &[u32]) -> RoaringBitmap {
    RoaringBitmap::from_sorted_iter(a.iter().copied()).unwrap()
}

fn prepared(a: &[u32]) -> Prepared32 {
    Prepared32::from_sorted(a).unwrap()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let expected: usize = args.next().unwrap().parse().unwrap();
    let read = |path| {
        std::fs::read(path)
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_be_bytes)
            .collect::<Vec<_>>()
    };
    let (a, b) = (&read("a")[..], &read("b")[..]);
    let (x, y) = (prepared(a), prepared(b));
    let (p, q) = (adaptive(a), adaptive(b));
    let (c, d) = (Bitmap::of(a), Bitmap::of(b));
    let (r, s) = (rust(a), rust(b));
    let (mut e, mut f) = (c.clone(), d.clone());
    e.run_optimize();
    f.run_optimize();
    let convert = || {
        bb(&p)
            .prepare32()
            .unwrap()
            .intersection_count(&bb(&q).prepare32().unwrap())
    };
    assert_eq!(convert(), expected);
    let payload = |b: &Bitmap| {
        let t = b.statistics();
        t.n_bytes_array_containers + t.n_bytes_run_containers + t.n_bytes_bitset_containers
    };
    println!(
        "{} {} {} {} {} {}",
        x.retained_bytes(),
        y.retained_bytes(),
        p.retained_bytes(),
        q.retained_bytes(),
        payload(&c) + payload(&d),
        payload(&e) + payload(&f)
    );
    let names = [
        "prepared",
        "repeat",
        "reverse",
        "adaptive",
        "croaring",
        "runs",
        "roaring",
        "build_prepared",
        "build_croaring",
        "build_roaring",
        "convert_count",
        "build_runs",
    ];
    let mut samples = [[0.0; 11]; 12];
    // Each turn writes a column in a different row order.
    #[allow(clippy::needless_range_loop)]
    for turn in 0..11 {
        for j in 0..names.len() {
            let i = (turn
                + if turn % 2 == 0 {
                    j
                } else {
                    names.len() - 1 - j
                })
                % names.len();
            samples[i][turn] = match i {
                0 | 1 => sample(|| bb(&x).intersection_count(bb(&y)), expected),
                2 => sample(|| bb(&y).intersection_count(bb(&x)), expected),
                3 => sample(
                    || {
                        bb(&p)
                            .intersection_count(bb(&q))
                            .unwrap()
                            .try_usize()
                            .unwrap()
                    },
                    expected,
                ),
                4 => sample(|| bb(&c).and_cardinality(bb(&d)) as usize, expected),
                5 => sample(|| bb(&e).and_cardinality(bb(&f)) as usize, expected),
                6 => sample(|| bb(&r).intersection_len(bb(&s)) as usize, expected),
                7 => sample(
                    || prepared(bb(a)).intersection_count(&prepared(bb(b))),
                    expected,
                ),
                8 => sample(
                    || Bitmap::of(bb(a)).and_cardinality(&Bitmap::of(bb(b))) as usize,
                    expected,
                ),
                9 => sample(
                    || rust(bb(a)).intersection_len(&rust(bb(b))) as usize,
                    expected,
                ),
                10 => sample(convert, expected),
                _ => sample(
                    || {
                        let mut left = Bitmap::of(bb(a));
                        let mut right = Bitmap::of(bb(b));
                        left.run_optimize();
                        right.run_optimize();
                        left.and_cardinality(&right) as usize
                    },
                    expected,
                ),
            };
        }
    }
    for (name, row) in names.into_iter().zip(samples) {
        print!("{name}");
        for ns in row {
            print!(" {ns:.2}");
        }
        println!();
    }
}

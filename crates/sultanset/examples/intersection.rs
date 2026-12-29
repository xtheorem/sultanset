//! Serial count experiment for trusted binary fixtures. The original driver is omitted.
#![forbid(unsafe_code)]
#[path = "../src/packed/overlap.rs"]
mod overlap;

use overlap::Method;
use std::{env, fs, hint::black_box, time::Instant};
use sultanset::{Count, Domain, Set};

const SAMPLES: usize = 11;

fn native(a: &[u64], b: &[u64]) -> usize {
    let (mut i, mut j, mut n) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        let (x, y) = (a[i], b[j]);
        i += usize::from(x <= y);
        j += usize::from(y <= x);
        n += usize::from(x == y);
    }
    n
}

fn decode(bytes: &[u8]) -> Vec<u64> {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|&x| u64::from_be_bytes(x))
        .collect()
}

fn packed(d: Domain, bytes: &[u8]) -> Set {
    Set::packed(d, &bytes.chunks_exact(d.byte_len()).collect::<Vec<_>>()).unwrap()
}

fn measure(name: &str, expected: usize, mut count: impl FnMut() -> usize) {
    // Warm once. Time one full query at a time, verify after stopping.
    assert_eq!(count(), expected);
    print!("{name}");
    let mut times = [0; SAMPLES];
    for t in &mut times {
        let start = Instant::now();
        let got = black_box(count());
        *t = start.elapsed().as_nanos();
        assert_eq!(got, expected);
    }
    for t in times {
        print!(",{t}");
    }
    println!();
}

fn main() {
    let args: Vec<_> = env::args().collect();
    let data = fs::read(&args[1]).unwrap();
    let domain = Domain::new(args[2].parse().unwrap()).unwrap();
    let stride = domain.byte_len();
    let n: usize = args[3].parse().unwrap();
    let expected: usize = args[4].parse().unwrap();
    let (x, y) = data.split_at(n * stride);
    // Report the original whole-list baseline. The public call can also
    // prune and select a different method in each surviving range.
    let method = overlap::choose(x.len().min(y.len()), x.len().max(y.len()), stride);
    let mut clock = [0; 101];
    for t in &mut clock {
        *t = Instant::now().elapsed().as_nanos();
    }
    clock.sort_unstable();
    println!("{method:?},{}", clock[50]);
    for arm in args[5].split(',') {
        let (name, side) = arm.split_once('-').unwrap();
        let (a, b) = if side == "ab" { (x, y) } else { (y, x) };
        match name {
            "set" => {
                let start = Instant::now();
                let (p, q) = (packed(domain, a), packed(domain, b));
                let got = black_box(p.intersection_count(&q).unwrap().try_usize().unwrap());
                let first = start.elapsed().as_nanos();
                assert_eq!(got, expected);
                print!("{first},");
                measure(arm, expected, || {
                    black_box(&p)
                        .intersection_count(black_box(&q))
                        .unwrap()
                        .try_usize()
                        .unwrap()
                });
            }
            "native" => {
                assert_eq!(stride, 8);
                let start = Instant::now();
                let (p, q) = (decode(a), decode(b));
                let got = black_box(native(&p, &q));
                let first = start.elapsed().as_nanos();
                assert_eq!(got, expected);
                print!("{first},");
                measure(arm, expected, || native(black_box(&p), black_box(&q)));
            }
            _ => {
                let m = match name {
                    "merge" => Some(Method::Merge),
                    "binary" => Some(Method::Binary),
                    "gallop" => Some(Method::Gallop),
                    "previous" => None,
                    _ => panic!("unknown arm"),
                };
                print!(",");
                measure(arm, expected, || {
                    let (a, b, w) = (black_box(a), black_box(b), black_box(stride));
                    let got = match m {
                        None => overlap::scan(a, b, w),
                        Some(m) => overlap::count(a, b, w, m),
                    };
                    black_box(Count::from(got as u64)).try_usize().unwrap()
                });
            }
        }
    }
    // Keep the process alive until the driver captures its peak working set.
    std::io::stdin().read_line(&mut String::new()).unwrap();
}

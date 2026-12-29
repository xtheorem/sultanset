//! M27: counts and first missing rows of fragmented rules, against
//! hand-written generators and predicates. Synthetic logs, fixed seeds, one
//! thread. The same source is linked against the library before and after the
//! change. See m27_README.md. Every answer is compared with its control
//! before the program exits. Arguments select workloads by name.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    collections::HashSet,
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};
use sultanset::{AdaptiveSet, adaptive::{Layout as Store, Options}, coverage::*};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        PEAK.fetch_max(LIVE.fetch_add(l.size(), Relaxed) + l.size(), Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static A: Counting = Counting;

/// Median of five timed runs and the peak of extra requested bytes in one.
fn timed<R>(workload: &str, step: &str, mut f: impl FnMut() -> R) -> R {
    let base = LIVE.load(Relaxed);
    PEAK.store(base, Relaxed);
    let out = f();
    let extra = PEAK.load(Relaxed) - base;
    let mut times: Vec<f64> = (0..5)
        .map(|_| {
            let t = Instant::now();
            black_box(f());
            t.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!("{workload},{step},{:.4},{:.4},{:.4},{extra}", times[2], times[0], times[4]);
    out
}

const SEED: u64 = 0x5eed_0027;

fn random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}


/// Time every query on the imported layout, then on forced sorted lists.
/// `rows` yields the required keys in order, as a caller's generator would.
/// `accept` is the same rule written by hand for one key.
fn run<const N: usize, I: Iterator<Item = [u8; N]>>(
    name: &str,
    schema: &Schema,
    case: Case,
    log: impl FnOnce() -> Vec<[u8; N]>,
    rows: impl Fn() -> I,
    accept: impl Fn(&[u8; N]) -> bool,
) {
    let picked: Vec<String> = std::env::args().skip(1).collect();
    if !picked.is_empty() && !picked.iter().any(|p| p == name) {
        return;
    }
    let log = log();
    let need = timed(name, "compile", || schema.require([case.clone()]).unwrap());
    let hash: HashSet<[u8; N]> = log.iter().copied().collect();
    let hits = timed(name, "control_predicate_scan", || hash.iter().filter(|k| accept(k)).count());
    let missing = timed(name, "control_generator_count", || {
        rows().filter(|k| !hash.contains(k)).count()
    });
    timed(name, "control_first_1", || rows().find(|k| !hash.contains(k)));
    let want = timed(name, "control_first_100", || {
        rows().filter(|k| !hash.contains(k)).take(100).collect::<Vec<_>>()
    });
    let sorted = schema.domain().sorted_keys(&log).unwrap();
    let auto = AdaptiveSet::from_keys(schema.domain(), &log).unwrap();
    let mut stocks = vec![("auto", auto)];
    for (label, layout) in [("packed", Store::Packed), ("masked_list", Store::MaskedList)] {
        let options = Options::default().with_layout(layout);
        if let Ok((set, _)) = AdaptiveSet::try_import(schema.domain(), sorted.clone(), options) {
            stocks.push((label, set));
        }
    }
    for (label, stock) in &stocks {
        let step = |s: &str| format!("{label}_{s}");
        let report = timed(name, &step("coverage"), || need.coverage(stock).unwrap());
        assert_eq!(report.covered, (hits as u64).into());
        assert_eq!(report.extra, ((hash.len() - hits) as u64).into());
        assert_eq!(report.missing, (missing as u64).into());
        let one = timed(name, &step("first_1"), || need.first_missing(stock, 1).unwrap());
        assert!(one.iter().map(Vec::as_slice).eq(want.iter().take(1).map(|k| k.as_slice())));
        let gaps = timed(name, &step("first_100"), || need.first_missing(stock, 100).unwrap());
        assert!(gaps.iter().map(Vec::as_slice).eq(want.iter().map(|k| k.as_slice())));
        eprintln!(
            "{name} {label}: {:?} members {} retained {} required {} missing {} extra {}",
            stock.layout(), stock.cardinality(), stock.retained_bytes(),
            report.required, report.missing, report.extra
        );
    }
}

fn main() {
    println!("workload,step,median_ms,min_ms,max_ms,peak_extra_bytes");
    // M13's fragmented workload, unchanged. A flag after the seed makes
    // every range one key. The first 2,000,000 of 2,097,152 rows ran.
    let s = Schema::new([Field::uint("seed", 63), Field::flag("retry")]).unwrap();
    let rows = || (0..1u64 << 21).map(|n| (n << 1 | 1).to_be_bytes());
    let accept = |k: &[u8; 8]| {
        let k = u64::from_be_bytes(*k);
        k & 1 == 1 && k >> 1 < 1 << 21
    };
    let case = Case::new().range("seed", 0..1 << 21).flag("retry", true);
    run("fragmented", &s, case.clone(), || rows().take(2_000_000).collect(), rows, accept);

    // The same rule with one row in a thousand absent throughout, and as
    // many rows again with the flag clear.
    let log = || {
        let mut r = SEED;
        let mut log: Vec<[u8; 8]> = rows().filter(|_| random(&mut r) % 1000 != 0).collect();
        log.extend((0..1u64 << 21).map(|n| (n << 1).to_be_bytes()));
        log
    };
    run("holes", &s, case, log, rows, accept);

    // Three retries per seed leave runs of three keys.
    let s = Schema::new([Field::uint("seed", 62), Field::uint("retry", 2)]).unwrap();
    let rows = || (0..1u64 << 20).flat_map(|n| (0..3).map(move |t| (n << 2 | t).to_be_bytes()));
    let accept = |k: &[u8; 8]| {
        let k = u64::from_be_bytes(*k);
        k & 3 < 3 && k >> 2 < 1 << 20
    };
    let case = Case::new().range("seed", 0..1 << 20).range("retry", 0..3);
    run("runs3", &s, case, || rows().take(3_000_000).collect(), rows, accept);

    // Twelve retries per seed. Runs this long still take the rank route.
    let s = Schema::new([Field::uint("seed", 60), Field::uint("retry", 4)]).unwrap();
    let rows = || (0..1u64 << 16).flat_map(|n| (0..12).map(move |t| (n << 4 | t).to_be_bytes()));
    let accept = |k: &[u8; 8]| {
        let k = u64::from_be_bytes(*k);
        k & 15 < 12 && k >> 4 < 1 << 16
    };
    let case = Case::new().range("seed", 0..1 << 16).range("retry", 0..12);
    run("runs12", &s, case, || rows().take(700_000).collect(), rows, accept);

    // 256-bit rows. The first 1,000,000 of 1,048,576 ran, among 100,000
    // rows of other tenants.
    let s = Schema::new([
        Field::uint("tenant", 64),
        Field::uint("trace", 64),
        Field::uint("nonce", 127),
        Field::flag("retry"),
    ])
    .unwrap();
    let pack = |t: u64, x: u64, n: u128| {
        let mut k = [0u8; 32];
        k[..8].copy_from_slice(&t.to_be_bytes());
        k[8..16].copy_from_slice(&x.to_be_bytes());
        k[16..].copy_from_slice(&n.to_be_bytes());
        k
    };
    let rows = || (0..1u128 << 20).map(move |n| pack(7, 0, n << 1 | 1));
    let accept = |k: &[u8; 32]| {
        let n = u128::from_be_bytes(k[16..].try_into().unwrap());
        k[..7] == [0; 7] && k[7] == 7 && k[8..16] == [0; 8] && n & 1 == 1 && n >> 1 < 1 << 20
    };
    let log = || {
        let mut r = SEED;
        let mut log: Vec<[u8; 32]> = rows().take(1_000_000).collect();
        log.extend((0..100_000).map(|_| {
            pack(random(&mut r) % 9, random(&mut r), random(&mut r) as u128)
        }));
        log
    };
    let case = Case::new().uint("tenant", 7).uint("trace", 0).range("nonce", 0..1 << 20).flag("retry", true);
    run("wide", &s, case, log, rows, accept);

    // A pinned byte, too wide for a 64-bit pattern. Every range is one key.
    let s = Schema::new([Field::uint("seed", 56), Field::uint("kind", 8)]).unwrap();
    let rows = || (0..1u64 << 19).map(|n| (n << 8 | 77).to_be_bytes());
    let accept = |k: &[u8; 8]| {
        let k = u64::from_be_bytes(*k);
        k & 255 == 77 && k >> 8 < 1 << 19
    };
    let case = Case::new().range("seed", 0..1 << 19).uint("kind", 77);
    run("byte", &s, case, || rows().take(500_000).collect(), rows, accept);

    // Few required rows, each behind 63 members the rule does not ask for.
    let s = Schema::new([Field::uint("seed", 58), Field::uint("kind", 6)]).unwrap();
    let rows = || (0..1u64 << 15).map(|n| (n << 6 | 40).to_be_bytes());
    let accept = |k: &[u8; 8]| {
        let k = u64::from_be_bytes(*k);
        k & 63 == 40 && k >> 6 < 1 << 15
    };
    let case = Case::new().range("seed", 0..1 << 15).uint("kind", 40);
    let log = || (0..(1u64 << 21) - 64).map(u64::to_be_bytes).collect();
    run("extras", &s, case, log, rows, accept);

    // One unbroken run per job, as in M13. Long runs must not be walked.
    let s = Schema::new([Field::uint("job", 16), Field::uint("seed", 48)]).unwrap();
    let rows = || (0..4u64).flat_map(|j| (0..1 << 20).map(move |n| (j << 48 | n).to_be_bytes()));
    let accept = |k: &[u8; 8]| {
        let k = u64::from_be_bytes(*k);
        k >> 48 < 4 && k & ((1 << 48) - 1) < 1 << 20
    };
    let case = Case::new().range("job", 0..4).range("seed", 0..1 << 20);
    run("prefix", &s, case, || rows().take(2_000_000).collect(), rows, accept);

    // M13's release matrix: 1,200 runs of 1,000 rows, 98% present.
    let s = Schema::new([Field::uint("combo", 12), Field::uint("seed", 20)]).unwrap();
    let rows = || (0..1200u32).flat_map(|c| (0..1000).map(move |n| (c << 20 | n).to_be_bytes()));
    let accept = |k: &[u8; 4]| {
        let k = u32::from_be_bytes(*k);
        k >> 20 < 1200 && k & 0xfffff < 1000
    };
    let case = Case::new().range("combo", 0..1200).range("seed", 0..1000);
    let log = || {
        let mut r = SEED;
        let mut log: Vec<[u8; 4]> = rows().filter(|_| random(&mut r) % 50 != 0).collect();
        log.extend((0..50_000u32).map(|i| ((i % 1200) << 20 | (1000 + i)).to_be_bytes()));
        log
    };
    run("matrix", &s, case, log, rows, accept);
}

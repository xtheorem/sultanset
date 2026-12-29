use std::{collections::BTreeSet, hint::black_box, time::Instant};
use sultanset::{Domain, Error, Set};

// Deterministic splitmix64 PRNG so microprobe runs are reproducible without extra deps.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = (self.next_u64() as usize) % (i + 1);
            slice.swap(i, j);
        }
    }

    fn key(&mut self, domain: Domain) -> Vec<u8> {
        let len = domain.byte_len();
        let mut bytes = vec![0u8; len];
        let mut i = 0;
        while i < len {
            let w = self.next_u64().to_be_bytes();
            let take = (len - i).min(8);
            bytes[i..i + take].copy_from_slice(&w[..take]);
            i += take;
        }
        let pad = 8 * len - domain.width();
        if pad != 0 {
            bytes[0] &= u8::MAX >> pad;
        }
        bytes
    }
}

fn check_set_matches_oracle(set: &Set, expected: &BTreeSet<Vec<u8>>, extra_misses: &[Vec<u8>]) {
    assert_eq!(set.cardinality().try_usize(), Ok(expected.len()));
    let got: Vec<Vec<u8>> = set.packed_keys().unwrap().map(|k| k.to_vec()).collect();
    let exp: Vec<Vec<u8>> = expected.iter().cloned().collect();
    assert_eq!(got, exp);
    for k in expected {
        assert_eq!(set.contains_bytes(k), Ok(true));
        let addr = set.domain().address(k).unwrap();
        assert_eq!(set.contains(addr), Ok(true));
    }
    for k in extra_misses {
        assert_eq!(set.contains_bytes(k), Ok(expected.contains(k)));
    }
}

#[test]
fn packed_lookup_and_algebra_exact_across_widths_and_regimes() {
    let mut rng = Rng::new(0x5017_A45E_7020_0001);
    // Cover every specialized byte width (1,2,4,8,16,32,64,128), non-power-of-two
    // widths (3,5,7,9,15,17,24,25,31,33,57,65,127,200,257,511,1023), and boundaries.
    let widths = [
        1, 2, 3, 5, 7, 8, 9, 15, 16, 17, 24, 25, 31, 32, 33, 40, 48, 56, 57, 64, 65, 120, 127, 128,
        129, 200, 256, 257, 511, 512, 1023, 1024,
    ];

    for width in widths {
        let domain = Domain::new(width).unwrap();
        let cap = if width <= 6 { 1usize << width } else { 128 };
        let mut pool = BTreeSet::new();
        while pool.len() < cap.min(96) {
            pool.insert(rng.key(domain));
        }
        let mut all: Vec<Vec<u8>> = pool.into_iter().collect();
        rng.shuffle(&mut all);

        let split_a = all.len() / 2;
        let split_b = all.len() / 3;
        let a_keys: BTreeSet<Vec<u8>> = all[..split_a].iter().cloned().collect();
        let b_keys: BTreeSet<Vec<u8>> = all[split_b..].iter().cloned().collect();
        let misses: Vec<Vec<u8>> = all
            .iter()
            .filter(|k| !a_keys.contains(*k) || !b_keys.contains(*k))
            .cloned()
            .collect();

        let a_refs: Vec<&[u8]> = a_keys.iter().map(Vec::as_slice).collect();
        let b_refs: Vec<&[u8]> = b_keys.iter().map(Vec::as_slice).collect();
        let a = Set::packed(domain, &a_refs).unwrap();
        let b = Set::packed(domain, &b_refs).unwrap();

        check_set_matches_oracle(&a, &a_keys, &misses);
        check_set_matches_oracle(&b, &b_keys, &misses);

        let exp_inter: BTreeSet<Vec<u8>> = a_keys.intersection(&b_keys).cloned().collect();
        let exp_union: BTreeSet<Vec<u8>> = a_keys.union(&b_keys).cloned().collect();
        let exp_diff: BTreeSet<Vec<u8>> = a_keys.difference(&b_keys).cloned().collect();
        let exp_rdiff: BTreeSet<Vec<u8>> = b_keys.difference(&a_keys).cloned().collect();
        let exp_xor: BTreeSet<Vec<u8>> = a_keys.symmetric_difference(&b_keys).cloned().collect();

        assert_eq!(
            a.intersection_count(&b).unwrap().try_usize(),
            Ok(exp_inter.len())
        );
        assert_eq!(
            b.intersection_count(&a).unwrap().try_usize(),
            Ok(exp_inter.len())
        );

        check_set_matches_oracle(&a.intersection(&b).unwrap(), &exp_inter, &all);
        check_set_matches_oracle(&b.intersection(&a).unwrap(), &exp_inter, &all);
        check_set_matches_oracle(&a.union(&b).unwrap(), &exp_union, &all);
        check_set_matches_oracle(&b.union(&a).unwrap(), &exp_union, &all);
        check_set_matches_oracle(&a.difference(&b).unwrap(), &exp_diff, &all);
        check_set_matches_oracle(&b.difference(&a).unwrap(), &exp_rdiff, &all);
        check_set_matches_oracle(&a.symmetric_difference(&b).unwrap(), &exp_xor, &all);
        check_set_matches_oracle(&b.symmetric_difference(&a).unwrap(), &exp_xor, &all);

        // Check complemented combinations (all four polarity pairs for all four ops).
        let ac = a.complement();
        let bc = b.complement();
        let check_inverted_op = |res: Set, pred: fn(bool, bool) -> bool| {
            for k in &all {
                let expected = pred(a_keys.contains(k), b_keys.contains(k));
                assert_eq!(res.contains_bytes(k), Ok(expected), "width={width}");
            }
        };
        check_inverted_op(ac.intersection(&b).unwrap(), |x, y| !x && y);
        check_inverted_op(a.intersection(&bc).unwrap(), |x, y| x && !y);
        check_inverted_op(ac.intersection(&bc).unwrap(), |x, y| !x && !y);
        check_inverted_op(ac.union(&b).unwrap(), |x, y| !x || y);
        check_inverted_op(a.union(&bc).unwrap(), |x, y| x || !y);
        check_inverted_op(ac.union(&bc).unwrap(), |x, y| !x || !y);
        check_inverted_op(ac.difference(&b).unwrap(), |x, y| !x && !y);
        check_inverted_op(a.difference(&bc).unwrap(), |x, y| x && y);
        check_inverted_op(ac.difference(&bc).unwrap(), |x, y| !x && y);
        check_inverted_op(ac.symmetric_difference(&b).unwrap(), |x, y| (!x) ^ y);
        check_inverted_op(a.symmetric_difference(&bc).unwrap(), |x, y| x ^ (!y));
        check_inverted_op(ac.symmetric_difference(&bc).unwrap(), |x, y| (!x) ^ (!y));

        // Point edits: insert, remove, no-op, toggle, and error atomicity.
        let mut edited = a.clone();
        let mut oracle = a_keys.clone();
        for k in all.iter().take(20) {
            let was = oracle.contains(k);
            assert_eq!(edited.insert(k), Ok(!was));
            oracle.insert(k.clone());
            assert_eq!(edited.insert(k), Ok(false));
        }
        check_set_matches_oracle(&edited, &oracle, &all);
        for k in all.iter().take(15) {
            let was = oracle.remove(k);
            assert_eq!(edited.remove(k), Ok(was));
            assert_eq!(edited.remove(k), Ok(false));
        }
        check_set_matches_oracle(&edited, &oracle, &all);
        for k in all.iter().take(15) {
            let next = if oracle.remove(k) {
                false
            } else {
                oracle.insert(k.clone());
                true
            };
            assert_eq!(edited.toggle(k), Ok(next));
        }
        check_set_matches_oracle(&edited, &oracle, &all);

        // Wrong-length error must leave set unchanged.
        assert_eq!(edited.insert(&[]), Err(Error::WrongLength));
        assert_eq!(edited.toggle(&[]), Err(Error::WrongLength));
        check_set_matches_oracle(&edited, &oracle, &all);
    }
}

#[test]
fn packed_intersection_skew_disjoint_and_unequal_ratios() {
    let mut rng = Rng::new(0x5017_A45E_7020_0002);
    for width in [8, 16, 24, 32, 64, 128, 256, 1024] {
        let d = Domain::new(width).unwrap();
        let len = d.byte_len();
        let make_key = |v: u64, prefix: u8| {
            let mut k = vec![prefix; len];
            let pad = 8 * len - width;
            if pad != 0 {
                k[0] &= u8::MAX >> pad;
            }
            let raw = v.to_be_bytes();
            let used = len.min(8);
            k[len - used..].copy_from_slice(&raw[8 - used..]);
            k
        };

        // 1. Disjoint spans (a entirely below b, and interleaved disjoint).
        if width >= 16 {
            let a_keys: Vec<_> = (0..1024u64).map(|x| make_key(x, 0)).collect();
            let b_keys: Vec<_> = (2048..3072u64).map(|x| make_key(x, 0)).collect();
            let a = Set::packed(d, &a_keys).unwrap();
            let b = Set::packed(d, &b_keys).unwrap();
            assert_eq!(a.intersection(&b).unwrap().cardinality(), &0.into());
            assert_eq!(b.intersection(&a).unwrap().cardinality(), &0.into());
            assert_eq!(a.union(&b).unwrap().cardinality(), &2048.into());
            assert_eq!(a.difference(&b).unwrap().cardinality(), &1024.into());
            assert_eq!(
                a.symmetric_difference(&b).unwrap().cardinality(),
                &2048.into()
            );

            // Interleaved disjoint (evens vs odds).
            let evens: Vec<_> = (0..1024u64).map(|x| make_key(x * 2, 0)).collect();
            let odds: Vec<_> = (0..1024u64).map(|x| make_key(x * 2 + 1, 0)).collect();
            let se = Set::packed(d, &evens).unwrap();
            let so = Set::packed(d, &odds).unwrap();
            assert_eq!(se.intersection(&so).unwrap().cardinality(), &0.into());
            assert_eq!(se.union(&so).unwrap().cardinality(), &2048.into());
            assert_eq!(se.difference(&so).unwrap().cardinality(), &1024.into());
            assert_eq!(
                se.symmetric_difference(&so).unwrap().cardinality(),
                &2048.into()
            );
        }

        // 2. Unequal sizes triggering Merge, Scan, Gallop, and Binary ratios + skew.
        if width >= 16 {
            let big: Vec<_> = (0..4096u64).map(|x| make_key(x * 3, 0)).collect();
            let big_set: BTreeSet<_> = big.iter().cloned().collect();
            let sb = Set::packed(d, &big).unwrap();

            for small_n in [0usize, 1, 4, 15, 64, 512, 2048] {
                let mut small_keys = Vec::with_capacity(small_n);
                for i in 0..small_n {
                    let v = (rng.next_u64() % 13000) + (i as u64 & 1);
                    small_keys.push(make_key(v, 0));
                }
                let small_set: BTreeSet<_> = small_keys.iter().cloned().collect();
                let ss = Set::packed(d, &small_keys).unwrap();
                let exp: BTreeSet<_> = big_set.intersection(&small_set).cloned().collect();

                let r1 = sb.intersection(&ss).unwrap();
                let r2 = ss.intersection(&sb).unwrap();
                assert_eq!(r1.cardinality().try_usize(), Ok(exp.len()));
                assert_eq!(r2.cardinality().try_usize(), Ok(exp.len()));
                assert!(r1.packed_keys().unwrap().eq(exp.iter().map(Vec::as_slice)));
                assert!(r2.packed_keys().unwrap().eq(exp.iter().map(Vec::as_slice)));
            }

            // Skewed clusters with outliers (exercises prune::refine).
            let mut c1: Vec<_> = (0..2048u64).map(|x| make_key(x * 2, 0)).collect();
            c1.push(make_key(60000, 0));
            let mut c2: Vec<_> = (0..1024u64).map(|x| make_key(x, 0)).collect();
            c2.extend((30000..31024u64).map(|x| make_key(x, 0)));
            c2.push(make_key(60000, 0));
            let s1 = Set::packed(d, &c1).unwrap();
            let s2 = Set::packed(d, &c2).unwrap();
            let b1: BTreeSet<_> = c1.into_iter().collect();
            let b2: BTreeSet<_> = c2.into_iter().collect();
            let exp: BTreeSet<_> = b1.intersection(&b2).cloned().collect();
            let r1 = s1.intersection(&s2).unwrap();
            let r2 = s2.intersection(&s1).unwrap();
            assert!(r1.packed_keys().unwrap().eq(exp.iter().map(Vec::as_slice)));
            assert!(r2.packed_keys().unwrap().eq(exp.iter().map(Vec::as_slice)));
        }
    }
}

// Native sorted-vector intersection control matching experiments/edits64/src/engines.rs.
fn vec_merge_edits64(a: &[u64], b: &[u64], op: u8, mut out: Option<&mut Vec<u64>>) -> usize {
    let (mut i, mut j, mut n) = (0, 0, 0);
    while i < a.len() || j < b.len() {
        let x = a
            .get(i)
            .copied()
            .unwrap_or(u64::MAX)
            .min(b.get(j).copied().unwrap_or(u64::MAX));
        let left = a.get(i) == Some(&x);
        let right = b.get(j) == Some(&x);
        i += usize::from(left);
        j += usize::from(right);
        let keep = match op {
            0 => true,
            1 => left && right,
            2 => left && !right,
            _ => left != right,
        };
        if keep {
            n += 1;
            if let Some(v) = &mut out {
                v.push(x);
            }
        }
    }
    n
}

// Stronger native Vec<u64> two-pointer intersection control (no Option, direct slice scan).
fn vec_intersect_tight(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let x = a[i];
        let y = b[j];
        if x == y {
            out.push(x);
            i += 1;
            j += 1;
        } else if x < y {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

fn median_us(mut samples_ns: Vec<u128>) -> f64 {
    samples_ns.sort_unstable();
    let n = samples_ns.len();
    let ns = if n % 2 == 1 {
        samples_ns[n / 2] as f64
    } else {
        (samples_ns[n / 2 - 1] + samples_ns[n / 2]) as f64 / 2.0
    };
    ns / 1_000.0
}

fn bench_pair<A, B>(
    rounds: usize,
    rng: &mut Rng,
    mut fa: impl FnMut() -> A,
    mut fb: impl FnMut() -> B,
) -> (f64, f64) {
    // Warmup
    black_box(fa());
    black_box(fb());
    let mut ta = Vec::with_capacity(rounds);
    let mut tb = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        if rng.next_u64() & 1 == 0 {
            let t0 = Instant::now();
            black_box(fa());
            ta.push(t0.elapsed().as_nanos());
            let t1 = Instant::now();
            black_box(fb());
            tb.push(t1.elapsed().as_nanos());
        } else {
            let t1 = Instant::now();
            black_box(fb());
            tb.push(t1.elapsed().as_nanos());
            let t0 = Instant::now();
            black_box(fa());
            ta.push(t0.elapsed().as_nanos());
        }
    }
    (median_us(ta), median_us(tb))
}

#[test]
#[ignore = "timing microprobe; run in --release -- --ignored --nocapture"]
fn packed_speed_probe() {
    let mut rng = Rng::new(0x2026_1226_0200_CAFE);
    let rounds = 31;

    // 1. 64-bit edits64-geometry workload: |A|=|B|=16384, |A∩B|=8192, 1024 hits/misses.
    let n = 16_384usize;
    let mut uniq = BTreeSet::new();
    while uniq.len() < 2 * n + 2048 {
        uniq.insert(rng.next_u64());
    }
    let mut pool: Vec<u64> = uniq.into_iter().collect();
    rng.shuffle(&mut pool);
    let mut a_u64 = pool[..n].to_vec();
    let mut b_u64 = pool[n / 2..n + n / 2].to_vec();
    let adds_u64 = pool[n + n / 2..n + n / 2 + 1024].to_vec();
    let mut removes_u64 = a_u64[..1024].to_vec();
    rng.shuffle(&mut removes_u64);
    let mut hits_u64 = a_u64[..1024].to_vec();
    rng.shuffle(&mut hits_u64);
    let mut misses_u64 = pool[n + n / 2 + 1024..n + n / 2 + 2048].to_vec();
    rng.shuffle(&mut misses_u64);

    a_u64.sort_unstable();
    b_u64.sort_unstable();

    let d64 = Domain::new(64).unwrap();
    let a_set = Set::from_sorted_u64(d64, &a_u64).unwrap();
    let b_set = Set::from_sorted_u64(d64, &b_u64).unwrap();
    let hits_be: Vec<[u8; 8]> = hits_u64.iter().map(|x| x.to_be_bytes()).collect();
    let misses_be: Vec<[u8; 8]> = misses_u64.iter().map(|x| x.to_be_bytes()).collect();

    println!(
        "=== 64-bit edits64-geometry (N=16384, overlap=8192, probes=1024, median of {rounds}) ==="
    );
    let (s_hits, v_hits) = bench_pair(
        rounds,
        &mut rng,
        || {
            hits_u64
                .iter()
                .filter(|&&x| a_set.contains_bytes(&x.to_be_bytes()).unwrap())
                .count()
        },
        || {
            hits_u64
                .iter()
                .filter(|x| a_u64.binary_search(x).is_ok())
                .count()
        },
    );
    let (s_hits_addr, _) = bench_pair(
        rounds,
        &mut rng,
        || {
            hits_be
                .iter()
                .filter(|k| a_set.contains(d64.address(k.as_slice()).unwrap()).unwrap())
                .count()
        },
        || {
            hits_u64
                .iter()
                .filter(|x| a_u64.binary_search(x).is_ok())
                .count()
        },
    );
    let (s_misses, v_misses) = bench_pair(
        rounds,
        &mut rng,
        || {
            misses_u64
                .iter()
                .filter(|&&x| a_set.contains_bytes(&x.to_be_bytes()).unwrap())
                .count()
        },
        || {
            misses_u64
                .iter()
                .filter(|x| a_u64.binary_search(x).is_ok())
                .count()
        },
    );
    let (s_misses_be, _) = bench_pair(
        rounds,
        &mut rng,
        || {
            misses_be
                .iter()
                .filter(|k| a_set.contains_bytes(k.as_slice()).unwrap())
                .count()
        },
        || {
            misses_u64
                .iter()
                .filter(|x| a_u64.binary_search(x).is_ok())
                .count()
        },
    );
    println!(
        "hits_1024:        sultan={s_hits:7.2} us  (addr={s_hits_addr:7.2} us)  vec={v_hits:7.2} us  ratio={:.2}x",
        s_hits / v_hits
    );
    println!(
        "misses_1024:      sultan={s_misses:7.2} us  (pre_be={s_misses_be:7.2} us) vec={v_misses:7.2} us  ratio={:.2}x",
        s_misses / v_misses
    );

    let (s_cnt, v_cnt) = bench_pair(
        rounds,
        &mut rng,
        || a_set.intersection_count(&b_set).unwrap(),
        || vec_merge_edits64(&a_u64, &b_u64, 1, None),
    );
    let (s_inter, v_inter_e64) = bench_pair(
        rounds,
        &mut rng,
        || a_set.intersection(&b_set).unwrap(),
        || {
            let mut out = Vec::new();
            vec_merge_edits64(&a_u64, &b_u64, 1, Some(&mut out));
            out
        },
    );
    let (_, v_inter_tight) = bench_pair(
        rounds,
        &mut rng,
        || a_set.intersection(&b_set).unwrap(),
        || vec_intersect_tight(&a_u64, &b_u64),
    );
    let (s_union, v_union) = bench_pair(
        rounds,
        &mut rng,
        || a_set.union(&b_set).unwrap(),
        || {
            let mut out = Vec::new();
            vec_merge_edits64(&a_u64, &b_u64, 0, Some(&mut out));
            out
        },
    );
    let (s_diff, v_diff) = bench_pair(
        rounds,
        &mut rng,
        || a_set.difference(&b_set).unwrap(),
        || {
            let mut out = Vec::new();
            vec_merge_edits64(&a_u64, &b_u64, 2, Some(&mut out));
            out
        },
    );
    let (s_xor, v_xor) = bench_pair(
        rounds,
        &mut rng,
        || a_set.symmetric_difference(&b_set).unwrap(),
        || {
            let mut out = Vec::new();
            vec_merge_edits64(&a_u64, &b_u64, 3, Some(&mut out));
            out
        },
    );
    println!(
        "inter_count:      sultan={s_cnt:7.2} us  vec_e64={v_cnt:7.2} us  ratio={:.2}x",
        s_cnt / v_cnt
    );
    println!(
        "inter_mat:        sultan={s_inter:7.2} us  vec_e64={v_inter_e64:7.2} us  vec_tight={v_inter_tight:7.2} us  ratio_e64={:.2}x  ratio_tight={:.2}x",
        s_inter / v_inter_e64,
        s_inter / v_inter_tight
    );
    println!(
        "union_mat:        sultan={s_union:7.2} us  vec_e64={v_union:7.2} us  ratio={:.2}x",
        s_union / v_union
    );
    println!(
        "diff_mat:         sultan={s_diff:7.2} us  vec_e64={v_diff:7.2} us  ratio={:.2}x",
        s_diff / v_diff
    );
    println!(
        "xor_mat:          sultan={s_xor:7.2} us  vec_e64={v_xor:7.2} us  ratio={:.2}x",
        s_xor / v_xor
    );

    // Batch edit and point edit (1024 inserts + 1024 removes on 16384-key set).
    let (s_batch_add, s_batch_rem) = bench_pair(
        rounds,
        &mut rng,
        || {
            let b = Set::from_u64(d64, &adds_u64).unwrap();
            a_set.union(&b).unwrap()
        },
        || {
            let b = Set::from_u64(d64, &removes_u64).unwrap();
            a_set.difference(&b).unwrap()
        },
    );
    let (s_point, v_point) = bench_pair(
        11,
        &mut rng,
        || {
            let mut s = a_set.clone();
            for &x in &adds_u64 {
                s.assign_u64(x, true).unwrap();
            }
            for &x in &removes_u64 {
                s.assign_u64(x, false).unwrap();
            }
            s
        },
        || {
            let mut v = a_u64.clone();
            for &x in &adds_u64 {
                if let Err(i) = v.binary_search(&x) {
                    v.insert(i, x);
                }
            }
            for &x in &removes_u64 {
                if let Ok(i) = v.binary_search(&x) {
                    v.remove(i);
                }
            }
            v
        },
    );
    println!("batch_add_1024:   sultan={s_batch_add:7.2} us");
    println!("batch_rem_1024:   sultan={s_batch_rem:7.2} us");
    println!(
        "point_edit_1024:  sultan={s_point:7.2} us  vec={v_point:7.2} us  ratio={:.2}x",
        s_point / v_point
    );

    // 2. Unequal-size, disjoint, and skewed 64-bit materialized intersections.
    println!("\n=== 64-bit unequal / disjoint / skewed materialized intersection ===");
    for small_n in [64usize, 512, 2048] {
        let mut s_u64 = Vec::with_capacity(small_n);
        s_u64.extend_from_slice(&a_u64[..small_n / 2]);
        s_u64.extend_from_slice(&pool[n + n / 2..n + n / 2 + small_n / 2]);
        s_u64.sort_unstable();
        let small_set = Set::from_sorted_u64(d64, &s_u64).unwrap();
        let (s_t, v_t) = bench_pair(
            rounds,
            &mut rng,
            || a_set.intersection(&small_set).unwrap(),
            || vec_intersect_tight(&a_u64, &s_u64),
        );
        println!(
            "16384 x {small_n:4}:     sultan={s_t:7.2} us  vec_tight={v_t:7.2} us  ratio={:.2}x",
            s_t / v_t
        );
    }
    let low_u64: Vec<u64> = (0..n as u64).map(|x| x * 2).collect();
    let high_u64: Vec<u64> = (0..n as u64).map(|x| (1u64 << 63) + x * 2).collect();
    let low_set = Set::from_sorted_u64(d64, &low_u64).unwrap();
    let high_set = Set::from_sorted_u64(d64, &high_u64).unwrap();
    let (s_disj, v_disj) = bench_pair(
        rounds,
        &mut rng,
        || low_set.intersection(&high_set).unwrap(),
        || vec_intersect_tight(&low_u64, &high_u64),
    );
    println!(
        "disjoint_16384:   sultan={s_disj:7.2} us  vec_tight={v_disj:7.2} us  ratio={:.2}x",
        s_disj / v_disj
    );

    // 3. Multi-width lookup (1024 hits on 4096 keys) and materialized intersection (4096 x 4096, 2048 overlap).
    println!("\n=== Multi-width (N=4096, overlap=2048, hits=1024) ===");
    for width in [16usize, 24, 32, 64, 128, 200, 256, 512, 1024] {
        let d = Domain::new(width).unwrap();
        let wn = 4096usize;
        let mut uniq_w = BTreeSet::new();
        while uniq_w.len() < 2 * wn {
            uniq_w.insert(rng.key(d));
        }
        let mut wpool: Vec<Vec<u8>> = uniq_w.into_iter().collect();
        rng.shuffle(&mut wpool);
        let mut wa: Vec<Vec<u8>> = wpool[..wn].to_vec();
        let mut wb: Vec<Vec<u8>> = wpool[wn / 2..wn + wn / 2].to_vec();
        let whits: Vec<Vec<u8>> = wa[..1024].to_vec();
        wa.sort();
        wb.sort();
        let sa = Set::packed(d, &wa).unwrap();
        let sb = Set::packed(d, &wb).unwrap();

        let (s_hit, v_hit) = bench_pair(
            rounds,
            &mut rng,
            || {
                whits
                    .iter()
                    .filter(|k| sa.contains_bytes(k).unwrap())
                    .count()
            },
            || whits.iter().filter(|k| wa.binary_search(k).is_ok()).count(),
        );
        let (s_int, s_icnt) = bench_pair(
            rounds,
            &mut rng,
            || sa.intersection(&sb).unwrap(),
            || sa.intersection_count(&sb).unwrap(),
        );
        println!(
            "w={width:4} ({:3}B): hits={s_hit:7.2} us (vec_bs={v_hit:7.2} us)  inter_mat={s_int:7.2} us  inter_cnt={s_icnt:7.2} us",
            d.byte_len()
        );
    }

    // 4. 1024-bit shared 960-bit prefix (distinct 64-bit suffixes).
    {
        let d = Domain::new(1024).unwrap();
        let prefix = rng.key(d);
        let wn = 4096usize;
        let mut sufs = BTreeSet::new();
        while sufs.len() < 2 * wn {
            sufs.insert(rng.next_u64());
        }
        let mut spool: Vec<u64> = sufs.into_iter().collect();
        rng.shuffle(&mut spool);
        let make = |vals: &[u64]| -> Vec<Vec<u8>> {
            let mut v: Vec<Vec<u8>> = vals
                .iter()
                .map(|x| {
                    let mut k = prefix.clone();
                    k[120..128].copy_from_slice(&x.to_be_bytes());
                    k
                })
                .collect();
            v.sort();
            v
        };
        let wa = make(&spool[..wn]);
        let wb = make(&spool[wn / 2..wn + wn / 2]);
        let whits: Vec<Vec<u8>> = wa.iter().step_by(4).cloned().collect();
        let sa = Set::packed(d, &wa).unwrap();
        let sb = Set::packed(d, &wb).unwrap();
        let (s_hit, v_hit) = bench_pair(
            rounds,
            &mut rng,
            || {
                whits
                    .iter()
                    .filter(|k| sa.contains_bytes(k).unwrap())
                    .count()
            },
            || whits.iter().filter(|k| wa.binary_search(k).is_ok()).count(),
        );
        let (s_int, s_icnt) = bench_pair(
            rounds,
            &mut rng,
            || sa.intersection(&sb).unwrap(),
            || sa.intersection_count(&sb).unwrap(),
        );
        println!(
            "w=1024 (960b shared prefix): hits={s_hit:7.2} us (vec_bs={v_hit:7.2} us)  inter_mat={s_int:7.2} us  inter_cnt={s_icnt:7.2} us"
        );
    }
}

#[test]
fn mixed_clipped_operands_at_every_stride() {
    for stride in 1..=128 {
        let width = stride * 8 - 1;
        let d = Domain::with_len(width, 41).unwrap();
        let mut odd = Set::rule(d, sultanset::Rule::Bit(width - 1)).unwrap();
        odd.toggle(&vec![0; stride]).unwrap();
        let xs: Vec<_> = (0..41).step_by(3).collect();
        let mut finite = Set::from_u64(d, &xs).unwrap();
        assert_eq!(finite.assign_u64(41, true), Err(Error::OutOfDomain));
        for (a, flip_a) in [(&finite, false), (&finite.complement(), true)] {
            for (b, flip_b) in [(&odd, false), (&odd.complement(), true)] {
                let intersection: Vec<_> = (0..41)
                    .filter(|x| (xs.contains(x) ^ flip_a) && ((*x == 0 || x % 2 == 1) ^ flip_b))
                    .collect();
                assert_eq!(
                    a.intersection_count(b).unwrap().try_usize().unwrap(),
                    intersection.len()
                );
                assert_eq!(
                    b.intersection(a).unwrap().to_u64_vec(41).unwrap(),
                    intersection
                );
            }
        }
    }
}

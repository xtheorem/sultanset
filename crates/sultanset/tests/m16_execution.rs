//! M16 integration tests for `sultanset::execution`.
//!
//! Covers oracle agreement across domains/layouts, deterministic worker scaling,
//! serial fallback on small jobs, upfront validation, domain mismatch and
//! incompatibility refusals, `max_prep_bytes` enforcement, reusable
//! `BatchExecutor` caching and unfavorable workloads.

use std::collections::BTreeSet;
use sultanset::execution::{
    BatchExecutor, BatchOptions, Error, MAX_WORKERS, Prepared32Policy, Workers,
    batch_intersection_counts,
};
use sultanset::{AdaptiveSet, Count, Domain};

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
}

fn oracle_intersection(a: &BTreeSet<u64>, b: &BTreeSet<u64>) -> Count {
    Count::from(a.intersection(b).count() as u64)
}

fn make_clustered_u32(seed: u64, count: usize, clusters: usize) -> (AdaptiveSet, BTreeSet<u64>) {
    let d = Domain::new(32).unwrap();
    let mut rng = Rng::new(seed);
    let mut keys = Vec::with_capacity(count);
    let per = (count / clusters.max(1)).max(1);
    for c in 0..clusters {
        let base = ((c as u64) * 0x0001_0000 + (rng.next_u64() & 0x0fff)) & 0xffff_ff00;
        for _ in 0..per {
            keys.push((base + (rng.next_u64() & 0x07ff)) & 0xffff_ffff);
        }
    }
    let oracle: BTreeSet<u64> = keys.iter().copied().collect();
    let set = AdaptiveSet::from_u64(d, keys).unwrap();
    (set, oracle)
}

fn make_uniform_u32(seed: u64, count: usize) -> (AdaptiveSet, BTreeSet<u64>) {
    let d = Domain::new(32).unwrap();
    let mut rng = Rng::new(seed);
    let keys: Vec<u64> = (0..count).map(|_| rng.next_u64() & 0xffff_ffff).collect();
    let oracle: BTreeSet<u64> = keys.iter().copied().collect();
    let set = AdaptiveSet::from_u64(d, keys).unwrap();
    (set, oracle)
}

fn make_pairs(num_sets: usize, count: usize, seed: u64) -> Vec<(usize, usize)> {
    let mut rng = Rng::new(seed);
    (0..count)
        .map(|_| {
            let l = (rng.next_u64() as usize) % num_sets;
            let r = (rng.next_u64() as usize) % num_sets;
            (l, r)
        })
        .collect()
}

#[test]
fn oracle_agreement_across_workers_and_policies_u32() {
    let mut sets = Vec::new();
    let mut oracles = Vec::new();
    // Mix clustered, stride, empty, singleton, and uniform sets in full u32.
    for i in 0..4 {
        let (s, o) = make_clustered_u32(0x100 + i, 512, 4);
        sets.push(s);
        oracles.push(o);
    }
    let d = Domain::new(32).unwrap();
    // Stride set (0 retained bytes in Prepared32).
    let stride_keys: Vec<u64> = (0..256).map(|k| 1000 + k * 7).collect();
    oracles.push(stride_keys.iter().copied().collect());
    sets.push(AdaptiveSet::from_u64(d, stride_keys).unwrap());
    // Empty set.
    oracles.push(BTreeSet::new());
    sets.push(AdaptiveSet::from_u64(d, std::iter::empty()).unwrap());
    // Singleton set.
    oracles.push([42u64].into_iter().collect());
    sets.push(AdaptiveSet::from_u64(d, [42u64]).unwrap());
    // Uniform sparse set.
    let (s, o) = make_uniform_u32(0x999, 512);
    sets.push(s);
    oracles.push(o);

    let pairs = make_pairs(sets.len(), 200, 0x55aa);
    let expected: Vec<Count> = pairs
        .iter()
        .map(|&(l, r)| oracle_intersection(&oracles[l], &oracles[r]))
        .collect();

    for policy in [
        Prepared32Policy::Never,
        Prepared32Policy::Auto,
        Prepared32Policy::Force,
    ] {
        for workers in [
            Workers::Fixed(1),
            Workers::Fixed(2),
            Workers::Fixed(4),
            Workers::Fixed(8),
            Workers::AutoMax(4),
            Workers::Auto,
        ] {
            let opts = BatchOptions::default()
                .with_workers(workers)
                .with_prepared32(policy);
            let out = batch_intersection_counts(&sets, &pairs, opts).unwrap();
            assert_eq!(
                out.counts, expected,
                "mismatch for {policy:?} / {workers:?}"
            );
            assert_eq!(out.report.pairs, pairs.len());
            assert_eq!(
                out.report.prepared32_pairs + out.report.direct_pairs,
                pairs.len()
            );
            if policy == Prepared32Policy::Never {
                assert_eq!(out.report.prepared32_pairs, 0);
                assert_eq!(out.report.prepared32_built, 0);
                assert_eq!(out.report.prepared32_bytes, 0);
            }
            if policy == Prepared32Policy::Force {
                assert_eq!(out.report.prepared32_pairs, pairs.len());
            }
        }
    }
}

#[test]
fn oracle_agreement_clipped_64_and_1024_bit_domains() {
    // 40-bit clipped domain [0, 10_000_000).
    let d40 = Domain::with_len(40, 10_000_000u64).unwrap();
    let mut rng = Rng::new(0x4040);
    let mut sets40 = Vec::new();
    let mut oracles40 = Vec::new();
    for _ in 0..4 {
        let keys: Vec<u64> = (0..400).map(|_| rng.next_u64() % 10_000_000).collect();
        oracles40.push(keys.iter().copied().collect::<BTreeSet<_>>());
        sets40.push(AdaptiveSet::from_u64(d40, keys).unwrap());
    }
    let pairs40 = make_pairs(sets40.len(), 64, 0x1234);
    let expected40: Vec<Count> = pairs40
        .iter()
        .map(|&(l, r)| oracle_intersection(&oracles40[l], &oracles40[r]))
        .collect();
    // Auto Prepared32 must gracefully fall back to direct intersection on non-u32 domains.
    let out40 = batch_intersection_counts(
        &sets40,
        &pairs40,
        BatchOptions::default()
            .with_workers(Workers::Fixed(4))
            .with_prepared32(Prepared32Policy::Auto),
    )
    .unwrap();
    assert_eq!(out40.counts, expected40);
    assert_eq!(out40.report.prepared32_built, 0);
    assert_eq!(out40.report.prepared32_pairs, 0);
    assert_eq!(out40.report.direct_pairs, pairs40.len());

    // 1,024-bit domain with shared high prefix.
    let d1024 = Domain::new(1024).unwrap();
    let make_wide = |start: u16, end: u16| {
        let keys: Vec<[u8; 128]> = (start..end)
            .map(|i| {
                let mut k = [0xab; 128];
                k[126..].copy_from_slice(&i.to_be_bytes());
                k
            })
            .collect();
        AdaptiveSet::from_keys(d1024, keys).unwrap()
    };
    let sets1024 = vec![make_wide(0, 300), make_wide(150, 450), make_wide(250, 500)];
    let pairs1024 = vec![(0, 1), (1, 2), (0, 2), (0, 0)];
    let out1024 = batch_intersection_counts(
        &sets1024,
        &pairs1024,
        BatchOptions::default()
            .with_workers(Workers::Fixed(3))
            .with_prepared32(Prepared32Policy::Auto),
    )
    .unwrap();
    assert_eq!(
        out1024.counts,
        vec![150.into(), 200.into(), 50.into(), 300.into()]
    );
    assert_eq!(out1024.report.prepared32_built, 0);
}

#[test]
fn upfront_validation_and_deterministic_errors() {
    let d32 = Domain::new(32).unwrap();
    let d32_clipped = Domain::with_len(32, 1000u64).unwrap();
    let d64 = Domain::new(64).unwrap();

    let s0 = AdaptiveSet::from_u64(d32, 0..100).unwrap();
    let s1 = AdaptiveSet::from_u64(d64, 0..100).unwrap();
    let s2 = AdaptiveSet::from_u64(d32_clipped, 0..100).unwrap();
    let sets = [s0, s1, s2];

    // Invalid worker counts: 0 and pathological Fixed(> MAX_WORKERS), even on empty pairs.
    for bad in [
        Workers::Fixed(0),
        Workers::AutoMax(0),
        Workers::Fixed(MAX_WORKERS + 1),
        Workers::Fixed(usize::MAX),
    ] {
        assert_eq!(
            batch_intersection_counts(&sets, &[], BatchOptions::default().with_workers(bad)),
            Err(Error::InvalidWorkers)
        );
        assert_eq!(
            BatchExecutor::new(sets.to_vec(), BatchOptions::default().with_workers(bad))
                .unwrap_err(),
            Error::InvalidWorkers
        );
    }

    // Invalid set index checked identically across worker counts.
    for w in [Workers::Fixed(1), Workers::Fixed(4), Workers::Auto] {
        let err = batch_intersection_counts(
            &sets,
            &[(0, 0), (1, 9), (0, 1)],
            BatchOptions::default().with_workers(w),
        )
        .unwrap_err();
        assert_eq!(err, Error::InvalidSetIndex { index: 9, sets: 3 });
    }

    // Domain mismatch checked upfront in pair order, identical across worker counts.
    for w in [Workers::Fixed(1), Workers::Fixed(4), Workers::Auto] {
        let err = batch_intersection_counts(
            &sets,
            &[(0, 0), (0, 1), (0, 2)],
            BatchOptions::default().with_workers(w),
        )
        .unwrap_err();
        assert_eq!(
            err,
            Error::DomainMismatch {
                pair: 1,
                left: 0,
                right: 1,
            }
        );
    }

    // Clipped 32-bit vs full 32-bit is also a domain mismatch.
    let err = batch_intersection_counts(&sets, &[(0, 2)], BatchOptions::default()).unwrap_err();
    assert_eq!(
        err,
        Error::DomainMismatch {
            pair: 0,
            left: 0,
            right: 2,
        }
    );

    // Forced Prepared32 rejects clipped 32-bit and 64-bit domains.
    let forced = BatchOptions::default().with_prepared32(Prepared32Policy::Force);
    assert_eq!(
        batch_intersection_counts(&sets, &[(2, 2)], forced).unwrap_err(),
        Error::IncompatibleDomain { index: 2 }
    );
    assert_eq!(
        batch_intersection_counts(&sets, &[(1, 1)], forced).unwrap_err(),
        Error::IncompatibleDomain { index: 1 }
    );
    // Mixed slice works with Force if only full-32-bit sets participate.
    let ok = batch_intersection_counts(&sets, &[(0, 0)], forced).unwrap();
    assert_eq!(ok.counts, vec![100.into()]);

    // BatchExecutor::new with Force checks all stored sets upfront.
    assert_eq!(
        BatchExecutor::new(sets.to_vec(), forced).unwrap_err(),
        Error::IncompatibleDomain { index: 1 }
    );
}

#[test]
fn serial_fallback_on_small_and_tiny_jobs() {
    let d = Domain::new(32).unwrap();
    // Unfavorable for threading: tiny sets (32 keys each) even with 256 pairs.
    let tiny_sets: Vec<AdaptiveSet> = (0..8)
        .map(|i| AdaptiveSet::from_u64(d, (i * 10)..(i * 10 + 32)).unwrap())
        .collect();
    let pairs = make_pairs(tiny_sets.len(), 256, 0xbeef);

    let out = batch_intersection_counts(
        &tiny_sets,
        &pairs,
        BatchOptions::default().with_workers(Workers::Auto),
    )
    .unwrap();
    assert_eq!(out.report.workers_used, 1);
    assert!(out.report.serial_fallback);

    // Explicit Fixed(1) is serial without serial_fallback flag.
    let out_fixed1 = batch_intersection_counts(
        &tiny_sets,
        &pairs,
        BatchOptions::default().with_workers(Workers::Fixed(1)),
    )
    .unwrap();
    assert_eq!(out_fixed1.report.workers_used, 1);
    assert!(!out_fixed1.report.serial_fallback);
    assert_eq!(out_fixed1.counts, out.counts);

    // Empty pair list succeeds cleanly with 0 workers used.
    let out_empty = batch_intersection_counts(&tiny_sets, &[], BatchOptions::default()).unwrap();
    assert!(out_empty.counts.is_empty());
    assert_eq!(out_empty.report.workers_used, 0);
    assert!(!out_empty.report.serial_fallback);

    let mut exec_empty = BatchExecutor::new(tiny_sets.clone(), BatchOptions::default()).unwrap();
    let out_exec_empty = exec_empty.intersection_counts(&[]).unwrap();
    assert!(out_exec_empty.counts.is_empty());
    assert_eq!(out_exec_empty.report.workers_used, 0);

    // Explicit Fixed(N) never spawns more threads than pairs, and reports exact chunk count:
    // 5 pairs with Fixed(4) -> ceil(5/4) = 2 per chunk -> 3 chunks -> workers_used == 3.
    let out_capped = batch_intersection_counts(
        &tiny_sets,
        &[(0, 1), (1, 2)],
        BatchOptions::default().with_workers(Workers::Fixed(16)),
    )
    .unwrap();
    assert_eq!(out_capped.report.workers_used, 2);

    let out_five = batch_intersection_counts(
        &tiny_sets,
        &[(0, 1), (1, 2), (2, 3), (3, 4), (4, 5)],
        BatchOptions::default().with_workers(Workers::Fixed(4)),
    )
    .unwrap();
    assert_eq!(out_five.report.workers_used, 3);

    // AutoMax(usize::MAX) is safely bounded by host parallelism and MAX_WORKERS.
    let out_huge_cap = batch_intersection_counts(
        &tiny_sets,
        &pairs,
        BatchOptions::default().with_workers(Workers::AutoMax(usize::MAX)),
    )
    .unwrap();
    assert!(out_huge_cap.report.workers_used <= MAX_WORKERS);

    // Fast Prepared32 with small pair count (64 pairs of 8k sets) stays serial under Auto.
    let med_sets: Vec<AdaptiveSet> = (0..4)
        .map(|i| make_clustered_u32(0x777 + i, 8_192, 8).0)
        .collect();
    let small_pairs = make_pairs(4, 64, 0x111);
    let out_prep_small = batch_intersection_counts(
        &med_sets,
        &small_pairs,
        BatchOptions::default()
            .with_workers(Workers::Auto)
            .with_prepared32(Prepared32Policy::Force),
    )
    .unwrap();
    assert_eq!(out_prep_small.report.workers_used, 1);
    assert!(out_prep_small.report.serial_fallback);
}

#[test]
fn auto_scales_up_on_large_jobs_and_respects_automax() {
    let sets: Vec<AdaptiveSet> = (0..4)
        .map(|i| make_clustered_u32(0x300 + i, 8_192, 8).0)
        .collect();
    let pairs = make_pairs(sets.len(), 64, 0x444);
    let opts = BatchOptions::default();
    assert_eq!(opts, BatchOptions::new());
    assert_eq!(Workers::default(), Workers::Fixed(1));
    assert_eq!(opts.workers, Workers::Fixed(1));
    assert_eq!(opts.prepared32, Prepared32Policy::Never);
    let default = batch_intersection_counts(&sets, &pairs, opts).unwrap();
    assert_eq!(default.report.workers_used, 1);
    assert!(!default.report.serial_fallback);
    assert_eq!(default.report.prepared32_built, 0);

    // Direct AdaptiveSet: 64 * 8192 = 524,288 work units -> scales up to AutoMax(3).
    let out = batch_intersection_counts(
        &sets,
        &pairs,
        BatchOptions::default().with_workers(Workers::AutoMax(3)),
    )
    .unwrap();
    let serial = batch_intersection_counts(
        &sets,
        &pairs,
        BatchOptions::default().with_workers(Workers::Fixed(1)),
    )
    .unwrap();
    assert_eq!(out.counts, serial.counts);
    assert!(out.report.workers_used <= 3);
    if std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        >= 2
    {
        assert!(out.report.workers_used >= 2);
        assert!(!out.report.serial_fallback);
    }
}

#[test]
fn prepared32_budget_refusal_force_vs_auto() {
    let sets: Vec<AdaptiveSet> = (0..4)
        .map(|i| make_clustered_u32(0x888 + i, 2_048, 4).0)
        .collect();
    let pairs = make_pairs(sets.len(), 64, 0x222);

    // Measure exact prepared bytes for all 4 sets.
    let full_bytes: usize = sets
        .iter()
        .map(|s| s.prepare32().unwrap().retained_bytes())
        .sum();
    assert!(full_bytes > 512);
    let half_budget = full_bytes / 2;

    // Force refuses strictly when budget is below full requirement.
    let err = batch_intersection_counts(
        &sets,
        &pairs,
        BatchOptions::default()
            .with_prepared32(Prepared32Policy::Force)
            .with_max_prep_bytes(half_budget),
    )
    .unwrap_err();
    match err {
        Error::BudgetExceeded {
            requested_bytes,
            limit_bytes,
        } => {
            assert!(requested_bytes > half_budget);
            assert_eq!(limit_bytes, half_budget);
        }
        other => panic!("expected BudgetExceeded, got {other:?}"),
    }

    // BatchExecutor::new with Force also refuses strictly.
    assert!(matches!(
        BatchExecutor::new(
            sets.clone(),
            BatchOptions::default()
                .with_prepared32(Prepared32Policy::Force)
                .with_max_prep_bytes(half_budget),
        ),
        Err(Error::BudgetExceeded { .. })
    ));

    // Exact budget succeeds for Force.
    let ok_force = batch_intersection_counts(
        &sets,
        &pairs,
        BatchOptions::default()
            .with_prepared32(Prepared32Policy::Force)
            .with_max_prep_bytes(full_bytes),
    )
    .unwrap();
    assert_eq!(ok_force.report.prepared32_bytes, full_bytes);
    assert_eq!(ok_force.report.prepared32_pairs, pairs.len());

    // Auto under half_budget stays within cap, records refusals, and returns exact counts.
    let ok_auto = batch_intersection_counts(
        &sets,
        &pairs,
        BatchOptions::default()
            .with_prepared32(Prepared32Policy::Auto)
            .with_max_prep_bytes(half_budget),
    )
    .unwrap();
    assert_eq!(ok_auto.counts, ok_force.counts);
    assert!(ok_auto.report.prepared32_bytes <= half_budget);
    assert!(ok_auto.report.prepared32_refused_budget > 0);
    assert!(ok_auto.report.direct_pairs > 0);

    // Zero budget under Auto skips preparation cleanly and still returns exact counts.
    let ok_zero = batch_intersection_counts(
        &sets,
        &pairs,
        BatchOptions::default()
            .with_prepared32(Prepared32Policy::Auto)
            .with_max_prep_bytes(0),
    )
    .unwrap();
    assert_eq!(ok_zero.counts, ok_force.counts);
    assert_eq!(ok_zero.report.prepared32_built, 0);
    assert_eq!(ok_zero.report.prepared32_bytes, 0);
    assert_eq!(ok_zero.report.prepared32_refused_budget, 4);

    // Stride set has 0 retained bytes, so even max_prep_bytes = 0 succeeds under Force.
    let d = Domain::new(32).unwrap();
    let stride_a = AdaptiveSet::from_u64(d, (0..256).map(|k| k * 3)).unwrap();
    let stride_b = AdaptiveSet::from_u64(d, (0..256).map(|k| k * 5)).unwrap();
    let ok_stride = batch_intersection_counts(
        &[stride_a, stride_b],
        &[(0, 1)],
        BatchOptions::default()
            .with_prepared32(Prepared32Policy::Force)
            .with_max_prep_bytes(0),
    )
    .unwrap();
    assert_eq!(ok_stride.report.prepared32_bytes, 0);
    assert_eq!(ok_stride.report.prepared32_pairs, 1);
}

#[test]
fn batch_executor_reuses_prepared32_and_preserves_state_on_error() {
    let sets: Vec<AdaptiveSet> = (0..4)
        .map(|i| make_clustered_u32(0xabc + i, 1_024, 4).0)
        .collect();
    let small_batch = vec![(0, 1), (2, 3), (0, 2), (1, 3)]; // 2 uses per set

    let opts = BatchOptions::default()
        .with_workers(Workers::AutoMax(4))
        .with_prepared32(Prepared32Policy::Auto)
        .with_min_prep_reuse(6);
    let mut exec = BatchExecutor::new(sets.clone(), opts).unwrap();
    assert_eq!(exec.len(), 4);
    assert!(!exec.is_empty());
    assert_eq!(exec.prepared32_count(), 0);
    assert_eq!(exec.prepared32_bytes(), 0);

    // Batch 1 (2 uses/set < 6): stays on direct AdaptiveSet.
    let r1 = exec.intersection_counts(&small_batch).unwrap();
    assert_eq!(r1.report.prepared32_built, 0);
    assert_eq!(r1.report.prepared32_cached, 0);
    assert_eq!(r1.report.direct_pairs, 4);

    // Invalid call leaves counters & cache untouched.
    assert_eq!(
        exec.intersection_counts(&[(0, 99)]),
        Err(Error::InvalidSetIndex { index: 99, sets: 4 })
    );
    assert_eq!(exec.prepared32_count(), 0);

    // Batch 2 (4 cumulative uses/set < 6): still direct.
    let r2 = exec.intersection_counts(&small_batch).unwrap();
    assert_eq!(r2.counts, r1.counts);
    assert_eq!(r2.report.prepared32_built, 0);

    // Batch 3 (6 cumulative uses/set >= 6): promotes all 4 sets once.
    let r3 = exec.intersection_counts(&small_batch).unwrap();
    assert_eq!(r3.counts, r1.counts);
    assert_eq!(r3.report.prepared32_built, 4);
    assert_eq!(r3.report.prepared32_cached, 4);
    assert_eq!(r3.report.prepared32_pairs, 4);
    assert!(exec.prepared32_bytes() > 0);

    // Batch 4: 0 newly built, reuses cached indices.
    let r4 = exec.intersection_counts(&small_batch).unwrap();
    assert_eq!(r4.counts, r1.counts);
    assert_eq!(r4.report.prepared32_built, 0);
    assert_eq!(r4.report.prepared32_cached, 4);
    assert_eq!(r4.report.prepared32_pairs, 4);

    // Readonly path uses cached indices without &mut self.
    let ro = exec
        .intersection_counts_readonly(&small_batch, Workers::Fixed(2))
        .unwrap();
    assert_eq!(ro.counts, r1.counts);
    assert_eq!(ro.report.prepared32_built, 0);
    assert_eq!(ro.report.prepared32_pairs, 4);
    assert_eq!(ro.report.workers_used, 2);

    // Clear resets Auto cache and counters.
    exec.clear_prepared32();
    assert_eq!(exec.prepared32_count(), 0);
    assert_eq!(exec.prepared32_bytes(), 0);
    let r5 = exec.intersection_counts(&small_batch).unwrap();
    assert_eq!(r5.counts, r1.counts);
    assert_eq!(r5.report.prepared32_built, 0);
}

#[test]
fn unfavorable_uniform_sparse_still_exact_and_one_shot_skips_auto_prep() {
    let mut sets = Vec::new();
    let mut oracles = Vec::new();
    for i in 0..4 {
        let (s, o) = make_uniform_u32(0xdead + i, 2_048);
        sets.push(s);
        oracles.push(o);
    }
    // One-shot low reuse (2 pairs total, 1 use per set): Auto skips prep completely.
    let one_shot = vec![(0, 1), (2, 3)];
    let expected_one: Vec<Count> = one_shot
        .iter()
        .map(|&(l, r)| oracle_intersection(&oracles[l], &oracles[r]))
        .collect();
    let out_one = batch_intersection_counts(
        &sets,
        &one_shot,
        BatchOptions::default()
            .with_workers(Workers::Auto)
            .with_prepared32(Prepared32Policy::Auto),
    )
    .unwrap();
    assert_eq!(out_one.counts, expected_one);
    assert_eq!(out_one.report.prepared32_built, 0);
    assert_eq!(out_one.report.workers_used, 1);
    assert!(out_one.report.serial_fallback);

    // High-reuse uniform sparse: exact agreement between Never, Auto and Force.
    let many = make_pairs(sets.len(), 64, 0xface);
    let expected_many: Vec<Count> = many
        .iter()
        .map(|&(l, r)| oracle_intersection(&oracles[l], &oracles[r]))
        .collect();
    for policy in [
        Prepared32Policy::Never,
        Prepared32Policy::Auto,
        Prepared32Policy::Force,
    ] {
        let out = batch_intersection_counts(
            &sets,
            &many,
            BatchOptions::default().with_prepared32(policy),
        )
        .unwrap();
        assert_eq!(out.counts, expected_many);
    }
}

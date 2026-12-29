//! Independent oracle, budget, policy and counterexample tests for
//! `AdaptiveSet::optimize`.

use std::collections::BTreeSet;
use sultanset::{
    AdaptiveSet, Count, Domain, Error, Rule, Set,
    adaptive::{Goal, Layout, Options, Search},
};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

fn flat_u64(iter: impl IntoIterator<Item = u64>) -> Vec<u8> {
    let s: BTreeSet<u64> = iter.into_iter().collect();
    s.into_iter().flat_map(u64::to_be_bytes).collect()
}

fn wide_key(prefix: u8, tail: u64) -> [u8; 128] {
    let mut k = [prefix; 128];
    k[120..].copy_from_slice(&tail.to_be_bytes());
    k
}

fn verify_equivalent(a: &AdaptiveSet, b: &AdaptiveSet, probes: &[Vec<u8>]) {
    assert_eq!(a.domain(), b.domain());
    assert_eq!(a.cardinality(), b.cardinality());
    let n = a.cardinality().try_usize().unwrap();
    assert_eq!(a.to_sorted_bytes(n).unwrap(), b.to_sorted_bytes(n).unwrap());
    assert!(a.iter().eq(b.iter()));
    assert_eq!(a.overlap(b).unwrap(), (n as u64).into());
    assert_eq!(b.overlap(a).unwrap(), (n as u64).into());
    assert_eq!(a.rank(a.domain().length()), b.rank(b.domain().length()));
    assert_eq!(a.select(n as u64), None);
    assert_eq!(b.select(n as u64), None);
    for idx in [0, n / 3, n / 2, n.saturating_sub(1)] {
        if idx < n {
            assert_eq!(a.select(idx as u64), b.select(idx as u64));
        }
    }
    for key in probes {
        assert_eq!(a.contains_bytes(key), b.contains_bytes(key));
        if a.domain().address(key).is_ok() {
            assert_eq!(a.rank_bytes(key), b.rank_bytes(key));
        }
    }
}

#[test]
fn clipped_powersets_preserve_domain_and_answers() {
    for length in 0..=8u8 {
        let d = Domain::with_len(3, length as u64).unwrap();
        let all_probes: Vec<Vec<u8>> = (0..10u8).map(|i| vec![i]).collect();
        let odd = Set::rule(d, Rule::Bit(2)).unwrap();
        for bits in 0..(1u16 << length) {
            let rows: Vec<Vec<u8>> = (0..length)
                .filter(|i| bits & (1 << i) != 0)
                .map(|i| vec![i])
                .collect();
            let raw = rows.concat();
            for opts in [
                Options::default(),
                Options::default().with_layout(Layout::Packed),
                Options::default().with_layout(Layout::Projected),
                Options::default().with_layout(Layout::Regional),
            ] {
                let base = AdaptiveSet::from_sorted_bytes(d, raw.clone(), opts).unwrap();
                let before_layout = base.layout();
                let before_bytes = base.retained_bytes();
                for goal in [Goal::Space, Goal::Membership] {
                    let opt = base.optimize(goal, usize::MAX).unwrap();
                    verify_equivalent(&base, &opt, &all_probes);
                    assert_eq!(
                        base.intersection_count(&odd).unwrap(),
                        opt.intersection_count(&odd).unwrap()
                    );
                    if goal == Goal::Space {
                        assert!(opt.retained_bytes() <= base.retained_bytes());
                    }
                    // Original set stays immutable.
                    assert_eq!(base.layout(), before_layout);
                    assert_eq!(base.retained_bytes(), before_bytes);
                }
            }
        }
    }
}

#[test]
fn wide_and_boundary_domains_and_empty_sets() {
    for width in [1, 7, 8, 9, 31, 32, 63, 64, 65, 128, 512, 1023, 1024] {
        let d = Domain::new(width).unwrap();
        let stride = d.byte_len();
        // Empty set forced into Projected has non-zero template bytes; Space shrinks to 0.
        let empty_proj = AdaptiveSet::from_sorted_bytes(
            d,
            Vec::new(),
            Options::default().with_layout(Layout::Projected),
        )
        .unwrap();
        assert_eq!(empty_proj.retained_bytes(), stride);
        let shrunk = empty_proj.optimize(Goal::Space, stride).unwrap();
        assert_eq!(shrunk.layout(), Layout::Packed);
        assert_eq!(shrunk.retained_bytes(), 0);
        assert_eq!(shrunk.optimize(Goal::Space, 0).unwrap().retained_bytes(), 0);
        assert_eq!(
            shrunk
                .optimize(Goal::Membership, 0)
                .unwrap()
                .retained_bytes(),
            0
        );

        // Extreme endpoints (0 and max key in domain).
        let zero = vec![0u8; stride];
        let mut max = vec![0xffu8; stride];
        let pad = 8 * stride - width;
        if pad > 0 {
            max[0] >>= pad;
        }
        let raw = if width == 1 {
            vec![0, 1]
        } else {
            [zero.clone(), max.clone()].concat()
        };
        let base = AdaptiveSet::from_sorted_bytes(d, raw, Options::default()).unwrap();
        for goal in [Goal::Space, Goal::Membership] {
            let opt = base.optimize(goal, usize::MAX).unwrap();
            verify_equivalent(&base, &opt, &[zero.clone(), max.clone()]);
        }
    }
}

#[test]
fn budget_and_materialization_boundaries() {
    let d = Domain::new(64).unwrap();
    // Stride 12345 with 2,000 keys:
    // raw = 16,000 B; Projected ~ 6,008 B (or 8,008 B); Regional = 40 B.
    let raw = flat_u64((0..2000u64).map(|i| 7 + i * 12_345));
    let raw_len = raw.len();

    // 1. Packed input borrows keys with zero materialization.
    let packed = AdaptiveSet::from_sorted_bytes(
        d,
        raw.clone(),
        Options::default().with_layout(Layout::Packed),
    )
    .unwrap();
    assert_eq!(packed.retained_bytes(), raw_len);
    assert_eq!(
        packed.optimize(Goal::Space, raw_len - 1).unwrap_err(),
        Error::Capacity
    );
    assert_eq!(
        packed.optimize(Goal::Membership, raw_len - 1).unwrap_err(),
        Error::Capacity
    );

    let full_reg = AdaptiveSet::from_sorted_bytes(
        d,
        raw.clone(),
        Options::default().with_layout(Layout::Regional),
    )
    .unwrap();
    let reg_bytes = full_reg.retained_bytes();
    assert!(reg_bytes <= 64);

    // Exact budget for Packed -> Regional with zero materialization:
    let exact_packed = raw_len + reg_bytes;
    let under_packed = packed.optimize(Goal::Space, exact_packed - 1).unwrap();
    assert_eq!(under_packed.layout(), Layout::Packed);
    let at_packed = packed.optimize(Goal::Space, exact_packed).unwrap();
    assert_eq!(at_packed.layout(), Layout::Regional);
    assert_eq!(at_packed.retained_bytes(), reg_bytes);

    // 2. Non-packed input (Projected) must charge materialization (raw_len).
    let proj = AdaptiveSet::from_sorted_bytes(d, raw.clone(), Options::default()).unwrap();
    assert_eq!(proj.layout(), Layout::Projected);
    let proj_bytes = proj.retained_bytes();
    assert_eq!(
        proj.optimize(Goal::Space, proj_bytes - 1).unwrap_err(),
        Error::Capacity
    );
    // Below current + raw_len: cannot materialize, keeps Projected without error.
    let no_mat = proj
        .optimize(Goal::Space, proj_bytes + raw_len - 1)
        .unwrap();
    assert_eq!(no_mat.layout(), Layout::Projected);
    // Enough for materialization, 1 byte short of Regional build: keeps Projected.
    let exact_proj = proj_bytes + raw_len + reg_bytes;
    let short_build = proj.optimize(Goal::Space, exact_proj - 1).unwrap();
    assert_eq!(short_build.layout(), Layout::Projected);
    // Exact peak budget succeeds!
    let ok_proj = proj.optimize(Goal::Space, exact_proj).unwrap();
    assert_eq!(ok_proj.layout(), Layout::Regional);
    assert_eq!(ok_proj.retained_bytes(), reg_bytes);

    // 3. Spare capacity on Packed shrinks under Goal::Space.
    let mut spare = Vec::with_capacity(raw_len * 2);
    spare.extend_from_slice(&raw);
    let rand_raw = {
        let mut rng = Rng(0x7777);
        flat_u64((0..500).map(|_| rng.next()))
    };
    let mut padded_rand = Vec::with_capacity(rand_raw.len() * 3);
    padded_rand.extend_from_slice(&rand_raw);
    let bloated = AdaptiveSet::from_sorted_bytes(
        d,
        padded_rand,
        Options::default().with_layout(Layout::Packed),
    )
    .unwrap();
    assert!(bloated.retained_bytes() >= rand_raw.len() * 3);
    let trimmed = bloated.optimize(Goal::Space, usize::MAX).unwrap();
    assert_eq!(trimmed.layout(), Layout::Packed);
    assert_eq!(trimmed.retained_bytes(), rand_raw.len());
}

#[test]
fn space_uses_regions_and_shrinks_forced_bad_regional() {
    let d1024 = Domain::new(1024).unwrap();
    // 128 runs differing in top byte only (13 total varying bits): forced Regional is ~1 MiB,
    // while Dense is ~1,280 B.
    let runs_128: Vec<u8> = (0..128u8)
        .flat_map(|g| {
            (0..64u64).map(move |i| {
                let mut k = [0u8; 128];
                k[0] = g;
                k[120..].copy_from_slice(&i.to_be_bytes());
                k
            })
        })
        .flatten()
        .collect();
    let bad_reg = AdaptiveSet::from_sorted_bytes(
        d1024,
        runs_128,
        Options::default().with_layout(Layout::Regional),
    )
    .unwrap();
    assert_eq!(bad_reg.layout(), Layout::Regional);
    assert!(bad_reg.retained_bytes() > 500_000);
    let fixed = bad_reg.optimize(Goal::Space, usize::MAX).unwrap();
    assert_eq!(fixed.layout(), Layout::Dense);
    assert!(fixed.retained_bytes() <= 2048);
    assert_eq!(
        fixed.to_sorted_bytes(8192).unwrap(),
        bad_reg.to_sorted_bytes(8192).unwrap()
    );
}

#[test]
fn membership_policy_choices_and_roundtrips() {
    let mut rng = Rng(0x2026_1228_9999);
    let d64 = Domain::new(64).unwrap();
    let d1024 = Domain::new(1024).unwrap();

    // 1. M18 regression: dense 64-bit window prefers Regional under Space,
    //    switches to Dense under Membership!
    let dense_win = flat_u64((0..16_384).map(|_| rng.next() & 0x7fff));
    let space_win = AdaptiveSet::from_sorted_bytes(
        d64,
        dense_win.clone(),
        Options::default().with_search(Search::Regions),
    )
    .unwrap();
    assert_eq!(space_win.layout(), Layout::Regional);
    let fast_win = space_win.optimize(Goal::Membership, usize::MAX).unwrap();
    assert_eq!(fast_win.layout(), Layout::Dense);
    // Roundtrip back to Space recovers Regional.
    let back_space = fast_win.optimize(Goal::Space, usize::MAX).unwrap();
    assert_eq!(back_space.layout(), Layout::Regional);
    verify_equivalent(&space_win, &fast_win, &[0u64.to_be_bytes().to_vec()]);

    // 2. Power-of-2 stride: Space picks Regional (40 B), Membership picks Dense!
    let pow2 = flat_u64((0..8192u64).map(|i| 0xabcd_0000_0000_0000 + i * 8));
    let def_pow2 = AdaptiveSet::from_sorted_bytes(d64, pow2, Options::default()).unwrap();
    let space_pow2 = def_pow2.optimize(Goal::Space, usize::MAX).unwrap();
    assert_eq!(space_pow2.layout(), Layout::Regional);
    assert!(space_pow2.retained_bytes() <= 64);
    let mem_pow2 = space_pow2.optimize(Goal::Membership, usize::MAX).unwrap();
    assert_eq!(mem_pow2.layout(), Layout::Dense);

    // 3. Moderate dense window (default Projected -> Membership Dense).
    let mod_win = flat_u64((0..2048).map(|_| 0x1234_5678_0000_0000 | (rng.next() & 0xffff)));
    let def_mod = AdaptiveSet::from_sorted_bytes(d64, mod_win, Options::default()).unwrap();
    assert_eq!(def_mod.layout(), Layout::Projected);
    let mem_mod = def_mod.optimize(Goal::Membership, usize::MAX).unwrap();
    assert_eq!(mem_mod.layout(), Layout::Dense);

    // 4a. Dense + 3 single-bit outliers (only 15 total varying bits -> 4 KiB Dense absorbs them!).
    let few_bit_outliers =
        flat_u64(
            (0..4096u64)
                .filter(|i| i % 3 != 0)
                .chain([1u64 << 60, 1u64 << 55, 1u64 << 50]),
        );
    let packed_few = AdaptiveSet::from_sorted_bytes(
        d64,
        few_bit_outliers,
        Options::default().with_layout(Layout::Packed),
    )
    .unwrap();
    assert_eq!(
        packed_few
            .optimize(Goal::Membership, usize::MAX)
            .unwrap()
            .layout(),
        Layout::Dense
    );

    // 4b. Dense + random high-entropy outliers (many varying bits -> Dense impossible,
    //     Tier 2 DenseExceptions wins over Packed!).
    let outliers = flat_u64((0..4096u64).filter(|i| i % 3 != 0).chain([
        0xdead_beef_cafe_0001,
        0x1357_9bdf_2468_ace1,
        0xfeed_face_b00c_1234,
        0x8765_4321_9abc_def0,
    ]));
    let packed_out = AdaptiveSet::from_sorted_bytes(
        d64,
        outliers,
        Options::default().with_layout(Layout::Packed),
    )
    .unwrap();
    let mem_out = packed_out.optimize(Goal::Membership, usize::MAX).unwrap();
    assert_eq!(mem_out.layout(), Layout::DenseExceptions);

    // 5. Non-power-of-2 stride (default Projected -> Membership Regional progression).
    let stride = flat_u64((0..20_000u64).map(|i| 7 + i * 12_345));
    let def_stride = AdaptiveSet::from_sorted_bytes(d64, stride, Options::default()).unwrap();
    assert_eq!(def_stride.layout(), Layout::Projected);
    let mem_stride = def_stride.optimize(Goal::Membership, usize::MAX).unwrap();
    assert_eq!(mem_stride.layout(), Layout::Regional);
    assert!(mem_stride.retained_bytes() <= 64);

    // 6. Wide 1024-bit 8-strides (default MaskedList -> Membership Regional).
    let eight: Vec<u8> = (0..8u8)
        .flat_map(|g| (0..1024u64).map(move |i| wide_key(g, i * (2 * g as u64 + 1))))
        .flatten()
        .collect();
    let def_eight = AdaptiveSet::from_sorted_bytes(d1024, eight, Options::default()).unwrap();
    let mem_eight = def_eight.optimize(Goal::Membership, usize::MAX).unwrap();
    assert_eq!(mem_eight.layout(), Layout::Regional);
    assert!(mem_eight.retained_bytes() < def_eight.retained_bytes() / 100);

    // 7. Sparse 64-bit Projected beyond bitmap density limit -> Packed (Tier 4).
    let sparse_proj =
        flat_u64((0..2048).map(|_| 0x1234_0000_0000_0000 | (rng.next() & 0x00ff_ffff)));
    let def_sp = AdaptiveSet::from_sorted_bytes(d64, sparse_proj, Options::default()).unwrap();
    assert_eq!(def_sp.layout(), Layout::Projected);
    let mem_sp = def_sp.optimize(Goal::Membership, usize::MAX).unwrap();
    assert_eq!(mem_sp.layout(), Layout::Packed);

    // Idempotence across all outputs.
    for set in [
        fast_win, mem_pow2, mem_mod, mem_out, mem_stride, mem_eight, mem_sp,
    ] {
        let again = set.optimize(Goal::Membership, usize::MAX).unwrap();
        assert_eq!(again.layout(), set.layout());
        assert_eq!(again.retained_bytes(), set.retained_bytes());
    }
}

#[test]
fn membership_counterexamples_refuse_blowups_and_regressions() {
    let mut rng = Rng(0xbadc_0ffe_e000_0001);
    let d64 = Domain::new(64).unwrap();
    let d1024 = Domain::new(1024).unwrap();

    // 1. Tiny set (< 16 members) with 20 varying bits must NOT allocate a 128 KiB bitmap.
    let tiny = AdaptiveSet::from_u64(d64, [0, 1 << 20]).unwrap();
    let opt_tiny = tiny.optimize(Goal::Membership, usize::MAX).unwrap();
    assert_eq!(opt_tiny.layout(), tiny.layout());
    assert_eq!(opt_tiny.retained_bytes(), tiny.retained_bytes());

    // 2. Very sparse 2^26 span (8 MiB bitmap > 2 MiB cap) must NOT pick Dense.
    let huge_span =
        flat_u64((0..4096).map(|_| 0x1000_0000_0000_0000 | (rng.next() & ((1 << 26) - 1))));
    let def_huge = AdaptiveSet::from_sorted_bytes(d64, huge_span, Options::default()).unwrap();
    let opt_huge = def_huge.optimize(Goal::Membership, usize::MAX).unwrap();
    assert_ne!(opt_huge.layout(), Layout::Dense);
    assert!(opt_huge.retained_bytes() <= 4096 * 8);

    // 3. Random 64-bit keys must stay Packed (never degrade to suffix Regional).
    let rand64 = flat_u64((0..4096).map(|_| rng.next()));
    let packed = AdaptiveSet::from_sorted_bytes(d64, rand64, Options::default()).unwrap();
    assert_eq!(packed.layout(), Layout::Packed);
    let opt_rand = packed.optimize(Goal::Membership, usize::MAX).unwrap();
    assert_eq!(opt_rand.layout(), Layout::Packed);

    // 4. Wide 1024-bit sparse Projected (too sparse for Dense) must NOT expand to 128-byte Packed!
    let mut wide_s = BTreeSet::new();
    for _ in 0..1024 {
        wide_s.insert(wide_key(0x5a, rng.next() & ((1 << 26) - 1)));
    }
    let wide_raw: Vec<u8> = wide_s.into_iter().flatten().collect();
    let def_wide = AdaptiveSet::from_sorted_bytes(d1024, wide_raw, Options::default()).unwrap();
    assert_eq!(def_wide.layout(), Layout::Projected);
    let opt_wide = def_wide.optimize(Goal::Membership, usize::MAX).unwrap();
    assert_eq!(opt_wide.layout(), Layout::Projected);

    // 5. Clipped domain preservation under both goals.
    let clipped = Domain::with_len(64, Count::from(100_000u64)).unwrap();
    let c_set = AdaptiveSet::from_u64(clipped, (0..2000u64).map(|i| i * 3)).unwrap();
    for goal in [Goal::Space, Goal::Membership] {
        let opt = c_set.optimize(goal, usize::MAX).unwrap();
        assert_eq!(opt.domain(), clipped);
        assert_eq!(opt.contains_u64(100_000), Err(Error::OutOfDomain));
        assert_eq!(opt.contains_u64(99_999), Ok(false));
        assert_eq!(opt.contains_u64(300), Ok(true));
    }
}

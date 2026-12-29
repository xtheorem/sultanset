//! Intersection cardinality for strictly increasing `u16` slices.
//!
//! Designed for Roaring-style 16-bit array containers (0..4,096 elements per
//! slice), and exact for any strictly increasing `u16` slices in either order.
//!
//! The `simd` feature dispatches comparable and moderately skewed lists
//! (`n >= 16`, `m <= 6 * n`) to branchless meet-in-the-middle SSE4.2
//! `PCMPISTRM` (`x86::balanced`) and higher-skew lists (`m >= 32`) to AVX2
//! chunked probes (`x86::skewed`) on capable x86-64 hosts. The portable paths
//! remain available:
//! - Balanced (`n >= 24`, `m <= 2 * n`): branchless meet-in-the-middle `8x8`
//!   block merge (`merge_8x8_mitm`) advancing from both ends to hide
//!   index-update latency while accumulating in a single `[u16; 8]`.
//! - Mild to moderate skew (`8 <= m`, outside the balanced and high-skew
//!   regimes): hoisted chunk-probe with an adjacent-chunk fast path and
//!   exponential gallop (`probe_gallop::<16>` when `m >= 64` and `m >= 3 * n`,
//!   otherwise `probe_gallop::<8>`).
//! - High skew (`m >= 48 * n` and `m >= 64`): exponential gallop over
//!   32-element (64-byte cache-line) chunks with a branchless 32-lane
//!   containment probe.
//! - Very small inputs (`m < 8`) and chunk remainders: branchless scalar merge
//!   (with binary-search fallback when a long tail faces a short remainder).

#[cfg(all(feature = "simd", target_arch = "x86_64"))]
use super::x86;

/// Count common values in two strictly increasing `u16` slices.
///
/// Handles empty slices and either length order. Both slices must be strictly
/// increasing (sorted with no duplicates).
#[inline]
pub(super) fn count(a: &[u16], b: &[u16]) -> usize {
    let (mut s, mut l) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if s.is_empty() || s[s.len() - 1] < l[0] || l[l.len() - 1] < s[0] {
        return 0;
    }
    // Clip dead prefix/suffix of `l` only when both slices are large enough
    // that skipping >= 25% of `l` repays a binary search (e.g., clustered
    // inputs entering the balanced merge).
    if s.len() >= 128 && l.len() >= 256 {
        let q = l.len() / 4;
        let s_lo = s[0];
        let s_hi = s[s.len() - 1];
        let clip_lo = s_lo > l[q];
        let clip_hi = s_hi < l[l.len() - 1 - q];
        if clip_lo || clip_hi {
            let lo = if clip_lo {
                l.partition_point(|&v| v < s_lo)
            } else {
                0
            };
            let hi = if clip_hi {
                lo + l[lo..].partition_point(|&v| v <= s_hi)
            } else {
                l.len()
            };
            l = &l[lo..hi];
            if l.is_empty() {
                return 0;
            }
            if l.len() < s.len() {
                std::mem::swap(&mut s, &mut l);
            }
        }
    }
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    {
        if s.len() >= 16 && l.len() <= s.len().saturating_mul(6) {
            return x86::balanced(s, l);
        }
        if l.len() >= 32 {
            return x86::skewed(s, l);
        }
    }
    portable(s, l)
}

#[inline]
pub(super) fn portable(s: &[u16], l: &[u16]) -> usize {
    let n = s.len();
    let m = l.len();
    if m < 8 {
        return tail_branchless(s, l);
    }
    if m >= 64 && m >= n.saturating_mul(48) {
        gallop_chunks::<32>(s, l)
    } else if n >= 24 && m <= n.saturating_mul(2) {
        merge_8x8_mitm(s, l)
    } else if m >= 64 && m >= n.saturating_mul(3) {
        probe_gallop::<16>(s, l)
    } else {
        probe_gallop::<8>(s, l)
    }
}

/// Branchless two-pointer merge for small slices and short remainders.
#[inline(always)]
pub(super) fn tail_branchless(a: &[u16], b: &[u16]) -> usize {
    let (mut i, mut j, mut hits) = (0usize, 0usize, 0usize);
    let (n, m) = (a.len(), b.len());
    while i < n && j < m {
        let av = a[i];
        let bv = b[j];
        i += usize::from(av <= bv);
        j += usize::from(av >= bv);
        hits += usize::from(av == bv);
    }
    hits
}

/// Find the smallest index `k` in `slice` with `slice[k] >= target`, scanning
/// backward first when `target` lies near the end (the common remainder case).
#[inline(always)]
fn rfind_ge(slice: &[u16], target: u16) -> usize {
    let n = slice.len();
    if n > 16 && slice[n - 16] >= target {
        slice.partition_point(|&v| v < target)
    } else {
        let mut k = n;
        while k > 0 && slice[k - 1] >= target {
            k -= 1;
        }
        k
    }
}

/// Finish `s` against a short chunk remainder `rem` (`rem.len() < 32`).
/// Uses binary search when `s` is much longer than `rem` (e.g., all remaining
/// keys of `s` clustered after the last full chunk of `l`).
#[inline]
pub(super) fn finish_remainder(s: &[u16], rem: &[u16]) -> usize {
    if s.is_empty() || rem.is_empty() || s[s.len() - 1] < rem[0] || rem[rem.len() - 1] < s[0] {
        return 0;
    }
    if s.len() > rem.len().saturating_mul(8) {
        let mut rest = s;
        let mut hits = 0usize;
        for &target in rem {
            if target > s[s.len() - 1] {
                break;
            }
            match rest.binary_search(&target) {
                Ok(pos) => {
                    hits += 1;
                    rest = &rest[pos + 1..];
                }
                Err(pos) => rest = &rest[pos..],
            }
            if rest.is_empty() {
                break;
            }
        }
        return hits;
    }
    tail_branchless(s, rem)
}

#[inline(always)]
fn sum8(acc: [u16; 8]) -> usize {
    let mut hits = 0usize;
    for v in acc {
        hits += usize::from(v);
    }
    hits
}

/// Compare 8 sorted unique elements `a` against 8 sorted unique elements `bv`,
/// incrementing `acc[k]` whenever `bv[k]` matches any element of `a`.
///
/// Uniqueness of both inputs guarantees each `bv[k]` matches at most one
/// element across all blocks of `a`, so `acc[k] <= 65_536 / 8 = 8_192`.
#[inline(always)]
fn acc_8x8(acc: &mut [u16; 8], a: [u16; 8], bv: [u16; 8]) {
    let [a0, a1, a2, a3, a4, a5, a6, a7] = a;
    for k in 0..8 {
        let m0 = if bv[k] == a0 { u16::MAX } else { 0 };
        let m1 = if bv[k] == a1 { u16::MAX } else { 0 };
        let m2 = if bv[k] == a2 { u16::MAX } else { 0 };
        let m3 = if bv[k] == a3 { u16::MAX } else { 0 };
        let m4 = if bv[k] == a4 { u16::MAX } else { 0 };
        let m5 = if bv[k] == a5 { u16::MAX } else { 0 };
        let m6 = if bv[k] == a6 { u16::MAX } else { 0 };
        let m7 = if bv[k] == a7 { u16::MAX } else { 0 };
        acc[k] = acc[k].wrapping_sub(((m0 | m1) | (m2 | m3)) | ((m4 | m5) | (m6 | m7)));
    }
}

/// Match the short tail against the entire other side. Then match the
/// long tail only against full chunks on the short side to avoid double
/// counting. A whole chunk beyond the long tail's start can be skipped.
#[inline(always)]
pub(super) fn handle_remainders_8(
    s: &[u16],
    l: &[u16],
    rem_s: &[u16],
    rem_l: &[u16],
) -> (usize, usize) {
    let mut hits = 0;
    if let Some(&first) = rem_s.first() {
        hits += finish_remainder(&l[rfind_ge(l, first)..], rem_s);
    }
    let main = &s[..s.len() - rem_s.len()];
    let mut cut = main.len();
    if let Some(&first) = rem_l.first() {
        cut = rfind_ge(main, first);
        hits += finish_remainder(&main[cut..], rem_l);
    }
    (hits, cut.div_ceil(8))
}

/// Out-of-line branchless meet-in-the-middle `8x8` block merge.
///
/// Running one forward cursor `(i0, j0)` and one backward cursor `(i1, j1)` in
/// the same loop breaks the index-update dependency chain without needing any
/// partitioning binary search.
#[inline(never)]
fn merge_8x8_mitm(s: &[u16], l: &[u16]) -> usize {
    let (sa, rem_s) = s.as_chunks::<8>();
    let (la, rem_l) = l.as_chunks::<8>();
    if sa.is_empty() || la.is_empty() {
        return tail_branchless(s, l);
    }
    let (mut hits, sa_end) = handle_remainders_8(s, l, rem_s, rem_l);
    let sa = &sa[..sa_end];
    if sa.is_empty() {
        return hits;
    }
    let mut acc = [0u16; 8];
    let (mut i0, mut j0) = (0usize, 0usize);
    let (mut i1, mut j1) = (sa.len() - 1, la.len() - 1);
    while i0 < i1 && j0 < j1 {
        let av0 = sa[i0];
        let bv0 = la[j0];
        let av1 = sa[i1];
        let bv1 = la[j1];
        acc_8x8(&mut acc, av0, bv0);
        acc_8x8(&mut acc, av1, bv1);
        i0 += usize::from(av0[7] <= bv0[7]);
        j0 += usize::from(bv0[7] <= av0[7]);
        i1 -= usize::from(av1[0] >= bv1[0]);
        j1 -= usize::from(bv1[0] >= av1[0]);
    }
    while i0 <= i1 && j0 <= j1 {
        let av0 = sa[i0];
        let bv0 = la[j0];
        acc_8x8(&mut acc, av0, bv0);
        i0 += usize::from(av0[7] <= bv0[7]);
        j0 += usize::from(bv0[7] <= av0[7]);
    }
    hits += sum8(acc);
    hits
}

/// The current chunk ends below `key`. Find the first later chunk ending
/// at or above it, or return the chunk count. For moderate skew an extra
/// check of the next chunk often avoids the search entirely.
#[inline(always)]
pub(super) fn advance_chunk<const K: usize, const ADJACENT: bool>(
    chunks: &[[u16; K]],
    mut blk: usize,
    key: u16,
) -> usize {
    let nb = chunks.len();
    if ADJACENT {
        blk += 1;
        if blk == nb || chunks[blk][K - 1] >= key {
            return blk;
        }
    }
    let mut step = 1usize;
    let mut hi = blk + 1;
    while hi < nb && chunks[hi][K - 1] < key {
        blk = hi;
        step <<= 1;
        hi = blk.saturating_add(step);
    }
    if hi > nb {
        hi = nb;
    }
    let mut len = hi - blk;
    while len > 1 {
        let half = len >> 1;
        if chunks[blk + half][K - 1] < key {
            blk += half;
        }
        len -= half;
    }
    blk + 1
}

/// Reuse the same chunk for consecutive small-side keys. With K = 16,
/// the explicit groups of eight keep the inner comparisons SIMD-friendly.
#[inline(never)]
fn probe_gallop<const K: usize>(s: &[u16], l: &[u16]) -> usize {
    const { assert!(K == 8 || K == 16) };
    let (chunks, rem) = l.as_chunks::<K>();
    if let (Some(first), Some(last)) = (s.first(), chunks.last())
        && *first > last[K - 1]
    {
        return finish_remainder(s, rem);
    }
    let mut blk = 0;
    let mut si = 0;
    let mut acc = [0u16; K];
    while si < s.len() && blk < chunks.len() {
        let key = s[si];
        if chunks[blk][K - 1] < key {
            blk = advance_chunk::<K, true>(chunks, blk, key);
            if blk == chunks.len() {
                break;
            }
        }
        let values = chunks[blk];
        loop {
            let key = s[si];
            for (lanes, keys) in acc
                .as_chunks_mut::<8>()
                .0
                .iter_mut()
                .zip(values.as_chunks::<8>().0)
            {
                for k in 0..8 {
                    let mask = if keys[k] == key { u16::MAX } else { 0 };
                    lanes[k] = lanes[k].wrapping_sub(mask);
                }
            }
            si += 1;
            if si == s.len() || s[si] > values[K - 1] {
                break;
            }
        }
        blk += 1;
    }
    let mut hits = acc.into_iter().map(usize::from).sum::<usize>();
    if si < s.len() && !rem.is_empty() {
        hits += finish_remainder(&s[si..], rem);
    }
    hits
}

/// Branchless auto-vectorized membership test within a fixed-size chunk.
#[inline(always)]
fn contains_chunk<const K: usize>(block: &[u16; K], key: u16) -> bool {
    let mut any = 0u16;
    for &v in block {
        any |= u16::from(v == key);
    }
    any != 0
}

/// Exponentially gallop over `K`-element chunks of `l` by their maximum value
/// and probe each candidate chunk with `contains_chunk`.
#[inline(never)]
fn gallop_chunks<const K: usize>(s: &[u16], l: &[u16]) -> usize {
    let (chunks, rem) = l.as_chunks::<K>();
    let nb = chunks.len();
    if let (Some(first), Some(last)) = (s.first(), chunks.last())
        && *first > last[K - 1]
    {
        return finish_remainder(s, rem);
    }
    let mut blk = 0usize;
    let mut hits = 0usize;
    let mut si = 0usize;
    while si < s.len() && blk < nb {
        let key = s[si];
        if chunks[blk][K - 1] < key {
            blk = advance_chunk::<K, false>(chunks, blk, key);
            if blk == nb {
                break;
            }
        }
        hits += usize::from(contains_chunk(&chunks[blk], key));
        si += 1;
    }
    if si < s.len() && !rem.is_empty() {
        hits += finish_remainder(&s[si..], rem);
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn oracle(a: &[u16], b: &[u16]) -> usize {
        let set: HashSet<u16> = a.iter().copied().collect();
        b.iter().filter(|v| set.contains(v)).count()
    }

    fn check_all_paths(a: &[u16], b: &[u16], expected: usize) {
        #[cfg(all(feature = "simd", target_arch = "x86_64"))]
        {
            assert_eq!(x86::balanced(a, b), expected);
            assert_eq!(x86::balanced(b, a), expected);
            if a.len() <= b.len() {
                assert_eq!(x86::skewed(a, b), expected);
            } else {
                assert_eq!(x86::skewed(b, a), expected);
            }
        }
        assert_eq!(count(a, b), expected, "count(a, b)");
        assert_eq!(count(b, a), expected, "count(b, a)");
        assert_eq!(tail_branchless(a, b), expected, "tail(a, b)");
        assert_eq!(tail_branchless(b, a), expected, "tail(b, a)");
        assert_eq!(merge_8x8_mitm(a, b), expected, "merge_8x8_mitm(a, b)");
        assert_eq!(merge_8x8_mitm(b, a), expected, "merge_8x8_mitm(b, a)");
        assert_eq!(probe_gallop::<8>(a, b), expected, "probe_gallop::<8>(a, b)");
        assert_eq!(probe_gallop::<8>(b, a), expected, "probe_gallop::<8>(b, a)");
        assert_eq!(
            probe_gallop::<16>(a, b),
            expected,
            "probe_gallop::<16>(a, b)"
        );
        assert_eq!(
            probe_gallop::<16>(b, a),
            expected,
            "probe_gallop::<16>(b, a)"
        );
        assert_eq!(gallop_chunks::<32>(a, b), expected, "gallop32(a, b)");
        assert_eq!(gallop_chunks::<32>(b, a), expected, "gallop32(b, a)");
    }

    #[test]
    fn empty_singletons_and_extremes() {
        check_all_paths(&[], &[], 0);
        check_all_paths(&[], &[0, 1, u16::MAX], 0);
        check_all_paths(&[0], &[0], 1);
        check_all_paths(&[0], &[1], 0);
        check_all_paths(&[u16::MAX], &[u16::MAX], 1);
        check_all_paths(&[0, u16::MAX], &[0, u16::MAX], 2);
        check_all_paths(&[0, 1, 2], &[3, 4, 5], 0);
        check_all_paths(&[0, 1, 2], &[2, 3, 4], 1);
    }

    #[test]
    fn exhaustive_256x256_extreme_subsets() {
        let vals: [u16; 8] = [0, 1, 2, 255, 256, 32767, 65534, 65535];
        let sets: Vec<Vec<u16>> = (0usize..256)
            .map(|mask| {
                (0..8)
                    .filter(|&bit| mask & (1 << bit) != 0)
                    .map(|bit| vals[bit])
                    .collect()
            })
            .collect();
        for (i, a) in sets.iter().enumerate() {
            for (j, b) in sets.iter().enumerate() {
                check_all_paths(a, b, (i & j).count_ones() as usize);
            }
        }
    }

    #[test]
    fn chunk_boundaries_and_gallop_powers_of_two() {
        let lens = [
            0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 23, 24, 25, 31, 32, 33, 63, 64, 65,
        ];
        for &n in &lens {
            let a: Vec<u16> = (0..n).map(|i| (i * 3) as u16).collect();
            for &m in &lens {
                let b: Vec<u16> = (0..m).map(|i| (i * 2) as u16).collect();
                let exp = oracle(&a, &b);
                check_all_paths(&a, &b, exp);
            }
        }

        // Probe near exponential chunk gallop boundaries 2^p +/- 1.
        for p in 1..=8 {
            let k = (1usize << p) * 16;
            let long: Vec<u16> = (0..=k + 33).map(|x| (x * 2) as u16).collect();
            let short = [
                0u16,
                (2 * k - 3) as u16,
                (2 * k - 2) as u16,
                (2 * k - 1) as u16,
                (2 * k) as u16,
                (2 * k + 2) as u16,
                (2 * (k + 33)) as u16,
                u16::MAX,
            ];
            let exp = oracle(&short, &long);
            check_all_paths(&short, &long, exp);
        }
    }

    #[test]
    fn alignment_and_thresholds() {
        // Vary both natural offsets modulo 64 bytes independently.
        for a in 0..32 {
            for b in 0..32 {
                let mut x = [0u16; 160];
                let mut y = [0u16; 160];
                let n = 23 + a % 10;
                let m = 2 * n + b % 3 - 1;
                let left = &mut x[a..a + n];
                let right = &mut y[b..b + m];
                for (i, v) in left.iter_mut().enumerate() {
                    *v = (i * 997 + a % 2) as u16;
                }
                for (i, v) in right.iter_mut().enumerate() {
                    *v = (i * 997 + b % 2) as u16;
                }
                left[n - 1] = u16::MAX;
                right[m - 1] = u16::MAX;
                check_all_paths(left, right, oracle(left, right));
            }
        }
    }

    #[test]
    fn probes_in_the_last_partial_chunk() {
        let s: Vec<_> = (0..128).map(|i| 59_990 + i * 40).collect();
        let mut l: Vec<u16> = (0..1024).map(|i| i * 2).collect();
        // The boundary itself must still go through the last full chunk.
        l[1023] = s[0];
        l.extend([s[1], s[87], s[127], u16::MAX]);
        check_all_paths(&s, &l, 4);
        l[1023] -= 1;
        check_all_paths(&s, &l, 3);
        l.truncate(1024);
        check_all_paths(&s, &l, 0);
    }

    #[test]
    fn mitm_remainder_and_crossing_edge_cases() {
        // Every combination of rem_s in 0..8 and rem_l in 0..8 across disjoint,
        // overlapping, and shifted ranges to stress `handle_remainders_8` and
        // both forward/backward crossing outcomes in `merge_8x8_mitm`.
        for base_s in [8usize, 16, 24, 32] {
            for rs in 0..8usize {
                for rl in 0..8usize {
                    let n = base_s + rs;
                    let m = base_s + rl;
                    // Same start, identical stride.
                    let a: Vec<u16> = (0..n).map(|i| (i * 5) as u16).collect();
                    let b: Vec<u16> = (0..m).map(|i| (i * 5) as u16).collect();
                    check_all_paths(&a, &b, n.min(m));

                    // Shifted so rem_s lands inside la, and reversed so rem_s >= rem_l[0].
                    let b_shift: Vec<u16> = (0..m).map(|i| (i * 5 + 37) as u16).collect();
                    check_all_paths(&a, &b_shift, oracle(&a, &b_shift));

                    // All of `a` falls inside `rem_l` (forces sa_end == 0).
                    let b_tail: Vec<u16> = (0..m).map(|i| (i * 100) as u16).collect();
                    let tail_start = b_tail[(base_s).min(m - 1)];
                    let a_hi: Vec<u16> = (0..n)
                        .map(|i| tail_start.saturating_add(i as u16))
                        .collect();
                    let mut a_hi_dedup = a_hi;
                    a_hi_dedup.dedup();
                    check_all_paths(&a_hi_dedup, &b_tail, oracle(&a_hi_dedup, &b_tail));
                }
            }
        }
    }

    #[test]
    fn container_scale_skew_identical_interleaved_and_clustered_tail() {
        // Identical 4096-element containers.
        let full4k: Vec<u16> = (0..4096u16).map(|i| i * 16).collect();
        check_all_paths(&full4k, &full4k, 4096);

        // Disjoint interleaved 4096x4096.
        let even4k: Vec<u16> = (0..4096u16).map(|i| i * 2).collect();
        let odd4k: Vec<u16> = (0..4096u16).map(|i| i * 2 + 1).collect();
        check_all_paths(&even4k, &odd4k, 0);

        // Sparse interleaved strides (e.g. 257 vs 263 within 16-bit range).
        let s257: Vec<u16> = (0u32..65536).step_by(257).map(|x| x as u16).collect();
        let s263: Vec<u16> = (0u32..65536).step_by(263).map(|x| x as u16).collect();
        check_all_paths(&s257, &s263, oracle(&s257, &s263));

        // Extreme skew: 1, 2, 4, 16, 64, 512, 1400, 2048 vs 4096.
        for &s_len in &[1usize, 2, 4, 16, 64, 512, 1400, 2048] {
            let small: Vec<u16> = (0..s_len)
                .map(|i| ((i * 65000) / s_len.max(1)) as u16)
                .collect();
            let exp = oracle(&small, &full4k);
            check_all_paths(&small, &full4k, exp);
        }

        // Clustered tail: all keys of `s` land past the last full 32-element chunk of `l`.
        let mut long_tail: Vec<u16> = (0..1024u16).map(|i| i * 2).collect();
        long_tail.extend([60_000, 62_000, 64_000, 65_535]);
        let clustered_s: Vec<u16> = (0..128u16).map(|i| 59_990 + i * 40).collect();
        let exp = oracle(&clustered_s, &long_tail);
        check_all_paths(&clustered_s, &long_tail, exp);

        // Full 65,536-element universe check (proves `[u16; 8]` accumulators never overflow).
        let all_u16: Vec<u16> = (0..=u16::MAX).collect();
        assert_eq!(count(&all_u16, &all_u16), 65_536);
        assert_eq!(merge_8x8_mitm(&all_u16, &all_u16), 65_536);
        assert_eq!(probe_gallop::<8>(&all_u16, &all_u16), 65_536);
        assert_eq!(probe_gallop::<16>(&all_u16, &all_u16), 65_536);
    }

    #[test]
    fn deterministic_random_matrix_matches_hashset_oracle() {
        fn next(state: &mut u64) -> u64 {
            *state ^= *state << 13;
            *state ^= *state >> 7;
            *state ^= *state << 17;
            *state
        }
        fn sample(state: &mut u64, len: usize, lo: u16, span: usize) -> Vec<u16> {
            let mut set = HashSet::with_capacity(len * 2);
            while set.len() < len {
                let v = lo.wrapping_add((next(state) as usize % span) as u16);
                set.insert(v);
            }
            let mut v: Vec<u16> = set.into_iter().collect();
            v.sort_unstable();
            v
        }

        let mut state = 0xD1B5_4A32_D192_ED03u64;
        for case in 0..200 {
            let n = match case % 5 {
                0 => (next(&mut state) as usize) % 20,
                1 => 16 + (next(&mut state) as usize) % 128,
                2 => 100 + (next(&mut state) as usize) % 600,
                3 => 1 + (next(&mut state) as usize) % 12,
                _ => 500 + (next(&mut state) as usize) % 1500,
            };
            let m = match case % 5 {
                0 => (next(&mut state) as usize) % 20,
                1 => 16 + (next(&mut state) as usize) % 128,
                2 => 400 + (next(&mut state) as usize) % 2000,
                3 => 200 + (next(&mut state) as usize) % 3500,
                _ => 500 + (next(&mut state) as usize) % 1500,
            };
            let span = if case % 7 == 0 {
                (n.max(m) * 2).clamp(16, 65536)
            } else {
                65536
            };
            let a = sample(&mut state, n, 0, span);
            let b = sample(&mut state, m, 0, span);
            let exp = oracle(&a, &b);
            check_all_paths(&a, &b, exp);
        }
    }
}

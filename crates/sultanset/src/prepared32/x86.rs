//! Only the transitions to CPU-specific functions need unsafe calls.
//! Every load, comparison and reduction inside them uses safe Rust.
use crate::adaptive::alternating::scalar as alternating_scalar;
use std::arch::x86_64::*;

#[allow(unsafe_code)]
pub(super) fn balanced(a: &[u16], b: &[u16]) -> usize {
    if is_x86_feature_detected!("sse4.2") {
        // SAFETY: the CPU check covers the sole feature required by words.
        unsafe { words(a, b) }
    } else {
        super::array::portable(a, b)
    }
}

#[allow(unsafe_code)]
pub(super) fn skewed(s: &[u16], l: &[u16]) -> usize {
    if is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 has been detected before entering the AVX2 skewed kernel.
        unsafe { avx2_skewed(s, l) }
    } else {
        super::array::portable(s, l)
    }
}

// Tests can disable hardware paths, but cannot bypass a runtime check.
#[allow(unsafe_code)]
pub(super) fn count_large<const POP: bool, const AVX: bool>(a: &[u64], b: &[u64]) -> usize {
    if !POP || !is_x86_feature_detected!("popcnt") {
        return super::count_words(a, b);
    }
    if AVX && is_x86_feature_detected!("avx2") {
        // SAFETY: both POPCNT and AVX2 have been detected.
        unsafe { vector_u64_and(a, b) }
    } else {
        // SAFETY: POPCNT was checked before choosing the scalar path.
        unsafe { popcnt_u64_and(a, b) }
    }
}

/// Dispatched byte-slice AND + popcount for equal-length dense bitmaps.
#[allow(unsafe_code)]
pub(crate) fn count_bytes_and<const POP: bool, const AVX: bool>(a: &[u8], b: &[u8]) -> usize {
    if !POP || !is_x86_feature_detected!("popcnt") {
        return count_bytes_and_portable(a, b);
    }
    if AVX && is_x86_feature_detected!("avx2") {
        // SAFETY: both POPCNT and AVX2 have been detected.
        unsafe { vector_bytes_and(a, b) }
    } else {
        // SAFETY: POPCNT was checked before choosing the scalar path.
        unsafe { popcnt_bytes_and(a, b) }
    }
}

/// Dispatched byte-slice popcount for dense bitmap rank.
#[allow(unsafe_code)]
pub(crate) fn count_bytes_popcnt<const POP: bool, const AVX: bool>(bytes: &[u8]) -> usize {
    if !POP || !is_x86_feature_detected!("popcnt") {
        return count_bytes_popcnt_portable(bytes);
    }
    if AVX && is_x86_feature_detected!("avx2") {
        // SAFETY: both POPCNT and AVX2 have been detected.
        unsafe { vector_bytes_popcnt(bytes) }
    } else {
        // SAFETY: POPCNT was checked before choosing the scalar path.
        unsafe { popcnt_bytes_popcnt(bytes) }
    }
}

/// Dispatched alternating even/odd dense bitmap intersection count.
/// `packed.len()` must be a multiple of 4 and `spread.len() == packed.len() * 2`.
#[allow(unsafe_code)]
pub(crate) fn count_alternating<const POP: bool, const AVX: bool>(
    packed: &[u8],
    spread: &[u8],
    parity: u32,
) -> usize {
    debug_assert_eq!(packed.len() % 4, 0);
    debug_assert_eq!(packed.len() * 2, spread.len());
    debug_assert!(parity <= 1);
    if !POP || !is_x86_feature_detected!("popcnt") {
        return alternating_scalar(packed, spread, parity);
    }
    if AVX && is_x86_feature_detected!("avx2") {
        // SAFETY: both POPCNT and AVX2 have been detected.
        unsafe { vector_alternating(packed, spread, parity) }
    } else {
        // SAFETY: POPCNT was checked before choosing the scalar path.
        unsafe { popcnt_alternating(packed, spread, parity) }
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn load_u64x4(w: &[u64; 4]) -> __m256i {
    _mm256_setr_epi64x(w[0] as i64, w[1] as i64, w[2] as i64, w[3] as i64)
}

#[inline]
#[target_feature(enable = "avx2")]
fn load_u8x32(b: &[u8; 32]) -> __m256i {
    let (w, _) = b.as_chunks::<8>();
    _mm256_setr_epi64x(
        i64::from_le_bytes(w[0]),
        i64::from_le_bytes(w[1]),
        i64::from_le_bytes(w[2]),
        i64::from_le_bytes(w[3]),
    )
}

#[inline]
#[target_feature(enable = "avx2")]
fn csa256(a: __m256i, b: __m256i, c: __m256i) -> (__m256i, __m256i) {
    let u = _mm256_xor_si256(a, b);
    let h = _mm256_or_si256(_mm256_and_si256(a, b), _mm256_and_si256(u, c));
    let l = _mm256_xor_si256(u, c);
    (h, l)
}

#[inline]
#[target_feature(enable = "avx2")]
fn popcnt256_luts() -> (__m256i, __m256i, __m256i) {
    // lookup_pos[n] = 4 + popcnt(n), lookup_neg[n] = 4 - popcnt(n).
    // Since lookup_pos[lo] >= 4 >= lookup_neg[hi], their absolute difference
    // equals popcnt(lo) + popcnt(hi) without an extra byte-add instruction.
    let lut_pos = _mm256_setr_epi8(
        4, 5, 5, 6, 5, 6, 6, 7, 5, 6, 6, 7, 6, 7, 7, 8, 4, 5, 5, 6, 5, 6, 6, 7, 5, 6, 6, 7, 6, 7,
        7, 8,
    );
    let lut_neg = _mm256_setr_epi8(
        4, 3, 3, 2, 3, 2, 2, 1, 3, 2, 2, 1, 2, 1, 1, 0, 4, 3, 3, 2, 3, 2, 2, 1, 3, 2, 2, 1, 2, 1,
        1, 0,
    );
    let low_mask = _mm256_set1_epi8(0x0f);
    (lut_pos, lut_neg, low_mask)
}

#[inline]
#[target_feature(enable = "avx2")]
fn popcnt256(v: __m256i, lut_pos: __m256i, lut_neg: __m256i, low_mask: __m256i) -> __m256i {
    let lo = _mm256_and_si256(v, low_mask);
    let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(v), low_mask);
    let p1 = _mm256_shuffle_epi8(lut_pos, lo);
    let p2 = _mm256_shuffle_epi8(lut_neg, hi);
    _mm256_sad_epu8(p1, p2)
}

#[inline]
#[target_feature(enable = "avx2")]
fn hsum256_epi64(total: __m256i) -> usize {
    (_mm256_extract_epi64::<0>(total)
        + _mm256_extract_epi64::<1>(total)
        + _mm256_extract_epi64::<2>(total)
        + _mm256_extract_epi64::<3>(total)) as usize
}

#[inline]
#[target_feature(enable = "avx2")]
fn finish_harley_seal(
    mut total: __m256i,
    [ones, twos, fours, eights]: [__m256i; 4],
    lut_pos: __m256i,
    lut_neg: __m256i,
    low_mask: __m256i,
) -> __m256i {
    total = _mm256_slli_epi64::<4>(total);
    total = _mm256_add_epi64(
        total,
        _mm256_slli_epi64::<3>(popcnt256(eights, lut_pos, lut_neg, low_mask)),
    );
    total = _mm256_add_epi64(
        total,
        _mm256_slli_epi64::<2>(popcnt256(fours, lut_pos, lut_neg, low_mask)),
    );
    total = _mm256_add_epi64(
        total,
        _mm256_slli_epi64::<1>(popcnt256(twos, lut_pos, lut_neg, low_mask)),
    );
    _mm256_add_epi64(total, popcnt256(ones, lut_pos, lut_neg, low_mask))
}

#[target_feature(enable = "avx2,popcnt")]
fn vector_u64_and(a: &[u64], b: &[u64]) -> usize {
    let n = a.len().min(b.len());
    if n < 64 {
        return super::count_words_direct(&a[..n], &b[..n]);
    }
    let (a64, a_rem) = a[..n].as_chunks::<64>();
    let (b64, b_rem) = b[..n].as_chunks::<64>();
    let (lut_pos, lut_neg, low_mask) = popcnt256_luts();
    let mut total = _mm256_setzero_si256();
    let mut ones = _mm256_setzero_si256();
    let mut twos = _mm256_setzero_si256();
    let mut fours = _mm256_setzero_si256();
    let mut eights = _mm256_setzero_si256();
    for (ac, bc) in a64.iter().zip(b64) {
        let (av, _) = ac.as_chunks::<4>();
        let (bv, _) = bc.as_chunks::<4>();
        let ld = |i: usize| _mm256_and_si256(load_u64x4(&av[i]), load_u64x4(&bv[i]));
        let (twos_a, o) = csa256(ones, ld(0), ld(1));
        let (twos_b, o) = csa256(o, ld(2), ld(3));
        let (fours_a, t) = csa256(twos, twos_a, twos_b);
        let (twos_a, o) = csa256(o, ld(4), ld(5));
        let (twos_b, o) = csa256(o, ld(6), ld(7));
        let (fours_b, t) = csa256(t, twos_a, twos_b);
        let (eights_a, f) = csa256(fours, fours_a, fours_b);
        let (twos_a, o) = csa256(o, ld(8), ld(9));
        let (twos_b, o) = csa256(o, ld(10), ld(11));
        let (fours_a, t) = csa256(t, twos_a, twos_b);
        let (twos_a, o) = csa256(o, ld(12), ld(13));
        let (twos_b, o) = csa256(o, ld(14), ld(15));
        ones = o;
        let (fours_b, t) = csa256(t, twos_a, twos_b);
        twos = t;
        let (eights_b, f) = csa256(f, fours_a, fours_b);
        fours = f;
        let (sixteens, e) = csa256(eights, eights_a, eights_b);
        eights = e;
        total = _mm256_add_epi64(total, popcnt256(sixteens, lut_pos, lut_neg, low_mask));
    }
    total = finish_harley_seal(
        total,
        [ones, twos, fours, eights],
        lut_pos,
        lut_neg,
        low_mask,
    );
    hsum256_epi64(total) + super::count_words_direct(a_rem, b_rem)
}

#[target_feature(enable = "popcnt")]
fn popcnt_u64_and(a: &[u64], b: &[u64]) -> usize {
    super::count_words_direct(a, b)
}

#[inline(always)]
fn count_bytes_and_direct(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let (aw, at) = a[..n].as_chunks::<8>();
    let (bw, bt) = b[..n].as_chunks::<8>();
    let words: usize = aw
        .iter()
        .zip(bw)
        .map(|(&x, &y)| (u64::from_ne_bytes(x) & u64::from_ne_bytes(y)).count_ones() as usize)
        .sum();
    let tail: usize = at
        .iter()
        .zip(bt)
        .map(|(&x, &y)| (x & y).count_ones() as usize)
        .sum();
    words + tail
}

fn count_bytes_and_portable(a: &[u8], b: &[u8]) -> usize {
    super::count_bytes_and_portable(a, b)
}

#[target_feature(enable = "avx2,popcnt")]
fn vector_bytes_and(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    if n < 512 {
        return count_bytes_and_direct(&a[..n], &b[..n]);
    }
    let (a512, a_rem) = a[..n].as_chunks::<512>();
    let (b512, b_rem) = b[..n].as_chunks::<512>();
    let (lut_pos, lut_neg, low_mask) = popcnt256_luts();
    let mut total = _mm256_setzero_si256();
    let mut ones = _mm256_setzero_si256();
    let mut twos = _mm256_setzero_si256();
    let mut fours = _mm256_setzero_si256();
    let mut eights = _mm256_setzero_si256();
    for (ac, bc) in a512.iter().zip(b512) {
        let (av, _) = ac.as_chunks::<32>();
        let (bv, _) = bc.as_chunks::<32>();
        let ld = |i: usize| _mm256_and_si256(load_u8x32(&av[i]), load_u8x32(&bv[i]));
        let (twos_a, o) = csa256(ones, ld(0), ld(1));
        let (twos_b, o) = csa256(o, ld(2), ld(3));
        let (fours_a, t) = csa256(twos, twos_a, twos_b);
        let (twos_a, o) = csa256(o, ld(4), ld(5));
        let (twos_b, o) = csa256(o, ld(6), ld(7));
        let (fours_b, t) = csa256(t, twos_a, twos_b);
        let (eights_a, f) = csa256(fours, fours_a, fours_b);
        let (twos_a, o) = csa256(o, ld(8), ld(9));
        let (twos_b, o) = csa256(o, ld(10), ld(11));
        let (fours_a, t) = csa256(t, twos_a, twos_b);
        let (twos_a, o) = csa256(o, ld(12), ld(13));
        let (twos_b, o) = csa256(o, ld(14), ld(15));
        ones = o;
        let (fours_b, t) = csa256(t, twos_a, twos_b);
        twos = t;
        let (eights_b, f) = csa256(f, fours_a, fours_b);
        fours = f;
        let (sixteens, e) = csa256(eights, eights_a, eights_b);
        eights = e;
        total = _mm256_add_epi64(total, popcnt256(sixteens, lut_pos, lut_neg, low_mask));
    }
    total = finish_harley_seal(
        total,
        [ones, twos, fours, eights],
        lut_pos,
        lut_neg,
        low_mask,
    );
    hsum256_epi64(total) + count_bytes_and_direct(a_rem, b_rem)
}

#[target_feature(enable = "popcnt")]
fn popcnt_bytes_and(a: &[u8], b: &[u8]) -> usize {
    count_bytes_and_direct(a, b)
}

#[inline(always)]
fn count_bytes_popcnt_direct(bytes: &[u8]) -> usize {
    let (words, tail) = bytes.as_chunks::<8>();
    let w: usize = words
        .iter()
        .map(|&w| u64::from_ne_bytes(w).count_ones() as usize)
        .sum();
    let t: usize = tail.iter().map(|&b| b.count_ones() as usize).sum();
    w + t
}

fn count_bytes_popcnt_portable(bytes: &[u8]) -> usize {
    super::count_bytes_popcnt_portable(bytes)
}

#[target_feature(enable = "avx2,popcnt")]
fn vector_bytes_popcnt(bytes: &[u8]) -> usize {
    if bytes.len() < 512 {
        return count_bytes_popcnt_direct(bytes);
    }
    let (chunks, rem) = bytes.as_chunks::<512>();
    let (lut_pos, lut_neg, low_mask) = popcnt256_luts();
    let mut total = _mm256_setzero_si256();
    let mut ones = _mm256_setzero_si256();
    let mut twos = _mm256_setzero_si256();
    let mut fours = _mm256_setzero_si256();
    let mut eights = _mm256_setzero_si256();
    for chunk in chunks {
        let (v, _) = chunk.as_chunks::<32>();
        let ld = |i: usize| load_u8x32(&v[i]);
        let (twos_a, o) = csa256(ones, ld(0), ld(1));
        let (twos_b, o) = csa256(o, ld(2), ld(3));
        let (fours_a, t) = csa256(twos, twos_a, twos_b);
        let (twos_a, o) = csa256(o, ld(4), ld(5));
        let (twos_b, o) = csa256(o, ld(6), ld(7));
        let (fours_b, t) = csa256(t, twos_a, twos_b);
        let (eights_a, f) = csa256(fours, fours_a, fours_b);
        let (twos_a, o) = csa256(o, ld(8), ld(9));
        let (twos_b, o) = csa256(o, ld(10), ld(11));
        let (fours_a, t) = csa256(t, twos_a, twos_b);
        let (twos_a, o) = csa256(o, ld(12), ld(13));
        let (twos_b, o) = csa256(o, ld(14), ld(15));
        ones = o;
        let (fours_b, t) = csa256(t, twos_a, twos_b);
        twos = t;
        let (eights_b, f) = csa256(f, fours_a, fours_b);
        fours = f;
        let (sixteens, e) = csa256(eights, eights_a, eights_b);
        eights = e;
        total = _mm256_add_epi64(total, popcnt256(sixteens, lut_pos, lut_neg, low_mask));
    }
    total = finish_harley_seal(
        total,
        [ones, twos, fours, eights],
        lut_pos,
        lut_neg,
        low_mask,
    );
    hsum256_epi64(total) + count_bytes_popcnt_direct(rem)
}

#[target_feature(enable = "popcnt")]
fn popcnt_bytes_popcnt(bytes: &[u8]) -> usize {
    count_bytes_popcnt_direct(bytes)
}

#[target_feature(enable = "popcnt")]
fn popcnt_alternating(packed: &[u8], spread: &[u8], parity: u32) -> usize {
    alternating_scalar(packed, spread, parity)
}

#[inline]
#[target_feature(enable = "avx2")]
fn expand_pair_and_spread(
    p32: &[u8; 32],
    s0: &[u8; 32],
    s1: &[u8; 32],
    expand_lut: __m256i,
    low_mask: __m256i,
) -> (__m256i, __m256i) {
    // Reorder the four 64-bit chunks [Q0, Q1, Q2, Q3] -> [Q0, Q2 | Q1, Q3]
    // so byte-interleaving low/high expanded nibbles yields [exp(Q0)|exp(Q1)]
    // and [exp(Q2)|exp(Q3)] in exact spread order.
    let p = _mm256_permute4x64_epi64::<0xD8>(load_u8x32(p32));
    let lo = _mm256_shuffle_epi8(expand_lut, _mm256_and_si256(p, low_mask));
    let hi = _mm256_shuffle_epi8(
        expand_lut,
        _mm256_and_si256(_mm256_srli_epi16::<4>(p), low_mask),
    );
    let e0 = _mm256_unpacklo_epi8(lo, hi);
    let e1 = _mm256_unpackhi_epi8(lo, hi);
    (
        _mm256_and_si256(e0, load_u8x32(s0)),
        _mm256_and_si256(e1, load_u8x32(s1)),
    )
}

#[target_feature(enable = "avx2,popcnt")]
fn vector_alternating(packed: &[u8], spread: &[u8], parity: u32) -> usize {
    let expand_lut = if parity == 0 {
        _mm256_setr_epi8(
            0x00, 0x01, 0x04, 0x05, 0x10, 0x11, 0x14, 0x15, 0x40, 0x41, 0x44, 0x45, 0x50, 0x51,
            0x54, 0x55, 0x00, 0x01, 0x04, 0x05, 0x10, 0x11, 0x14, 0x15, 0x40, 0x41, 0x44, 0x45,
            0x50, 0x51, 0x54, 0x55,
        )
    } else {
        _mm256_setr_epi8(
            0x00, 0x02, 0x08, 0x0a, 0x20, 0x22, 0x28, 0x2a, -128, -126, -120, -118, -96, -94, -88,
            -86, 0x00, 0x02, 0x08, 0x0a, 0x20, 0x22, 0x28, 0x2a, -128, -126, -120, -118, -96, -94,
            -88, -86,
        )
    };
    let (lut_pos, lut_neg, low_mask) = popcnt256_luts();
    let (p256, p_rem) = packed.as_chunks::<256>();
    let (s512, s_rem) = spread.as_chunks::<512>();
    let mut total = _mm256_setzero_si256();
    if !p256.is_empty() {
        let mut ones = _mm256_setzero_si256();
        let mut twos = _mm256_setzero_si256();
        let mut fours = _mm256_setzero_si256();
        let mut eights = _mm256_setzero_si256();
        for (pc, sc) in p256.iter().zip(s512) {
            let (pv, _) = pc.as_chunks::<32>();
            let (sv, _) = sc.as_chunks::<32>();
            let pair = |i: usize| {
                expand_pair_and_spread(&pv[i], &sv[2 * i], &sv[2 * i + 1], expand_lut, low_mask)
            };
            let (a0, a1) = pair(0);
            let (t1, o) = csa256(ones, a0, a1);
            let (a0, a1) = pair(1);
            let (t2, o) = csa256(o, a0, a1);
            let (f1, t) = csa256(twos, t1, t2);
            let (a0, a1) = pair(2);
            let (t1, o) = csa256(o, a0, a1);
            let (a0, a1) = pair(3);
            let (t2, o) = csa256(o, a0, a1);
            let (f2, t) = csa256(t, t1, t2);
            let (e1, f) = csa256(fours, f1, f2);
            let (a0, a1) = pair(4);
            let (t1, o) = csa256(o, a0, a1);
            let (a0, a1) = pair(5);
            let (t2, o) = csa256(o, a0, a1);
            let (f1, t) = csa256(t, t1, t2);
            let (a0, a1) = pair(6);
            let (t1, o) = csa256(o, a0, a1);
            let (a0, a1) = pair(7);
            let (t2, o) = csa256(o, a0, a1);
            ones = o;
            let (f2, t) = csa256(t, t1, t2);
            twos = t;
            let (e2, f) = csa256(f, f1, f2);
            fours = f;
            let (sixteens, e) = csa256(eights, e1, e2);
            eights = e;
            total = _mm256_add_epi64(total, popcnt256(sixteens, lut_pos, lut_neg, low_mask));
        }
        total = finish_harley_seal(
            total,
            [ones, twos, fours, eights],
            lut_pos,
            lut_neg,
            low_mask,
        );
    }
    let (p32, p_tail) = p_rem.as_chunks::<32>();
    let (s64, s_tail) = s_rem.as_chunks::<64>();
    for (p, s) in p32.iter().zip(s64) {
        let (sv, _) = s.as_chunks::<32>();
        let (a0, a1) = expand_pair_and_spread(p, &sv[0], &sv[1], expand_lut, low_mask);
        total = _mm256_add_epi64(total, popcnt256(a0, lut_pos, lut_neg, low_mask));
        total = _mm256_add_epi64(total, popcnt256(a1, lut_pos, lut_neg, low_mask));
    }
    hsum256_epi64(total) + alternating_scalar(p_tail, s_tail, parity)
}

#[inline]
#[target_feature(enable = "avx2")]
fn load_u16x16(v: &[u16; 16]) -> __m256i {
    _mm256_setr_epi16(
        v[0] as i16,
        v[1] as i16,
        v[2] as i16,
        v[3] as i16,
        v[4] as i16,
        v[5] as i16,
        v[6] as i16,
        v[7] as i16,
        v[8] as i16,
        v[9] as i16,
        v[10] as i16,
        v[11] as i16,
        v[12] as i16,
        v[13] as i16,
        v[14] as i16,
        v[15] as i16,
    )
}

#[inline]
#[target_feature(enable = "avx2")]
fn avx2_contains_32(chunk: &[u16; 32], key: u16) -> bool {
    let (halves, _) = chunk.as_chunks::<16>();
    let vk = _mm256_set1_epi16(key as i16);
    let c0 = _mm256_cmpeq_epi16(load_u16x16(&halves[0]), vk);
    let c1 = _mm256_cmpeq_epi16(load_u16x16(&halves[1]), vk);
    _mm256_movemask_epi8(_mm256_or_si256(c0, c1)) != 0
}

#[inline]
#[target_feature(enable = "avx2")]
fn hsum_epi16_256(acc: __m256i) -> usize {
    let pairs = _mm256_madd_epi16(acc, _mm256_set1_epi16(1));
    let lo = _mm256_castsi256_si128(pairs);
    let hi = _mm256_extracti128_si256::<1>(pairs);
    let sum128 = _mm_add_epi32(lo, hi);
    let halves = _mm_add_epi32(sum128, _mm_srli_si128::<8>(sum128));
    _mm_cvtsi128_si32(_mm_add_epi32(halves, _mm_srli_si128::<4>(halves))) as usize
}

#[target_feature(enable = "avx2")]
fn avx2_probe_gallop_16(s: &[u16], l: &[u16]) -> usize {
    let (chunks, rem) = l.as_chunks::<16>();
    if let (Some(first), Some(last)) = (s.first(), chunks.last())
        && *first > last[15]
    {
        return super::array::finish_remainder(s, rem);
    }
    let mut blk = 0usize;
    let mut si = 0usize;
    let mut acc = _mm256_setzero_si256();
    while si < s.len() && blk < chunks.len() {
        let key = s[si];
        if chunks[blk][15] < key {
            blk = super::array::advance_chunk::<16, true>(chunks, blk, key);
            if blk == chunks.len() {
                break;
            }
        }
        let values = load_u16x16(&chunks[blk]);
        let limit = chunks[blk][15];
        loop {
            let vk = _mm256_set1_epi16(s[si] as i16);
            acc = _mm256_sub_epi16(acc, _mm256_cmpeq_epi16(values, vk));
            si += 1;
            if si == s.len() || s[si] > limit {
                break;
            }
        }
        blk += 1;
    }
    let mut hits = hsum_epi16_256(acc);
    if si < s.len() && !rem.is_empty() {
        hits += super::array::finish_remainder(&s[si..], rem);
    }
    hits
}

#[target_feature(enable = "avx2")]
fn avx2_gallop_32(s: &[u16], l: &[u16]) -> usize {
    let (chunks, rem) = l.as_chunks::<32>();
    let nb = chunks.len();
    if let (Some(first), Some(last)) = (s.first(), chunks.last())
        && *first > last[31]
    {
        return super::array::finish_remainder(s, rem);
    }
    let mut blk = 0usize;
    let mut hits = 0usize;
    let mut si = 0usize;
    while si < s.len() && blk < nb {
        let key = s[si];
        if chunks[blk][31] < key {
            blk = super::array::advance_chunk::<32, false>(chunks, blk, key);
            if blk == nb {
                break;
            }
        }
        hits += usize::from(avx2_contains_32(&chunks[blk], key));
        si += 1;
    }
    if si < s.len() && !rem.is_empty() {
        hits += super::array::finish_remainder(&s[si..], rem);
    }
    hits
}

#[target_feature(enable = "avx2")]
fn avx2_skewed(s: &[u16], l: &[u16]) -> usize {
    if s.is_empty() || l.is_empty() {
        return 0;
    }
    if l.len() >= 64 && l.len() >= s.len().saturating_mul(48) {
        avx2_gallop_32(s, l)
    } else if l.len() >= 16 {
        avx2_probe_gallop_16(s, l)
    } else {
        super::array::tail_branchless(s, l)
    }
}

#[target_feature(enable = "sse4.2")]
fn words(a: &[u16], b: &[u16]) -> usize {
    // Implicit-length word comparisons stop at zero. Sorted uniqueness
    // means the only possible zero is first. Count it separately.
    let za = a.first() == Some(&0);
    let zb = b.first() == Some(&0);
    let a = &a[usize::from(za)..];
    let b = &b[usize::from(zb)..];
    let base = usize::from(za && zb);
    if a.len() < 8 || b.len() < 8 {
        return base + super::array::tail_branchless(a, b);
    }
    let (s, l) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let (sa, rem_s) = s.as_chunks::<8>();
    let (la, rem_l) = l.as_chunks::<8>();
    let (rem_hits, sa_end) = super::array::handle_remainders_8(s, l, rem_s, rem_l);
    let sa = &sa[..sa_end];
    if sa.is_empty() {
        return base + rem_hits;
    }

    // Compile a checked, unaligned eight-word load without pointer casts.
    let load = |v: &[u16; 8]| {
        _mm_setr_epi16(
            v[0] as i16,
            v[1] as i16,
            v[2] as i16,
            v[3] as i16,
            v[4] as i16,
            v[5] as i16,
            v[6] as i16,
            v[7] as i16,
        )
    };
    const MODE: i32 = _SIDD_UWORD_OPS | _SIDD_CMP_EQUAL_ANY | _SIDD_UNIT_MASK;
    let mut acc0 = _mm_setzero_si128();
    let mut acc1 = _mm_setzero_si128();
    let (mut i0, mut j0) = (0usize, 0usize);
    let (mut i1, mut j1) = (sa.len() - 1, la.len() - 1);
    // Branchless meet-in-the-middle 8x8 PCMPISTRM merge: two independent
    // cursors eliminate branch mispredictions and hide instruction latency.
    while i0 < i1 && j0 < j1 {
        let a0 = sa[i0];
        let b0 = la[j0];
        let a1 = sa[i1];
        let b1 = la[j1];
        acc0 = _mm_sub_epi16(acc0, _mm_cmpistrm::<MODE>(load(&a0), load(&b0)));
        acc1 = _mm_sub_epi16(acc1, _mm_cmpistrm::<MODE>(load(&a1), load(&b1)));
        i0 += usize::from(a0[7] <= b0[7]);
        j0 += usize::from(b0[7] <= a0[7]);
        i1 -= usize::from(a1[0] >= b1[0]);
        j1 -= usize::from(b1[0] >= a1[0]);
    }
    while i0 <= i1 && j0 <= j1 {
        let a0 = sa[i0];
        let b0 = la[j0];
        acc0 = _mm_sub_epi16(acc0, _mm_cmpistrm::<MODE>(load(&a0), load(&b0)));
        i0 += usize::from(a0[7] <= b0[7]);
        j0 += usize::from(b0[7] <= a0[7]);
    }
    // At most 8,192 matches per lane across both accumulators combined.
    let acc = _mm_add_epi16(acc0, acc1);
    let pairs = _mm_madd_epi16(acc, _mm_set1_epi16(1));
    let halves = _mm_add_epi32(pairs, _mm_srli_si128::<8>(pairs));
    base + rem_hits + _mm_cvtsi128_si32(_mm_add_epi32(halves, _mm_srli_si128::<4>(halves))) as usize
}

#[cfg(test)]
mod scalar_simd_coverage {
    use super::*;
    #[cfg(not(any(target_feature = "popcnt", target_arch = "aarch64")))]
    use crate::prepared32::count_words_csa2;
    use crate::prepared32::{
        array, count_bytes_and_direct, count_bytes_and_portable, count_bytes_popcnt_direct,
        count_bytes_popcnt_portable, count_words, count_words_direct,
    };

    fn status(name: &str, ok: bool, req: &str) -> String {
        if ok {
            format!("{name}=EXECUTED")
        } else {
            format!("{name}=SKIPPED(hardware lacks {req})")
        }
    }

    #[test]
    fn u64_and_bytes_kernels_with_tails() {
        let a64: Vec<u64> = (0..1120)
            .map(|i: u64| {
                0x9E37_79B9_7F4A_7C15u64
                    .wrapping_mul(i + 1)
                    .rotate_left((i % 63) as u32)
            })
            .collect();
        let b64: Vec<u64> = (0..1120)
            .map(|i: u64| {
                0xBF58_476D_1CE4_E5B9u64
                    .wrapping_mul(i + 3)
                    .rotate_right((i % 61) as u32)
            })
            .collect();
        let check64 = |x: &[u64], y: &[u64]| {
            let direct = count_words_direct(x, y);
            assert_eq!(count_words(x, y), direct);
            #[cfg(not(any(target_feature = "popcnt", target_arch = "aarch64")))]
            assert_eq!(count_words_csa2(x, y), direct);
            assert_eq!(count_large::<false, false>(x, y), direct);
            assert_eq!(count_large::<true, false>(x, y), direct);
            assert_eq!(count_large::<true, true>(x, y), direct);
        };
        for off in [0usize, 1, 3, 7] {
            for n in [
                0usize, 1, 7, 31, 32, 33, 63, 64, 65, 127, 128, 129, 1024, 1093,
            ] {
                check64(&a64[off..off + n], &b64[off..off + n]);
            }
        }
        for (na, nb) in [(0, 70), (63, 130), (130, 63), (64, 129), (65, 128)] {
            check64(&a64[..na], &b64[..nb]);
        }
        let ones64 = vec![u64::MAX; 1093];
        assert_eq!(count_large::<true, true>(&ones64, &ones64), 1093 * 64);

        let a8: Vec<u8> = (0..2100)
            .map(|i| ((i * 73 + 17) ^ (i >> 2)) as u8)
            .collect();
        let b8: Vec<u8> = (0..2100)
            .map(|i| ((i * 131 + 29) ^ (i >> 1)) as u8)
            .collect();
        let check8 = |x: &[u8], y: &[u8]| {
            let exp_and = count_bytes_and_direct(x, y);
            assert_eq!(count_bytes_and_portable(x, y), exp_and);
            assert_eq!(count_bytes_and::<false, false>(x, y), exp_and);
            assert_eq!(count_bytes_and::<true, false>(x, y), exp_and);
            assert_eq!(count_bytes_and::<true, true>(x, y), exp_and);
            let exp_pop = count_bytes_popcnt_direct(x);
            assert_eq!(count_bytes_popcnt_portable(x), exp_pop);
            assert_eq!(count_bytes_popcnt::<false, false>(x), exp_pop);
            assert_eq!(count_bytes_popcnt::<true, false>(x), exp_pop);
            assert_eq!(count_bytes_popcnt::<true, true>(x), exp_pop);
        };
        for off in [0usize, 1, 7, 15, 31] {
            for n in [
                0usize, 1, 7, 8, 9, 31, 32, 63, 64, 255, 256, 511, 512, 513, 519, 520, 543, 545,
                1023, 1024, 1031, 2055,
            ] {
                check8(&a8[off..off + n], &b8[off..off + n]);
            }
        }
        for (na, nb) in [(0, 520), (511, 1030), (1030, 511), (512, 519), (513, 1024)] {
            check8(&a8[..na], &b8[..nb]);
        }
        let (mut buf, ones8) = (vec![0u8; 521], vec![0xFFu8; 521]);
        for idx in [0usize, 7, 8, 31, 32, 255, 256, 511, 512, 519, 520] {
            for bit in [0u8, 3, 4, 7] {
                buf[idx] = 1u8 << bit;
                assert_eq!(count_bytes_and::<true, true>(&buf, &ones8), 1);
                assert_eq!(count_bytes_popcnt::<true, true>(&buf), 1);
                buf[idx] = 0;
            }
        }
        let pop = is_x86_feature_detected!("popcnt");
        let avx_pop = is_x86_feature_detected!("avx2") && pop;
        println!(
            "[simd-diff] u64_and+bytes: portable=EXECUTED {} {}",
            status("popcnt", pop, "popcnt"),
            status("avx2+popcnt", avx_pop, "avx2+popcnt"),
        );
    }

    #[test]
    fn alternating_three_tier_tails_and_lanes() {
        let a: Vec<u8> = (0..1200)
            .map(|i| ((i * 73 + 17) ^ (i >> 2)) as u8)
            .collect();
        let b: Vec<u8> = (0..2400)
            .map(|i| ((i * 131 + 29) ^ (i >> 1)) as u8)
            .collect();
        for plen in [
            0usize, 4, 12, 28, 32, 36, 64, 252, 256, 260, 288, 292, 512, 548, 1052,
        ] {
            for off in [0usize, 1, 7, 15, 31] {
                let (p, s) = (&a[off..off + plen], &b[off..off + 2 * plen]);
                for parity in [0u32, 1] {
                    let scalar = alternating_scalar(p, s, parity);
                    assert_eq!(count_alternating::<false, false>(p, s, parity), scalar);
                    assert_eq!(count_alternating::<true, false>(p, s, parity), scalar);
                    assert_eq!(count_alternating::<true, true>(p, s, parity), scalar);
                }
            }
        }
        // Single-bit lane check across 256B Harley-Seal + 32B AVX2 mid-tail + 4B scalar tail.
        let (mut p, mut s) = (vec![0u8; 292], vec![0u8; 584]);
        for bit in (0..256).chain([255 * 8, 256 * 8, 287 * 8, 288 * 8, 291 * 8 + 7]) {
            p[bit / 8] = 1u8 << (bit % 8);
            for parity in [0u32, 1] {
                let target = 2 * bit + parity as usize;
                s[target / 8] = 1u8 << (target % 8);
                assert_eq!(count_alternating::<true, true>(&p, &s, parity), 1);
                assert_eq!(count_alternating::<true, true>(&p, &s, 1 - parity), 0);
                s[target / 8] = 0;
            }
            p[bit / 8] = 0;
        }
        let pop = is_x86_feature_detected!("popcnt");
        let avx_pop = is_x86_feature_detected!("avx2") && pop;
        println!(
            "[simd-diff] alternating: portable=EXECUTED {} {}",
            status("popcnt", pop, "popcnt"),
            status("avx2+popcnt", avx_pop, "avx2+popcnt"),
        );
    }

    #[test]
    fn u16_array_balanced_and_skewed_with_tails() {
        let check = |a: &[u16], b: &[u16]| {
            let exp = array::tail_branchless(a, b);
            let (s, l) = if a.len() <= b.len() { (a, b) } else { (b, a) };
            assert_eq!(array::portable(s, l), exp);
            assert_eq!(array::count(a, b), exp);
            assert_eq!(array::count(b, a), exp);
            assert_eq!(balanced(a, b), exp);
            assert_eq!(balanced(b, a), exp);
            assert_eq!(skewed(s, l), exp);
            assert_eq!(skewed(l, s), exp);
        };
        // SSE4.2 PCMPISTRM zero-sentinel (8->7 vs 9->8) and 0..8 remainders.
        for (za, zb) in [(false, false), (true, false), (false, true), (true, true)] {
            for na in [0usize, 1, 7, 8, 9, 15, 16, 17, 24, 25] {
                let a: Vec<u16> = (0..na)
                    .map(|i| if za && i == 0 { 0 } else { (i as u16) * 3 + 1 })
                    .collect();
                for nb in [0usize, 1, 7, 8, 9, 15, 16, 17, 24, 25] {
                    let b: Vec<u16> = (0..nb)
                        .map(|i| if zb && i == 0 { 0 } else { (i as u16) * 2 + 1 })
                        .collect();
                    check(&a, &b);
                }
            }
        }
        // AVX2 skewed regimes (tail / probe_gallop_16 / gallop_32) and 16/32 remainders.
        for l_len in [
            0usize, 1, 15, 16, 17, 31, 32, 33, 47, 48, 49, 63, 64, 65, 95, 96, 97, 127, 128, 129,
            767, 768, 769,
        ] {
            let l: Vec<u16> = (0..l_len).map(|i| (i as u16) * 10).collect();
            let tb = ((l_len / 16) * 16 * 10) as u16;
            check(&[], &l);
            check(&[0], &l);
            let mut seam = vec![0, 150, 160, 310, 320, tb, tb.saturating_add(10), u16::MAX];
            seam.sort_unstable();
            seam.dedup();
            check(&seam, &l);
            let long_rem: Vec<u16> = (0..32u16).map(|i| tb.saturating_add(i * 3)).collect();
            check(&long_rem, &l);
            let ratio_s: Vec<u16> = (0..16u16).map(|i| i * 480 + 10).collect();
            check(&ratio_s, &l);
        }
        let full: Vec<u16> = (0..=u16::MAX).collect();
        let evens: Vec<u16> = (0..=u16::MAX).step_by(2).collect();
        check(&full, &full);
        check(&evens, &full);
        println!(
            "[simd-diff] u16_array: portable=EXECUTED {} {}",
            status(
                "sse4.2(balanced)",
                is_x86_feature_detected!("sse4.2"),
                "sse4.2"
            ),
            status("avx2(skewed)", is_x86_feature_detected!("avx2"), "avx2"),
        );
    }
}

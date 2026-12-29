//! Count common keys in strictly increasing, equal-stride byte buffers.
//! The benchmark also imports this module to time each strategy directly.
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Method {
    Merge,
    Scan,
    Binary,
    Gallop,
}

// Cutoffs from paired intersection trials (M8.3 narrow-list matrix and wide-key
// serial pilot). They only affect speed. Equal strides make byte and key ratios
// identical. Narrow register-decoded keys (stride <= 8) never use byte-slice Scan.
pub(super) fn choose(short: usize, long: usize, stride: usize) -> Method {
    let ratio = long.checked_div(short).unwrap_or(0);
    if stride <= 8 {
        let gallop_at = if stride == 8 { 4 } else { 6 };
        if ratio < gallop_at {
            Method::Merge
        } else if ratio >= 256 {
            Method::Binary
        } else {
            Method::Gallop
        }
    } else if (2..16).contains(&ratio) {
        Method::Scan
    } else if ratio < 16 {
        Method::Merge
    } else if ratio >= 256 {
        Method::Binary
    } else {
        Method::Gallop
    }
}

pub(super) fn count(a: &[u8], b: &[u8], stride: usize, method: Method) -> usize {
    let (small, large) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if small.is_empty()
        || small[..stride] > large[large.len() - stride..]
        || large[..stride] > small[small.len() - stride..]
    {
        return 0;
    }
    if method == Method::Scan {
        return scan(small, large, stride);
    }
    if stride == 8 {
        // Exact-width loads, no alignment assumption or conversion buffer.
        let (x, _) = small.as_chunks::<8>();
        let (y, _) = large.as_chunks::<8>();
        return count_fixed(x, y, u64::from_be_bytes, method);
    }
    match stride {
        1 => {
            let (x, _) = small.as_chunks::<1>();
            let (y, _) = large.as_chunks::<1>();
            count_fixed(x, y, |c| c[0], method)
        }
        2 => {
            let (x, _) = small.as_chunks::<2>();
            let (y, _) = large.as_chunks::<2>();
            count_fixed(x, y, u16::from_be_bytes, method)
        }
        3 => {
            if method == Method::Merge {
                merge_u24_overlap(small, large)
            } else {
                search_fixed(
                    small.as_chunks::<3>().0,
                    large.as_chunks::<3>().0,
                    decode_u24,
                    method,
                )
            }
        }
        4 => {
            let (x, _) = small.as_chunks::<4>();
            let (y, _) = large.as_chunks::<4>();
            count_fixed(x, y, u32::from_be_bytes, method)
        }
        5 => {
            if method == Method::Merge {
                merge_u64_overlap::<5>(small, large, decode_u40)
            } else {
                search_fixed(
                    small.as_chunks::<5>().0,
                    large.as_chunks::<5>().0,
                    decode_u40,
                    method,
                )
            }
        }
        6 => {
            if method == Method::Merge {
                merge_u64_overlap::<6>(small, large, decode_u48)
            } else {
                search_fixed(
                    small.as_chunks::<6>().0,
                    large.as_chunks::<6>().0,
                    decode_u48,
                    method,
                )
            }
        }
        7 => {
            if method == Method::Merge {
                merge_u64_overlap::<7>(small, large, decode_u56)
            } else {
                search_fixed(
                    small.as_chunks::<7>().0,
                    large.as_chunks::<7>().0,
                    decode_u56,
                    method,
                )
            }
        }
        16 => {
            let (x, _) = small.as_chunks::<16>();
            let (y, _) = large.as_chunks::<16>();
            count_fixed(x, y, u128::from_be_bytes, method)
        }
        _ => intersect(
            small.len() / stride,
            large.len() / stride,
            |i| &small[i * stride..][..stride],
            |j| &large[j * stride..][..stride],
            method,
        ),
    }
}

// Word-composed decoders avoid LLVM SLP mis-vectorization of zero-padded
// `from_be_bytes([0, ...])` arrays when two decodes appear in the same block.
#[inline]
pub(crate) fn decode_u24(c: [u8; 3]) -> u32 {
    (u32::from(u16::from_be_bytes([c[0], c[1]])) << 8) | u32::from(c[2])
}

#[inline]
pub(crate) fn decode_u40(c: [u8; 5]) -> u64 {
    (u64::from(u32::from_be_bytes([c[0], c[1], c[2], c[3]])) << 8) | u64::from(c[4])
}

#[inline]
pub(crate) fn decode_u48(c: [u8; 6]) -> u64 {
    (u64::from(u32::from_be_bytes([c[0], c[1], c[2], c[3]])) << 16)
        | u64::from(u16::from_be_bytes([c[4], c[5]]))
}

#[inline]
pub(crate) fn decode_u56(c: [u8; 7]) -> u64 {
    (u64::from(u32::from_be_bytes([c[0], c[1], c[2], c[3]])) << 24)
        | (u64::from(u16::from_be_bytes([c[4], c[5]])) << 8)
        | u64::from(c[6])
}

// Safe overlapped 4-byte load for 3-byte big-endian keys on `0..n-1` (where
// `idx * 3 + 4 <= buf.len()`), finishing the final key with `decode_u24`.
fn merge_u24_overlap(small: &[u8], large: &[u8]) -> usize {
    let n = small.len() / 3;
    let m = large.len() / 3;
    let n_main = n.saturating_sub(1);
    let m_main = m.saturating_sub(1);
    let (mut i, mut j, mut hits) = (0usize, 0usize, 0usize);
    while i < n_main && j < m_main {
        let xv = u32::from_be_bytes(small[i * 3..i * 3 + 4].try_into().unwrap()) >> 8;
        let yv = u32::from_be_bytes(large[j * 3..j * 3 + 4].try_into().unwrap()) >> 8;
        i += usize::from(xv <= yv);
        j += usize::from(xv >= yv);
        hits += usize::from(xv == yv);
    }
    let x = small.as_chunks::<3>().0;
    let y = large.as_chunks::<3>().0;
    while i < n && j < m {
        let xv = decode_u24(x[i]);
        let yv = decode_u24(y[j]);
        i += usize::from(xv <= yv);
        j += usize::from(xv >= yv);
        hits += usize::from(xv == yv);
    }
    hits
}

// Safe overlapped 8-byte load for 5-, 6-, 7-byte big-endian keys on `0..n-1`
// (for W >= 5, `(n - 2) * W + 8 = n * W - (2 * W - 8) <= n * W - 2`),
// finishing the remaining tail with `tail_decode`.
fn merge_u64_overlap<const W: usize>(
    small: &[u8],
    large: &[u8],
    tail_decode: impl Fn([u8; W]) -> u64,
) -> usize {
    let n = small.len() / W;
    let m = large.len() / W;
    let n_main = n.saturating_sub(1);
    let m_main = m.saturating_sub(1);
    let shift = 8 * (8 - W);
    let (mut i, mut j, mut hits) = (0usize, 0usize, 0usize);
    while i < n_main && j < m_main {
        let xv = u64::from_be_bytes(small[i * W..i * W + 8].try_into().unwrap()) >> shift;
        let yv = u64::from_be_bytes(large[j * W..j * W + 8].try_into().unwrap()) >> shift;
        i += usize::from(xv <= yv);
        j += usize::from(xv >= yv);
        hits += usize::from(xv == yv);
    }
    let x = small.as_chunks::<W>().0;
    let y = large.as_chunks::<W>().0;
    while i < n && j < m {
        let xv = tail_decode(x[i]);
        let yv = tail_decode(y[j]);
        i += usize::from(xv <= yv);
        j += usize::from(xv >= yv);
        hits += usize::from(xv == yv);
    }
    hits
}

fn count_fixed<const W: usize, K: Copy + Ord>(
    x: &[[u8; W]],
    y: &[[u8; W]],
    decode: impl Fn([u8; W]) -> K,
    method: Method,
) -> usize {
    if method == Method::Merge {
        let (n, m) = (x.len(), y.len());
        let (mut i, mut j, mut hits) = (0usize, 0usize, 0usize);
        while i < n && j < m {
            let xv = decode(x[i]);
            let yv = decode(y[j]);
            i += usize::from(xv <= yv);
            j += usize::from(xv >= yv);
            hits += usize::from(xv == yv);
        }
        return hits;
    }
    search_fixed(x, y, decode, method)
}

fn search_fixed<const W: usize, K: Copy + Ord>(
    x: &[[u8; W]],
    y: &[[u8; W]],
    decode: impl Fn([u8; W]) -> K,
    method: Method,
) -> usize {
    let m = y.len();
    let mut hits = 0usize;
    let mut j = 0usize;
    for &raw in x {
        if j == m {
            break;
        }
        let key = decode(raw);
        let mut hi = m;
        if method == Method::Gallop {
            let start = j;
            let mut step = 1usize;
            while step <= m - start {
                let probe = start + step - 1;
                if decode(y[probe]) >= key {
                    hi = probe;
                    break;
                }
                j = probe + 1;
                step *= 2;
            }
        }
        j += y[j..hi].partition_point(|&c| decode(c) < key);
        if j < m && decode(y[j]) == key {
            hits += 1;
            j += 1;
        }
    }
    hits
}

// Original streaming loop. For unequal byte lists this can beat indexed slicing.
pub(super) fn scan(a: &[u8], b: &[u8], stride: usize) -> usize {
    use std::cmp::Ordering::*;
    let mut a = a.chunks_exact(stride).peekable();
    let mut b = b.chunks_exact(stride).peekable();
    let mut n = 0;
    while let (Some(x), Some(y)) = (a.peek(), b.peek()) {
        let cmp = x.cmp(y);
        if cmp != Greater {
            a.next();
        }
        if cmp != Less {
            b.next();
        }
        n += usize::from(cmp == Equal);
    }
    n
}

fn intersect<K: Copy + Ord>(
    n: usize,
    m: usize,
    a: impl Fn(usize) -> K,
    b: impl Fn(usize) -> K,
    method: Method,
) -> usize {
    let (mut i, mut j, mut hits) = (0, 0, 0);
    if method == Method::Merge {
        while i < n && j < m {
            let cmp = a(i).cmp(&b(j));
            i += usize::from(cmp != Ordering::Greater);
            j += usize::from(cmp != Ordering::Less);
            hits += usize::from(cmp == Ordering::Equal);
        }
        return hits;
    }

    // Before each probe, all keys before j have either matched or are
    // strictly smaller than the next target. A miss must retain its successor.
    for i in 0..n {
        if j == m {
            break;
        }
        let key = a(i);
        let mut hi = m;
        if method == Method::Gallop {
            // Exponentially bracket the lower bound starting at the cursor.
            let start = j;
            let mut step = 1;
            while step <= m - start {
                let probe = start + step - 1;
                if b(probe) >= key {
                    hi = probe;
                    break;
                }
                j = probe + 1;
                // A byte slice holds at most isize::MAX keys.
                step *= 2;
            }
        }
        while j < hi {
            let mid = j.midpoint(hi);
            if b(mid) < key {
                j = mid + 1;
            } else {
                hi = mid;
            }
        }
        if j < m && b(j) == key {
            hits += 1;
            j += 1;
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_keys(keys: &[u64], stride: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(keys.len() * stride);
        for &k in keys {
            let be = k.to_be_bytes();
            out.extend_from_slice(&be[8 - stride..]);
        }
        out
    }

    #[test]
    fn word_decoders_match_be_bytes_reference() {
        let samples: &[u8] = &[0x00, 0x01, 0x7f, 0x80, 0xfe, 0xff, 0x12, 0x34, 0x56, 0x78];
        for &a in samples {
            for &b in samples {
                for &c in samples {
                    assert_eq!(decode_u24([a, b, c]), u32::from_be_bytes([0, a, b, c]));
                }
            }
        }
        for i in 0..samples.len() {
            let b = |off: usize| samples[(i + off) % samples.len()];
            let c5 = [b(0), b(1), b(2), b(3), b(4)];
            let c6 = [b(0), b(1), b(2), b(3), b(4), b(5)];
            let c7 = [b(0), b(1), b(2), b(3), b(4), b(5), b(6)];
            assert_eq!(
                decode_u40(c5),
                u64::from_be_bytes([0, 0, 0, c5[0], c5[1], c5[2], c5[3], c5[4]])
            );
            assert_eq!(
                decode_u48(c6),
                u64::from_be_bytes([0, 0, c6[0], c6[1], c6[2], c6[3], c6[4], c6[5]])
            );
            assert_eq!(
                decode_u56(c7),
                u64::from_be_bytes([0, c7[0], c7[1], c7[2], c7[3], c7[4], c7[5], c7[6]])
            );
        }
    }

    #[test]
    fn narrow_strides_exact_across_methods_and_boundaries() {
        // Exhaustive 256x256 8-element subsets for every narrow odd/even stride,
        // exercising overlapped main loops, single-element tails, and extreme values.
        let base_vals: [u64; 8] = [
            0,
            1,
            0x0000_00ff,
            0x0000_0100,
            0x0001_0000,
            0x007f_ffff,
            0x00ff_fffe,
            0x00ff_ffff,
        ];
        for stride in [1usize, 2, 3, 4, 5, 6, 7, 8] {
            let mask = if stride == 8 {
                u64::MAX
            } else {
                (1u64 << (stride * 8)) - 1
            };
            let vals: [u64; 8] = std::array::from_fn(|i| {
                let shifted = if stride >= 4 {
                    (base_vals[i] << ((stride - 3) * 8)) | (i as u64)
                } else {
                    base_vals[i]
                };
                shifted & mask
            });
            let mut sorted_vals = vals.to_vec();
            sorted_vals.sort_unstable();
            sorted_vals.dedup();
            let k = sorted_vals.len();
            let sets: Vec<Vec<u8>> = (0..(1usize << k))
                .map(|bits| {
                    let keys: Vec<u64> = (0..k)
                        .filter(|&b| bits & (1 << b) != 0)
                        .map(|b| sorted_vals[b])
                        .collect();
                    encode_keys(&keys, stride)
                })
                .collect();
            for (i, a) in sets.iter().enumerate() {
                for (j, b) in sets.iter().enumerate() {
                    let expected = (i & j).count_ones() as usize;
                    for method in [Method::Merge, Method::Scan, Method::Gallop, Method::Binary] {
                        assert_eq!(
                            count(a, b, stride, method),
                            expected,
                            "stride={stride} i={i} j={j} method={method:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn choose_avoids_scan_on_narrow_strides_and_preserves_wide_cutoffs() {
        for stride in 1..=7 {
            assert_eq!(choose(0, 0, stride), Method::Merge);
            assert_eq!(choose(10, 10, stride), Method::Merge);
            assert_eq!(choose(10, 59, stride), Method::Merge);
            assert_eq!(choose(10, 60, stride), Method::Gallop);
            assert_eq!(choose(10, 2559, stride), Method::Gallop);
            assert_eq!(choose(10, 2560, stride), Method::Binary);
        }
        assert_eq!(choose(10, 39, 8), Method::Merge);
        assert_eq!(choose(10, 40, 8), Method::Gallop);
        assert_eq!(choose(10, 20, 9), Method::Scan);
        assert_eq!(choose(10, 159, 16), Method::Scan);
        assert_eq!(choose(10, 160, 16), Method::Gallop);
    }
}

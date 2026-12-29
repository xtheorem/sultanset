//! Compare sorted codes directly with the compatible keys from a packed window.
use crate::packed::{decode_u24, decode_u40, decode_u48, decode_u56};
use std::slice::ChunksExact;

pub(super) fn merge_u64_codes(
    core: &[u8],
    width: usize,
    window: ChunksExact<'_, u8>,
    gallop: bool,
    mut extract: impl FnMut(&[u8]) -> Option<u64>,
) -> usize {
    let n = core.len() / width;
    if n == 0 || window.len() == 0 {
        return 0;
    }
    // Enable galloping when the caller requests it or when `core` is much
    // longer than `window` (filtered `None` entries only increase skew).
    // Paired narrow-list trials showed linear scan beating gallop up to ~12x.
    let use_gallop = gallop || n >= window.len().saturating_mul(16);
    let mut extract = |key: &[u8]| {
        let code = extract(key)?;
        debug_assert!(width == 8 || code < 1u64 << (width * 8));
        Some(code)
    };
    match width {
        1 => count_codes_in_sorted(
            core.as_chunks::<1>().0,
            |c| c[0],
            window,
            |k| extract(k).map(|v| v as u8),
            use_gallop,
        ),
        2 => count_codes_in_sorted(
            core.as_chunks::<2>().0,
            u16::from_be_bytes,
            window,
            |k| extract(k).map(|v| v as u16),
            use_gallop,
        ),
        3 => count_codes_in_sorted(
            core.as_chunks::<3>().0,
            decode_u24,
            window,
            |k| extract(k).map(|v| v as u32),
            use_gallop,
        ),
        4 => count_codes_in_sorted(
            core.as_chunks::<4>().0,
            u32::from_be_bytes,
            window,
            |k| extract(k).map(|v| v as u32),
            use_gallop,
        ),
        5 => count_codes_in_sorted(
            core.as_chunks::<5>().0,
            decode_u40,
            window,
            extract,
            use_gallop,
        ),
        6 => count_codes_in_sorted(
            core.as_chunks::<6>().0,
            decode_u48,
            window,
            extract,
            use_gallop,
        ),
        7 => count_codes_in_sorted(
            core.as_chunks::<7>().0,
            decode_u56,
            window,
            extract,
            use_gallop,
        ),
        8 => count_codes_in_sorted(
            core.as_chunks::<8>().0,
            u64::from_be_bytes,
            window,
            extract,
            use_gallop,
        ),
        _ => unreachable!("width <= 8"),
    }
}

/// Merge or gallop strictly increasing extracted codes from `window` against sorted `core`.
fn count_codes_in_sorted<const W: usize, K: Copy + Ord>(
    core: &[[u8; W]],
    decode: impl Fn([u8; W]) -> K,
    window: ChunksExact<'_, u8>,
    mut extract: impl FnMut(&[u8]) -> Option<K>,
    gallop: bool,
) -> usize {
    let n = core.len();
    if n == 0 {
        return 0;
    }
    let last_core = decode(core[n - 1]);
    let mut i = 0usize;
    let mut hits = 0usize;
    if !gallop {
        let mut cv = decode(core[0]);
        for key in window {
            let Some(code) = extract(key) else {
                continue;
            };
            while cv < code {
                i += 1;
                if i == n {
                    return hits;
                }
                cv = decode(core[i]);
            }
            if cv == code {
                hits += 1;
                i += 1;
                if i == n {
                    return hits;
                }
                cv = decode(core[i]);
            }
        }
        return hits;
    }
    for key in window {
        let Some(code) = extract(key) else {
            continue;
        };
        if code > last_core {
            break;
        }
        let start = i;
        let mut step = 1usize;
        let mut hi = n;
        while step <= n - start {
            let probe = start + step - 1;
            if decode(core[probe]) >= code {
                hi = probe;
                break;
            }
            i = probe + 1;
            step *= 2;
        }
        i += core[i..hi].partition_point(|&c| decode(c) < code);
        if i == n {
            break;
        }
        if decode(core[i]) == code {
            hits += 1;
            i += 1;
            if i == n {
                break;
            }
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(bytes: &[u8], stride: usize) -> ChunksExact<'_, u8> {
        bytes.chunks_exact(stride)
    }

    fn encode(keys: &[u64], width: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(keys.len() * width);
        for &k in keys {
            let be = k.to_be_bytes();
            out.extend_from_slice(&be[8 - width..]);
        }
        out
    }

    #[test]
    fn merge_u64_codes_exact_across_all_widths_filters_and_skew() {
        for width in 1..=8 {
            let max_code = if width == 8 {
                u64::MAX
            } else {
                (1u64 << (width * 8)) - 1
            };
            let core_keys: Vec<u64> = (0u64..128)
                .map(|i| (i * 19 + 3).min(max_code))
                .collect::<Vec<_>>();
            let mut core_dedup = core_keys;
            core_dedup.sort_unstable();
            core_dedup.dedup();
            let core_bytes = encode(&core_dedup, width);

            // Strictly increasing codes within [0, max_code], including values
            // below min, hits, misses, max_code, and filtered-out (`None`) entries.
            let raw_pairs: [(u64, bool); 8] = [
                (0, true),
                (3, true),
                (22, false), // matches core[1] but filtered out
                (41, true),
                (100, true),
                (516, true),
                (2416, true),
                (max_code, true),
            ];
            let mut win_pairs: Vec<(u64, bool)> = raw_pairs
                .into_iter()
                .filter(|&(k, _)| k <= max_code)
                .collect();
            win_pairs.sort_unstable_by_key(|&(k, _)| k);
            win_pairs.dedup_by_key(|p| p.0);
            let win_bytes: Vec<u8> = win_pairs
                .iter()
                .flat_map(|&(k, ok)| {
                    let mut rec = [0u8; 9];
                    rec[..8].copy_from_slice(&k.to_be_bytes());
                    rec[8] = u8::from(ok);
                    rec
                })
                .collect();
            let expected = win_pairs
                .iter()
                .filter(|&&(k, ok)| ok && core_dedup.binary_search(&k).is_ok())
                .count();
            for gallop in [false, true] {
                let got =
                    merge_u64_codes(&core_bytes, width, window(&win_bytes, 9), gallop, |rec| {
                        let k = u64::from_be_bytes(rec[..8].try_into().unwrap());
                        (rec[8] != 0).then_some(k)
                    });
                assert_eq!(got, expected, "width={width} gallop={gallop}");
                assert_eq!(
                    merge_u64_codes(&[], width, window(&win_bytes, 9), gallop, |rec| {
                        Some(u64::from_be_bytes(rec[..8].try_into().unwrap()))
                    }),
                    0
                );
                assert_eq!(
                    merge_u64_codes(&core_bytes, width, window(&[], 9), gallop, |_| Some(0)),
                    0
                );
            }
        }
    }

    #[test]
    fn merge_u64_codes_handles_high_skew_both_directions() {
        let small: Vec<u64> = (0u64..10).map(|i| i * 37 + 5).collect();
        let large: Vec<u64> = (0u64..400).collect();
        let small_b3 = encode(&small, 3);
        let large_b3 = encode(&large, 3);
        let small_b4 = encode(&small, 4);
        let large_b4 = encode(&large, 4);
        let expected = small
            .iter()
            .filter(|x| large.binary_search(x).is_ok())
            .count();

        // Core >> window (triggers auto-gallop even when gallop=false)
        for gallop in [false, true] {
            let got = merge_u64_codes(&large_b3, 3, window(&small_b4, 4), gallop, |k| {
                Some(u64::from(u32::from_be_bytes(k.try_into().unwrap())))
            });
            assert_eq!(got, expected);
        }
        // Window >> core (must stay linear scan when gallop=false, still exact when true)
        for gallop in [false, true] {
            let got = merge_u64_codes(&small_b3, 3, window(&large_b4, 4), gallop, |k| {
                Some(u64::from(u32::from_be_bytes(k.try_into().unwrap())))
            });
            assert_eq!(got, expected);
        }
    }
}

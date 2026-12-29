//! Prune packed ranges, then select the probe direction from the surviving lengths.
use super::overlap;
use crate::Error;

fn direct(a: &[u8], b: &[u8], w: usize) -> usize {
    let method = overlap::choose(a.len().min(b.len()), a.len().max(b.len()), w);
    overlap::count(a, b, w, method)
}

fn direct_collect(a: &[u8], b: &[u8], w: usize, out: &mut Vec<u8>) -> Result<(), Error> {
    let method = overlap::choose(a.len().min(b.len()), a.len().max(b.len()), w);
    super::collect::collect(a, b, w, method, out)
}

// Byte offset of the first key >= pivot (or > pivot for an inclusive end).
fn bound(x: &[u8], pivot: &[u8], upper: bool) -> usize {
    let idx = match super::search_bytes(x, pivot) {
        Ok(i) => i + usize::from(upper),
        Err(i) => i,
    };
    idx * pivot.len()
}

// Intersect x with the closed span of y. Both lists are nonempty here.
fn trim<'a>(x: &'a [u8], y: &[u8], w: usize) -> &'a [u8] {
    let last = &y[y.len() - w..];
    let lo = if x[..w] < y[..w] {
        bound(x, &y[..w], false)
    } else {
        0
    };
    let hi = if &x[x.len() - w..] > last {
        bound(x, last, true)
    } else {
        x.len()
    };
    &x[lo..hi]
}

pub(super) fn clipped<'a>(a: &'a [u8], b: &'a [u8], w: usize) -> (&'a [u8], &'a [u8]) {
    if a.is_empty() || b.is_empty() {
        return (&[], &[]);
    }
    (trim(a, b, w), trim(b, a, w))
}

// Sample rank intervals. Separated intervals suggest different local
// densities. This heuristic never justifies skipping a single key.
fn skewed(a: &[u8], b: &[u8], w: usize) -> bool {
    let (n, m) = (a.len() / w, b.len() / w);
    // Pruning can turn an inexpensive search into a slower merge.
    if n.min(m) < 512
        || matches!(
            overlap::choose(n.min(m), n.max(m), w),
            overlap::Method::Gallop | overlap::Method::Binary
        )
    {
        return false;
    }
    let key = |len: usize, i: usize| ((len - 1) / 8 * i + (len - 1) % 8 * i / 8) * w;
    (0..8).any(|i| {
        a[key(n, i)..][..w] > b[key(m, i + 1)..][..w]
            || b[key(m, i)..][..w] > a[key(n, i + 1)..][..w]
    })
}

pub(super) fn count(a: &[u8], b: &[u8], w: usize) -> usize {
    // Keep the original constant-time exit for disjoint spans.
    if a.is_empty() || b.is_empty() || a[..w] > b[b.len() - w..] || b[..w] > a[a.len() - w..] {
        return 0;
    }
    if !skewed(a, b, w) {
        return direct(a, b, w);
    }
    refine(a, b, w, 4)
}

fn refine(a: &[u8], b: &[u8], w: usize, depth: usize) -> usize {
    let (a, b) = clipped(a, b, w);
    if depth == 0 || !skewed(a, b, w) {
        return direct(a, b, w);
    }
    // Split at the smaller median. Use lower_bound on the opposite
    // side so a pivot match is owned only by the right child.
    let i = a.len() / w / 2 * w;
    let j = b.len() / w / 2 * w;
    let (i, j) = if a[i..i + w] <= b[j..j + w] {
        (i, bound(b, &a[i..i + w], false))
    } else {
        (bound(a, &b[j..j + w], false), j)
    };
    refine(&a[..i], &b[..j], w, depth - 1) + refine(&a[i..], &b[j..], w, depth - 1)
}

pub(super) fn collect(a: &[u8], b: &[u8], w: usize) -> Result<Vec<u8>, Error> {
    if a.is_empty() || b.is_empty() || a[..w] > b[b.len() - w..] || b[..w] > a[a.len() - w..] {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let (a, b) = clipped(a, b, w);
    if a.is_empty() || b.is_empty() {
        return Ok(out);
    }
    if !skewed(a, b, w) {
        direct_collect(a, b, w, &mut out)?;
        return Ok(out);
    }
    refine_collect(a, b, w, 4, &mut out)?;
    Ok(out)
}

fn refine_collect(
    a: &[u8],
    b: &[u8],
    w: usize,
    depth: usize,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let (a, b) = clipped(a, b, w);
    if a.is_empty() || b.is_empty() {
        return Ok(());
    }
    if depth == 0 || !skewed(a, b, w) {
        return direct_collect(a, b, w, out);
    }
    let i = a.len() / w / 2 * w;
    let j = b.len() / w / 2 * w;
    let (i, j) = if a[i..i + w] <= b[j..j + w] {
        (i, bound(b, &a[i..i + w], false))
    } else {
        (bound(a, &b[j..j + w], false), j)
    };
    refine_collect(&a[..i], &b[..j], w, depth - 1, out)?;
    refine_collect(&a[i..], &b[j..], w, depth - 1, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_search_even_for_concentrated_keys() {
        let keys = |start: u64, n| {
            (start..start + n)
                .flat_map(u64::to_be_bytes)
                .collect::<Vec<_>>()
        };
        let a = keys(0, 4096);
        let b = keys(1000, 512);
        assert!(!skewed(&a, &b, 8));
        assert!(!skewed(&b, &a, 8));
        assert_eq!(count(&a, &b, 8), 512);
    }

    #[test]
    fn closed_bounds_and_counts_for_every_pair_of_subsets() {
        for w in [1, 8, 128] {
            let sets: Vec<Vec<u8>> = (0u32..256)
                .map(|mask| {
                    [0, 1, 5, 6, 127, 128, 254, 255]
                        .into_iter()
                        .enumerate()
                        .filter(|(i, _)| mask & (1 << i) != 0)
                        .flat_map(|(_, x)| std::iter::repeat_n(x, w))
                        .collect()
                })
                .collect();
            for (i, a) in sets.iter().enumerate() {
                for (j, b) in sets.iter().enumerate() {
                    let expected = a
                        .chunks_exact(w)
                        .filter(|&x| !b.is_empty() && x >= &b[..w] && x <= &b[b.len() - w..]);
                    assert!(clipped(a, b, w).0.chunks_exact(w).eq(expected));
                    assert_eq!(refine(a, b, w, 4), (i & j).count_ones() as usize);
                    let got = collect(a, b, w).unwrap();
                    assert_eq!(got, sets[i & j]);
                }
            }
        }
    }

    #[test]
    fn skew_with_matching_medians_and_extrema() {
        // Both endpoint tests and a split must retain matches exactly once.
        let a: Vec<_> = (0..=4095u16).map(|x| x * 16).chain([u16::MAX]).collect();
        let b: Vec<_> = (0..2048u16).chain(32768..34816).chain([u16::MAX]).collect();
        let expected = a.iter().filter(|x| b.contains(x)).count();
        let bytes = |keys: Vec<u16>| {
            keys.into_iter()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>()
        };
        let (a, b) = (bytes(a), bytes(b));
        assert!(skewed(&a, &b, 2));
        for (x, y) in [(&a, &b), (&b, &a)] {
            assert_eq!(count(x, y, 2), expected);
            assert_eq!(collect(x, y, 2).unwrap().len(), expected * 2);
            assert_eq!(count(x, &y[..4096], 2), 128);
            assert_eq!(collect(x, &y[..4096], 2).unwrap().len(), 128 * 2);
        }
    }
}

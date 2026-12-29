//! Materialize the ordered intersection using the strategy chosen for counting.
use super::overlap::Method;
use crate::Error;
use std::cmp::Ordering;

pub(super) fn collect(
    a: &[u8],
    b: &[u8],
    stride: usize,
    method: Method,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let (small, large) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if small.is_empty()
        || small[..stride] > large[large.len() - stride..]
        || large[..stride] > small[small.len() - stride..]
    {
        return Ok(());
    }
    if stride == 8 {
        let (x, _) = small.as_chunks::<8>();
        let (y, _) = large.as_chunks::<8>();
        return collect_fixed(x, y, u64::from_be_bytes, method, out);
    }
    collect_other(small, large, stride, method, out)
}

#[inline(never)]
fn collect_other(
    small: &[u8],
    large: &[u8],
    stride: usize,
    method: Method,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    match stride {
        1 => {
            let (x, _) = small.as_chunks::<1>();
            let (y, _) = large.as_chunks::<1>();
            collect_fixed(x, y, |c| c[0], method, out)
        }
        2 => {
            let (x, _) = small.as_chunks::<2>();
            let (y, _) = large.as_chunks::<2>();
            collect_fixed(x, y, u16::from_be_bytes, method, out)
        }
        4 => {
            let (x, _) = small.as_chunks::<4>();
            let (y, _) = large.as_chunks::<4>();
            collect_fixed(x, y, u32::from_be_bytes, method, out)
        }
        16 => {
            let (x, _) = small.as_chunks::<16>();
            let (y, _) = large.as_chunks::<16>();
            collect_fixed(x, y, u128::from_be_bytes, method, out)
        }
        32 => {
            let (x, _) = small.as_chunks::<32>();
            let (y, _) = large.as_chunks::<32>();
            collect_wide(x, y, method, out)
        }
        64 => {
            let (x, _) = small.as_chunks::<64>();
            let (y, _) = large.as_chunks::<64>();
            collect_wide(x, y, method, out)
        }
        128 => {
            let (x, _) = small.as_chunks::<128>();
            let (y, _) = large.as_chunks::<128>();
            collect_wide(x, y, method, out)
        }
        _ => collect_generic(small, large, stride, method, out),
    }
}

fn flush_chunks<const W: usize>(buf: &[[u8; W]], out: &mut Vec<u8>) -> Result<(), Error> {
    if !buf.is_empty() {
        let bytes = buf.as_flattened();
        out.try_reserve(bytes.len()).map_err(|_| Error::Capacity)?;
        out.extend_from_slice(bytes);
    }
    Ok(())
}

fn collect_fixed<const W: usize, K: Copy + Ord>(
    x: &[[u8; W]],
    y: &[[u8; W]],
    decode: impl Fn([u8; W]) -> K,
    method: Method,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let mut buf = [[0u8; W]; 256];
    let mut k = 0usize;
    let (n, m) = (x.len(), y.len());
    if matches!(method, Method::Merge | Method::Scan) {
        let (mut i, mut j) = (0usize, 0usize);
        while i < n && j < m {
            let raw = x[i];
            let xv = decode(raw);
            let yv = decode(y[j]);
            buf[k] = raw;
            k += usize::from(xv == yv);
            i += usize::from(xv <= yv);
            j += usize::from(xv >= yv);
            if k == buf.len() {
                flush_chunks(&buf, out)?;
                k = 0;
            }
        }
        return flush_chunks(&buf[..k], out);
    }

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
            buf[k] = raw;
            k += 1;
            if k == buf.len() {
                flush_chunks(&buf, out)?;
                k = 0;
            }
            j += 1;
        }
    }
    flush_chunks(&buf[..k], out)
}

fn collect_wide<const W: usize>(
    x: &[[u8; W]],
    y: &[[u8; W]],
    method: Method,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let (n, m) = (x.len(), y.len());
    if matches!(method, Method::Merge | Method::Scan) {
        let (mut i, mut j) = (0usize, 0usize);
        while i < n && j < m {
            match x[i].cmp(&y[j]) {
                Ordering::Less => i += 1,
                Ordering::Greater => j += 1,
                Ordering::Equal => {
                    out.try_reserve(W).map_err(|_| Error::Capacity)?;
                    out.extend_from_slice(&x[i]);
                    i += 1;
                    j += 1;
                }
            }
        }
        return Ok(());
    }

    let mut j = 0usize;
    for key in x {
        if j == m {
            break;
        }
        let mut hi = m;
        if method == Method::Gallop {
            let start = j;
            let mut step = 1usize;
            while step <= m - start {
                let probe = start + step - 1;
                if &y[probe] >= key {
                    hi = probe;
                    break;
                }
                j = probe + 1;
                step *= 2;
            }
        }
        j += y[j..hi].partition_point(|c| c < key);
        if j < m && &y[j] == key {
            out.try_reserve(W).map_err(|_| Error::Capacity)?;
            out.extend_from_slice(key);
            j += 1;
        }
    }
    Ok(())
}

fn collect_generic(
    small: &[u8],
    large: &[u8],
    stride: usize,
    method: Method,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    if matches!(method, Method::Merge | Method::Scan) {
        let mut a_iter = small.chunks_exact(stride);
        let mut b_iter = large.chunks_exact(stride);
        let mut cur_a = a_iter.next();
        let mut cur_b = b_iter.next();
        while let (Some(x), Some(y)) = (cur_a, cur_b) {
            match x.cmp(y) {
                Ordering::Less => cur_a = a_iter.next(),
                Ordering::Greater => cur_b = b_iter.next(),
                Ordering::Equal => {
                    out.try_reserve(stride).map_err(|_| Error::Capacity)?;
                    out.extend_from_slice(x);
                    cur_a = a_iter.next();
                    cur_b = b_iter.next();
                }
            }
        }
        return Ok(());
    }

    let m = large.len() / stride;
    let mut j = 0usize;
    for key in small.chunks_exact(stride) {
        if j == m {
            break;
        }
        let mut hi = m;
        if method == Method::Gallop {
            let start = j;
            let mut step = 1usize;
            while step <= m - start {
                let probe = start + step - 1;
                if &large[probe * stride..][..stride] >= key {
                    hi = probe;
                    break;
                }
                j = probe + 1;
                step *= 2;
            }
        }
        let slice = &large[j * stride..hi * stride];
        let rel = match super::search_bytes(slice, key) {
            Ok(i) | Err(i) => i,
        };
        j += rel;
        if j < m && &large[j * stride..][..stride] == key {
            out.try_reserve(stride).map_err(|_| Error::Capacity)?;
            out.extend_from_slice(key);
            j += 1;
        }
    }
    Ok(())
}

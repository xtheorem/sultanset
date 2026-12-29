//! Fast plain-packed union, difference and symmetric difference over
//! strictly increasing, equal-stride big-endian byte buffers.
use crate::Error;
use std::cmp::Ordering;
use std::hint::select_unpredictable;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MergeOp {
    Union,
    Difference,
    Xor,
}

fn clone_bytes(src: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    out.try_reserve_exact(src.len())
        .map_err(|_| Error::Capacity)?;
    out.extend_from_slice(src);
    Ok(out)
}

fn concat_bytes(first: &[u8], second: &[u8]) -> Result<Vec<u8>, Error> {
    let total = first
        .len()
        .checked_add(second.len())
        .ok_or(Error::Capacity)?;
    let mut out = Vec::new();
    out.try_reserve_exact(total).map_err(|_| Error::Capacity)?;
    out.extend_from_slice(first);
    out.extend_from_slice(second);
    Ok(out)
}

fn flush_chunks<const W: usize>(buf: &[[u8; W]], out: &mut Vec<u8>) -> Result<(), Error> {
    if !buf.is_empty() {
        let bytes = buf.as_flattened();
        out.try_reserve(bytes.len()).map_err(|_| Error::Capacity)?;
        out.extend_from_slice(bytes);
    }
    Ok(())
}

fn append_tail(tail: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
    if !tail.is_empty() {
        out.try_reserve(tail.len()).map_err(|_| Error::Capacity)?;
        out.extend_from_slice(tail);
    }
    Ok(())
}

pub(super) fn combine(a: &[u8], b: &[u8], stride: usize, op: MergeOp) -> Result<Vec<u8>, Error> {
    match op {
        MergeOp::Union | MergeOp::Xor => {
            if a.is_empty() {
                return clone_bytes(b);
            }
            if b.is_empty() {
                return clone_bytes(a);
            }
            if a[a.len() - stride..] < b[..stride] {
                return concat_bytes(a, b);
            }
            if b[b.len() - stride..] < a[..stride] {
                return concat_bytes(b, a);
            }
        }
        MergeOp::Difference => {
            if a.is_empty() {
                return Ok(Vec::new());
            }
            if b.is_empty()
                || a[a.len() - stride..] < b[..stride]
                || b[b.len() - stride..] < a[..stride]
            {
                return clone_bytes(a);
            }
        }
    }

    // Start with a lower bound. Subsequent growth may leave spare capacity.
    let min_bytes = match op {
        MergeOp::Union => a.len().max(b.len()),
        MergeOp::Difference => a.len().saturating_sub(b.len()),
        MergeOp::Xor => a.len().abs_diff(b.len()),
    };
    let mut out = Vec::new();
    out.try_reserve(min_bytes).map_err(|_| Error::Capacity)?;

    if stride == 8 {
        let (x, _) = a.as_chunks::<8>();
        let (y, _) = b.as_chunks::<8>();
        combine_fixed(x, y, u64::from_be_bytes, op, &mut out)?;
        return Ok(out);
    }
    combine_other(a, b, stride, op, &mut out)?;
    Ok(out)
}

#[inline(never)]
fn combine_other(
    a: &[u8],
    b: &[u8],
    stride: usize,
    op: MergeOp,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    match stride {
        1 => {
            let (x, _) = a.as_chunks::<1>();
            let (y, _) = b.as_chunks::<1>();
            combine_fixed(x, y, |c| c[0], op, out)
        }
        2 => {
            let (x, _) = a.as_chunks::<2>();
            let (y, _) = b.as_chunks::<2>();
            combine_fixed(x, y, u16::from_be_bytes, op, out)
        }
        4 => {
            let (x, _) = a.as_chunks::<4>();
            let (y, _) = b.as_chunks::<4>();
            combine_fixed(x, y, u32::from_be_bytes, op, out)
        }
        16 => {
            let (x, _) = a.as_chunks::<16>();
            let (y, _) = b.as_chunks::<16>();
            combine_fixed(x, y, u128::from_be_bytes, op, out)
        }
        32 => {
            let (x, _) = a.as_chunks::<32>();
            let (y, _) = b.as_chunks::<32>();
            combine_wide(x, y, op, out)
        }
        64 => {
            let (x, _) = a.as_chunks::<64>();
            let (y, _) = b.as_chunks::<64>();
            combine_wide(x, y, op, out)
        }
        128 => {
            let (x, _) = a.as_chunks::<128>();
            let (y, _) = b.as_chunks::<128>();
            combine_wide(x, y, op, out)
        }
        _ => combine_generic(a, b, stride, op, out),
    }
}

fn combine_fixed<const W: usize, K: Copy + Ord>(
    x: &[[u8; W]],
    y: &[[u8; W]],
    decode: impl Fn([u8; W]) -> K,
    op: MergeOp,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let mut buf = [[0u8; W]; 256];
    let mut k = 0usize;
    let (mut i, mut j) = (0usize, 0usize);
    let (n, m) = (x.len(), y.len());
    match op {
        MergeOp::Union => {
            while i < n && j < m {
                let xa = x[i];
                let yb = y[j];
                let xv = decode(xa);
                let yv = decode(yb);
                let le = xv <= yv;
                let ge = xv >= yv;
                buf[k] = select_unpredictable(le, xa, yb);
                k += 1;
                i += usize::from(le);
                j += usize::from(ge);
                if k == buf.len() {
                    flush_chunks(&buf, out)?;
                    k = 0;
                }
            }
            flush_chunks(&buf[..k], out)?;
            let tail = if i < n {
                x[i..].as_flattened()
            } else {
                y[j..].as_flattened()
            };
            append_tail(tail, out)
        }
        MergeOp::Difference => {
            while i < n && j < m {
                let xa = x[i];
                let xv = decode(xa);
                let yv = decode(y[j]);
                buf[k] = xa;
                k += usize::from(xv < yv);
                i += usize::from(xv <= yv);
                j += usize::from(xv >= yv);
                if k == buf.len() {
                    flush_chunks(&buf, out)?;
                    k = 0;
                }
            }
            flush_chunks(&buf[..k], out)?;
            append_tail(x[i..].as_flattened(), out)
        }
        MergeOp::Xor => {
            while i < n && j < m {
                let xa = x[i];
                let yb = y[j];
                let xv = decode(xa);
                let yv = decode(yb);
                let lt = xv < yv;
                let gt = xv > yv;
                buf[k] = select_unpredictable(lt, xa, yb);
                k += usize::from(xv != yv);
                i += usize::from(!gt);
                j += usize::from(!lt);
                if k == buf.len() {
                    flush_chunks(&buf, out)?;
                    k = 0;
                }
            }
            flush_chunks(&buf[..k], out)?;
            let tail = if i < n {
                x[i..].as_flattened()
            } else {
                y[j..].as_flattened()
            };
            append_tail(tail, out)
        }
    }
}

fn combine_wide<const W: usize>(
    x: &[[u8; W]],
    y: &[[u8; W]],
    op: MergeOp,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let (mut i, mut j) = (0usize, 0usize);
    let (n, m) = (x.len(), y.len());
    match op {
        MergeOp::Union => {
            while i < n && j < m {
                let slice = match x[i].cmp(&y[j]) {
                    Ordering::Less => {
                        let s = &x[i];
                        i += 1;
                        s
                    }
                    Ordering::Greater => {
                        let s = &y[j];
                        j += 1;
                        s
                    }
                    Ordering::Equal => {
                        let s = &x[i];
                        i += 1;
                        j += 1;
                        s
                    }
                };
                out.try_reserve(W).map_err(|_| Error::Capacity)?;
                out.extend_from_slice(slice);
            }
            let tail = if i < n {
                x[i..].as_flattened()
            } else {
                y[j..].as_flattened()
            };
            append_tail(tail, out)
        }
        MergeOp::Difference => {
            while i < n && j < m {
                match x[i].cmp(&y[j]) {
                    Ordering::Less => {
                        out.try_reserve(W).map_err(|_| Error::Capacity)?;
                        out.extend_from_slice(&x[i]);
                        i += 1;
                    }
                    Ordering::Greater => j += 1,
                    Ordering::Equal => {
                        i += 1;
                        j += 1;
                    }
                }
            }
            append_tail(x[i..].as_flattened(), out)
        }
        MergeOp::Xor => {
            while i < n && j < m {
                match x[i].cmp(&y[j]) {
                    Ordering::Less => {
                        out.try_reserve(W).map_err(|_| Error::Capacity)?;
                        out.extend_from_slice(&x[i]);
                        i += 1;
                    }
                    Ordering::Greater => {
                        out.try_reserve(W).map_err(|_| Error::Capacity)?;
                        out.extend_from_slice(&y[j]);
                        j += 1;
                    }
                    Ordering::Equal => {
                        i += 1;
                        j += 1;
                    }
                }
            }
            let tail = if i < n {
                x[i..].as_flattened()
            } else {
                y[j..].as_flattened()
            };
            append_tail(tail, out)
        }
    }
}

fn combine_generic(
    a: &[u8],
    b: &[u8],
    stride: usize,
    op: MergeOp,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let (mut i, mut j) = (0usize, 0usize);
    match op {
        MergeOp::Union => {
            while i < a.len() && j < b.len() {
                let x = &a[i..i + stride];
                let y = &b[j..j + stride];
                let slice = match x.cmp(y) {
                    Ordering::Less => {
                        i += stride;
                        x
                    }
                    Ordering::Greater => {
                        j += stride;
                        y
                    }
                    Ordering::Equal => {
                        i += stride;
                        j += stride;
                        x
                    }
                };
                out.try_reserve(stride).map_err(|_| Error::Capacity)?;
                out.extend_from_slice(slice);
            }
            append_tail(if i < a.len() { &a[i..] } else { &b[j..] }, out)
        }
        MergeOp::Difference => {
            while i < a.len() && j < b.len() {
                let x = &a[i..i + stride];
                let y = &b[j..j + stride];
                match x.cmp(y) {
                    Ordering::Less => {
                        out.try_reserve(stride).map_err(|_| Error::Capacity)?;
                        out.extend_from_slice(x);
                        i += stride;
                    }
                    Ordering::Greater => j += stride,
                    Ordering::Equal => {
                        i += stride;
                        j += stride;
                    }
                }
            }
            append_tail(&a[i..], out)
        }
        MergeOp::Xor => {
            while i < a.len() && j < b.len() {
                let x = &a[i..i + stride];
                let y = &b[j..j + stride];
                match x.cmp(y) {
                    Ordering::Less => {
                        out.try_reserve(stride).map_err(|_| Error::Capacity)?;
                        out.extend_from_slice(x);
                        i += stride;
                    }
                    Ordering::Greater => {
                        out.try_reserve(stride).map_err(|_| Error::Capacity)?;
                        out.extend_from_slice(y);
                        j += stride;
                    }
                    Ordering::Equal => {
                        i += stride;
                        j += stride;
                    }
                }
            }
            append_tail(if i < a.len() { &a[i..] } else { &b[j..] }, out)
        }
    }
}

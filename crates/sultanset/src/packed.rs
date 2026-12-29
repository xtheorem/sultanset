use crate::{Count, Domain, Error};
use std::ops::Range;

mod collect;
mod merge;
mod overlap;
pub(crate) use overlap::{decode_u24, decode_u40, decode_u48, decode_u56};
mod prune;

/// Both buffers must contain strictly increasing, fixed-width keys.
pub(crate) fn count_sorted(a: &[u8], b: &[u8], stride: usize) -> usize {
    prune::count(a, b, stride)
}

#[cfg(test)]
mod overlap_tests;

#[derive(Clone, Default)]
pub(crate) struct Packed(Vec<u8>);

impl Packed {
    pub(crate) fn checked_bytes(domain: Domain, bytes: Vec<u8>) -> Result<Self, Error> {
        Self::try_checked_bytes(domain, bytes).map_err(|(error, _)| error)
    }

    pub(crate) fn try_checked_bytes(
        domain: Domain,
        bytes: Vec<u8>,
    ) -> Result<Self, (Error, Vec<u8>)> {
        if let Err(error) = Self::validate(domain, &bytes) {
            return Err((error, bytes));
        }
        Ok(Self(bytes))
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn capacity(&self) -> usize {
        self.0.capacity()
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    pub(crate) fn validate(domain: Domain, bytes: &[u8]) -> Result<(), Error> {
        let keys = bytes.chunks_exact(domain.byte_len());
        if !keys.remainder().is_empty() {
            return Err(Error::WrongLength);
        }
        // Equal-stride big-endian order is numeric order. Both the padding
        // and the declared length impose upper bounds, so after checking
        // strict order it suffices to validate the largest key.
        if let Some(last) = keys.clone().next_back() {
            if !keys.is_sorted_by(|a, b| a < b) {
                return Err(Error::UnsortedKeys);
            }
            domain.check(last)?;
        }
        Ok(())
    }

    pub fn ordered(
        stride: usize,
        n: usize,
        keys: impl Iterator<Item = Vec<u8>>,
    ) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(n.checked_mul(stride).ok_or(Error::Capacity)?)
            .map_err(|_| Error::Capacity)?;
        for key in keys {
            bytes.extend_from_slice(&key);
        }
        debug_assert_eq!(bytes.len(), stride * n);
        Ok(Self(bytes))
    }

    pub fn integers(domain: Domain, input: &[u64]) -> Result<Self, Error> {
        let mut values = Vec::new();
        values
            .try_reserve_exact(input.len())
            .map_err(|_| Error::Capacity)?;
        values.extend_from_slice(input);
        values.sort_unstable();
        values.dedup();
        Self::sorted_integers(domain, &values)
    }

    pub fn sorted_integers(domain: Domain, values: &[u64]) -> Result<Self, Error> {
        if let Some(&last) = values.last()
            && Count::from(last) >= domain.length()
        {
            return Err(Error::OutOfDomain);
        }
        let stride = domain.byte_len();
        let size = values.len().checked_mul(stride).ok_or(Error::Capacity)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(|_| Error::Capacity)?;
        if stride == 8 {
            for x in values {
                bytes.extend_from_slice(&x.to_be_bytes());
            }
            return Ok(Self(bytes));
        }
        bytes.resize(size, 0);
        let used = stride.min(8);
        for (key, value) in bytes.chunks_exact_mut(stride).zip(values) {
            key[stride - used..].copy_from_slice(&value.to_be_bytes()[8 - used..]);
        }
        Ok(Self(bytes))
    }

    pub fn new(domain: Domain, mut keys: Vec<&[u8]>) -> Result<Self, Error> {
        keys.sort_unstable();
        keys.dedup();
        let mut bytes = Vec::new();
        let len = keys
            .len()
            .checked_mul(domain.byte_len())
            .ok_or(Error::Capacity)?;
        bytes.try_reserve_exact(len).map_err(|_| Error::Capacity)?;
        for key in keys {
            bytes.extend_from_slice(key);
        }
        Ok(Self(bytes))
    }

    pub fn len(&self, domain: Domain) -> usize {
        self.0.len() / domain.byte_len()
    }

    pub fn keys(&self, stride: usize) -> std::slice::ChunksExact<'_, u8> {
        self.0.chunks_exact(stride)
    }

    pub fn intersection_count(&self, other: &Self, stride: usize) -> usize {
        count_sorted(&self.0, &other.0, stride)
    }

    pub fn intersection(&self, other: &Self, stride: usize) -> Result<Self, Error> {
        Ok(Self(prune::collect(&self.0, &other.0, stride)?))
    }

    pub fn union(&self, other: &Self, stride: usize) -> Result<Self, Error> {
        Ok(Self(merge::combine(
            &self.0,
            &other.0,
            stride,
            merge::MergeOp::Union,
        )?))
    }

    pub fn difference(&self, other: &Self, stride: usize) -> Result<Self, Error> {
        Ok(Self(merge::combine(
            &self.0,
            &other.0,
            stride,
            merge::MergeOp::Difference,
        )?))
    }

    pub fn symmetric_difference(&self, other: &Self, stride: usize) -> Result<Self, Error> {
        Ok(Self(merge::combine(
            &self.0,
            &other.0,
            stride,
            merge::MergeOp::Xor,
        )?))
    }

    pub fn common<'a>(&'a self, other: &'a Self, stride: usize) -> impl Iterator<Item = &'a [u8]> {
        let mut a = self.keys(stride).peekable();
        let mut b = other.keys(stride).peekable();
        std::iter::from_fn(move || {
            use std::cmp::Ordering::*;
            loop {
                match a.peek()?.cmp(b.peek()?) {
                    Less => {
                        a.next();
                    }
                    Greater => {
                        b.next();
                    }
                    Equal => {
                        b.next();
                        return a.next();
                    }
                }
            }
        })
    }

    pub fn window(&self, domain: &Domain, window: Range<Count>) -> std::slice::ChunksExact<'_, u8> {
        let stride = domain.byte_len();
        let offset = |bound: Count| {
            if bound.0 == 0u8.into() {
                0
            } else if bound == domain.length() {
                self.0.len()
            } else {
                self.lower_bound(&bound.key(stride)) * stride
            }
        };
        self.0[offset(window.start)..offset(window.end)].chunks_exact(stride)
    }

    #[inline]
    pub fn contains(&self, key: &[u8]) -> bool {
        self.search(key).is_ok()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[inline]
    pub fn search(&self, key: &[u8]) -> Result<usize, usize> {
        search_bytes(&self.0, key)
    }

    /// The batch is nonempty and strictly increasing. Outside its first
    /// and last keys the existing list remains logically unchanged.
    pub(super) fn assign_window(
        &mut self,
        batch: Self,
        stride: usize,
        present: bool,
    ) -> Result<(), Error> {
        let first = &batch.0[..stride];
        let last = &batch.0[batch.0.len() - stride..];
        let lo = self.search(first).unwrap_or_else(|n| n) * stride;
        let hi = self.search(last).map_or_else(|n| n, |n| n + 1) * stride;
        // In a consecutive run every key in the window is assigned.
        // Subtract before comparing to avoid wrapping at u64::MAX.
        let consecutive = stride <= 8 && {
            let read = |key: &[u8]| key.iter().fold(0u64, |v, &b| v << 8 | u64::from(b));
            read(last) - read(first) == (batch.0.len() / stride - 1) as u64
        };
        let replacement = if lo == hi || consecutive {
            if present { batch.0 } else { Vec::new() }
        } else {
            let op = if present {
                merge::MergeOp::Union
            } else {
                merge::MergeOp::Difference
            };
            // For scattered updates a window almost as large as the
            // original would still require copying the merge back.
            if hi - lo > self.0.len() / 2 {
                self.0 = merge::combine(&self.0, &batch.0, stride, op)?;
                return Ok(());
            }
            merge::combine(&self.0[lo..hi], &batch.0, stride, op)?
        };
        let old = self.0.len();
        if lo == 0 && hi == old {
            self.0 = replacement;
            return Ok(());
        }
        // Reserve before the first write. This keeps failures atomic.
        let growth = replacement.len().saturating_sub(hi - lo);
        self.0.try_reserve(growth).map_err(|_| Error::Capacity)?;
        self.0.resize(old + growth, 0);
        let end = lo + replacement.len();
        if end != hi {
            self.0.copy_within(hi..old, end);
            self.0.truncate(end + (old - hi));
        }
        self.0[lo..end].copy_from_slice(&replacement);
        Ok(())
    }

    pub fn remove_at(&mut self, index: usize, stride: usize) {
        let start = index * stride;
        self.0.drain(start..start + stride);
    }

    pub fn insert_at(&mut self, index: usize, key: &[u8]) -> Result<(), Error> {
        let start = index * key.len();
        self.0.try_reserve(key.len()).map_err(|_| Error::Capacity)?;
        self.0.extend_from_slice(key);
        self.0[start..].rotate_right(key.len());
        Ok(())
    }

    /// Merge two ordered toggle lists, visiting each candidate exactly once.
    pub fn merge(
        &self,
        other: &Self,
        stride: usize,
        mut keep: impl FnMut(&[u8], bool, bool) -> bool,
    ) -> Result<Self, Error> {
        use std::cmp::Ordering;
        let mut left = self.keys(stride);
        let mut right = other.keys(stride);
        let mut cur_a = left.next();
        let mut cur_b = right.next();
        let mut out = Vec::new();
        while let (Some(a), Some(b)) = (cur_a, cur_b) {
            let (key, in_a, in_b) = match a.cmp(b) {
                Ordering::Less => {
                    cur_a = left.next();
                    (a, true, false)
                }
                Ordering::Greater => {
                    cur_b = right.next();
                    (b, false, true)
                }
                Ordering::Equal => {
                    cur_a = left.next();
                    cur_b = right.next();
                    (a, true, true)
                }
            };
            if keep(key, in_a, in_b) {
                out.try_reserve(stride).map_err(|_| Error::Capacity)?;
                out.extend_from_slice(key);
            }
        }
        for key in cur_a.into_iter().chain(left) {
            if keep(key, true, false) {
                out.try_reserve(stride).map_err(|_| Error::Capacity)?;
                out.extend_from_slice(key);
            }
        }
        for key in cur_b.into_iter().chain(right) {
            if keep(key, false, true) {
                out.try_reserve(stride).map_err(|_| Error::Capacity)?;
                out.extend_from_slice(key);
            }
        }
        Ok(Self(out))
    }

    #[inline]
    pub(crate) fn lower_bound(&self, key: &[u8]) -> usize {
        match self.search(key) {
            Ok(i) | Err(i) => i,
        }
    }
}

#[inline]
pub(super) fn search_bytes(bytes: &[u8], key: &[u8]) -> Result<usize, usize> {
    if bytes.is_empty() {
        return Err(0);
    }
    if key.len() == 8 {
        let target = u64::from_be_bytes(key.try_into().unwrap());
        let (chunks, _) = bytes.as_chunks::<8>();
        return chunks.binary_search_by_key(&target, |&c| u64::from_be_bytes(c));
    }
    search_other(bytes, key)
}

#[inline(never)]
fn search_other(bytes: &[u8], key: &[u8]) -> Result<usize, usize> {
    macro_rules! short {
        ($n:literal, $decode:ident) => {{
            let target = $decode(key.try_into().unwrap());
            bytes
                .as_chunks::<$n>()
                .0
                .binary_search_by_key(&target, |&c| $decode(c))
        }};
    }
    match key.len() {
        1 => bytes.binary_search(&key[0]),
        2 => {
            let target = u16::from_be_bytes([key[0], key[1]]);
            let (chunks, _) = bytes.as_chunks::<2>();
            chunks.binary_search_by_key(&target, |&c| u16::from_be_bytes(c))
        }
        3 => short!(3, decode_u24),
        5 => short!(5, decode_u40),
        6 => short!(6, decode_u48),
        7 => short!(7, decode_u56),
        4 => {
            let target = u32::from_be_bytes(key.try_into().unwrap());
            let (chunks, _) = bytes.as_chunks::<4>();
            chunks.binary_search_by_key(&target, |&c| u32::from_be_bytes(c))
        }
        16 => {
            let target = u128::from_be_bytes(key.try_into().unwrap());
            let (chunks, _) = bytes.as_chunks::<16>();
            chunks.binary_search_by_key(&target, |&c| u128::from_be_bytes(c))
        }
        32 => {
            let target: &[u8; 32] = key.try_into().unwrap();
            let (chunks, _) = bytes.as_chunks::<32>();
            chunks.binary_search(target)
        }
        64 => {
            let target: &[u8; 64] = key.try_into().unwrap();
            let (chunks, _) = bytes.as_chunks::<64>();
            chunks.binary_search(target)
        }
        128 => {
            let target: &[u8; 128] = key.try_into().unwrap();
            let (chunks, _) = bytes.as_chunks::<128>();
            chunks.binary_search(target)
        }
        stride => search_generic(bytes, key, stride),
    }
}

fn search_generic(bytes: &[u8], key: &[u8], stride: usize) -> Result<usize, usize> {
    let mut size = bytes.len() / stride;
    if size == 0 {
        return Err(0);
    }
    let mut base = 0usize;
    while size > 1 {
        let half = size / 2;
        let mid = base + half;
        let cmp = bytes[mid * stride..][..stride].cmp(key);
        base = std::hint::select_unpredictable(cmp == std::cmp::Ordering::Greater, base, mid);
        size -= half;
    }
    let cmp = bytes[base * stride..][..stride].cmp(key);
    if cmp == std::cmp::Ordering::Equal {
        Ok(base)
    } else {
        Err(base + usize::from(cmp == std::cmp::Ordering::Less))
    }
}

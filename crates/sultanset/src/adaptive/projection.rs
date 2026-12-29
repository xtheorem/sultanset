//! Keys with a common prefix p and suffix s, x = (p << (b + k)) | (m << k) | s.
//! With p and s fixed, x increases exactly when m does, so projected keys keep
//! the input order. Span owns the contiguous bit layout.
use super::coordinates::{Codes, Frame, Relation, Shared, relate};
use super::masked::{slice_chunks, trim_range};
use crate::{Count, Domain, Error, Packed};
use std::{cmp::Ordering, slice::ChunksExact};

const MAX_KEY: usize = 128;

/// Bits [low, low + width) of a key, counting from the least significant.
/// Every bit outside the span agrees across the observed keys.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Span {
    low: usize,
    width: usize,
}

impl Span {
    /// Find the smallest span of varying bits in strictly increasing keys.
    /// Empty and singleton lists vary nowhere. Give them the last bit, so
    /// that projected keys always occupy at least one byte.
    pub fn observe(mut keys: ChunksExact<'_, u8>) -> Self {
        let (Some(first), Some(last)) = (keys.next(), keys.next_back()) else {
            return Self { low: 0, width: 1 };
        };
        // Every key lies between the ends, so it shares their common prefix.
        let i = first.iter().zip(last).position(|(a, b)| a != b).unwrap();
        let high = (first.len() - 1 - i) * 8 + (first[i] ^ last[i]).ilog2() as usize;
        // The suffix needs every key. Stop once nothing is left to share.
        let mut low = agreeing_suffix(first, last);
        for key in keys {
            if low == 0 {
                break;
            }
            low = low.min(agreeing_suffix(first, key));
        }
        Self {
            low,
            width: high - low + 1,
        }
    }

    fn key_bytes(self) -> usize {
        self.width.div_ceil(8)
    }

    /// Template and key bytes for n keys. Projected keys are no longer than
    /// the originals, so the product is at most the input length. A slice
    /// holds at most isize::MAX bytes, which leaves room for the template.
    pub fn bytes(self, n: usize, stride: usize) -> usize {
        stride + n * self.key_bytes()
    }

    /// Write bits [low, low + width) of `key`, right-aligned with zero padding.
    fn project(self, key: &[u8], out: &mut [u8]) {
        let shift = self.low % 8;
        let end = key.len() - self.low / 8;
        if shift == 0 {
            out.copy_from_slice(&key[end - out.len()..end]);
            out[0] &= u8::MAX >> (8 * out.len() - self.width);
            return;
        }
        for (j, byte) in out.iter_mut().rev().enumerate() {
            let i = end - 1 - j;
            let above = if i > 0 { key[i - 1] } else { 0 };
            *byte = (u16::from_be_bytes([above, key[i]]) >> shift) as u8;
        }
        out[0] &= u8::MAX >> (8 * out.len() - self.width);
    }

    /// The span bits inside key word `i`, counting from the least significant.
    fn word_mask(self, i: usize) -> u64 {
        let start = 64 * i;
        let from = self.low.max(start);
        let to = (self.low + self.width).min(start + 64);
        if from >= to {
            return 0;
        }
        (u64::MAX >> (64 - (to - from))) << (from - start)
    }

    /// Toggle the span of `key` by a projected key.
    fn deposit(self, projected: &[u8], key: &mut [u8]) {
        let shift = self.low % 8;
        let end = key.len() - self.low / 8;
        for (j, &byte) in projected.iter().rev().enumerate() {
            let [above, here] = (u16::from(byte) << shift).to_be_bytes();
            let i = end - 1 - j;
            key[i] ^= here;
            // Bits above the key are padding, which is always zero.
            if i > 0 {
                key[i - 1] ^= above;
            }
        }
    }

    /// Compare the bits outside the span. The template is zero inside it.
    fn matches_template(self, key: &[u8], template: &[u8]) -> bool {
        self.cmp_suffix(key, template) == Ordering::Equal
            && self.cmp_prefix(key, template) == Ordering::Equal
    }

    fn cmp_prefix(self, key: &[u8], template: &[u8]) -> Ordering {
        let top = self.low + self.width - 1;
        let first = key.len() - 1 - top / 8;
        let above = !(u8::MAX >> (7 - top % 8));
        key[..first]
            .cmp(&template[..first])
            .then_with(|| (key[first] & above).cmp(&(template[first] & above)))
    }

    fn cmp_suffix(self, key: &[u8], template: &[u8]) -> Ordering {
        let last = key.len() - 1 - self.low / 8;
        let below = (1u8 << (self.low % 8)) - 1;
        (key[last] & below)
            .cmp(&(template[last] & below))
            .then_with(|| key[last + 1..].cmp(&template[last + 1..]))
    }
}

/// Number of equal low bits in two distinct keys.
fn agreeing_suffix(a: &[u8], b: &[u8]) -> usize {
    let mut bits = 0;
    for (x, y) in a.iter().zip(b).rev() {
        if x != y {
            return bits + (x ^ y).trailing_zeros() as usize;
        }
        bits += 8;
    }
    bits
}

fn reserve(len: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| Error::Capacity)?;
    Ok(bytes)
}

pub(super) struct Projection {
    span: Span,
    /// Fixed bits at full key width, zero inside the span.
    template: Vec<u8>,
    /// Strictly increasing big-endian keys of `span.key_bytes()` bytes.
    keys: Vec<u8>,
}

impl Projection {
    /// Copy the varying bits using at most `spare` bytes of new buffers.
    pub fn new(
        span: Span,
        source: ChunksExact<'_, u8>,
        stride: usize,
        spare: usize,
    ) -> Result<Self, Error> {
        if span.bytes(source.len(), stride) > spare {
            return Err(Error::Capacity);
        }
        let width = span.key_bytes();
        let mut out = Self {
            span,
            template: reserve(stride)?,
            keys: reserve(source.len() * width)?,
        };
        // An allocator may return more than requested.
        if out.retained_bytes() > spare {
            return Err(Error::Capacity);
        }
        out.template.resize(stride, 0);
        out.keys.resize(source.len() * width, 0);
        for (key, projected) in source.clone().zip(out.keys.chunks_exact_mut(width)) {
            span.project(key, projected);
        }
        if let Some(first) = source.clone().next() {
            out.template.copy_from_slice(first);
            span.deposit(&out.keys[..width], &mut out.template);
        }
        debug_assert!(out.keys().is_sorted_by(|a, b| a < b));
        debug_assert!(
            source
                .clone()
                .all(|key| span.matches_template(key, &out.template))
        );
        Ok(out)
    }

    pub fn retained_bytes(&self) -> usize {
        self.template.capacity() + self.keys.capacity()
    }

    pub fn keys(&self) -> ChunksExact<'_, u8> {
        self.keys.chunks_exact(self.span.key_bytes())
    }

    /// Stored keys as one buffer, `key_bytes` each.
    pub fn codes(&self) -> &[u8] {
        &self.keys
    }

    pub fn key_bytes(&self) -> usize {
        self.span.key_bytes()
    }

    /// Count directly in coordinates. For different spans translate the
    /// shorter list into the longer list's frame. The surviving codes
    /// remain strictly ordered because they denote the same full keys.
    pub fn common(&self, other: &Self) -> Option<usize> {
        match relate(self, other) {
            Relation::Disjoint => Some(0),
            Relation::Same => Some(crate::packed::count_sorted(
                &self.keys,
                &other.keys,
                self.span.key_bytes(),
            )),
            Relation::Unequal => {
                if self.key_bytes().max(other.key_bytes()) > 8 {
                    return None;
                }
                let (a, b) = if self.keys().len() <= other.keys().len() {
                    (self, other)
                } else {
                    (other, self)
                };
                let shared = Shared::new(a, b)?;
                let width = a.key_bytes();
                let window = shared.clip(a.codes(), width).chunks_exact(width);
                Some(super::merge::merge_u64_codes(
                    b.codes(),
                    b.key_bytes(),
                    window,
                    false,
                    |key| shared.translate(super::masked::load(key, 0)),
                ))
            }
        }
    }

    /// Compare the fixed prefix once. Only an exact match of the varying
    /// span can make the low fixed suffix relevant to the insertion point.
    pub fn lower_bound_bytes(&self, target: &[u8]) -> usize {
        debug_assert_eq!(target.len(), self.template.len());
        match self.span.cmp_prefix(target, &self.template) {
            Ordering::Less => return 0,
            Ordering::Greater => return self.keys().len(),
            Ordering::Equal => {}
        }
        let mut buffer = [0; MAX_KEY];
        let code = &mut buffer[..self.span.key_bytes()];
        self.span.project(target, code);
        match crate::packed::search_bytes(&self.keys, code) {
            Err(i) => i,
            Ok(i) => {
                i + usize::from(self.span.cmp_suffix(target, &self.template) == Ordering::Greater)
            }
        }
    }

    /// First member at or above a validated endpoint, including the domain end.
    pub fn lower_bound(&self, domain: Domain, end: Count) -> usize {
        if end == domain.length() {
            return self.keys().len();
        }
        self.lower_bound_bytes(&end.key(self.template.len()))
    }

    /// Rebuild one full-width key.
    pub fn restore(&self, projected: &[u8]) -> Vec<u8> {
        let mut key = self.template.clone();
        self.span.deposit(projected, &mut key);
        key
    }

    pub(super) fn restore_into(&self, projected: &[u8], key: &mut [u8]) {
        key.copy_from_slice(&self.template);
        self.span.deposit(projected, key);
    }

    /// Check a key already validated against the original domain.
    pub fn contains(&self, key: &[u8]) -> bool {
        if !self.span.matches_template(key, &self.template) {
            return false;
        }
        let mut buffer = [0; MAX_KEY];
        let target = &mut buffer[..self.span.key_bytes()];
        self.span.project(key, target);
        self.search(target)
    }

    fn search(&self, target: &[u8]) -> bool {
        crate::packed::search_bytes(&self.keys, target).is_ok()
    }

    /// Count members accepted by a predicate over full-width keys.
    pub fn count(&self, mut accept: impl FnMut(&[u8]) -> bool) -> usize {
        let mut buffer = [0; MAX_KEY];
        let key = &mut buffer[..self.template.len()];
        self.keys()
            .filter(|projected| {
                key.copy_from_slice(&self.template);
                self.span.deposit(projected, key);
                accept(key)
            })
            .count()
    }

    /// Write every member of a 32-bit domain in increasing order.
    pub fn integers(&self, out: &mut [u32]) {
        debug_assert_eq!(self.template.len(), 4);
        let template = super::masked::load(&self.template, 0) as u32;
        let shift = self.span.low;
        super::integers::list(&self.keys, self.key_bytes(), out, |code| {
            template | (code << shift)
        });
    }

    /// Count members of a packed list in the same domain. Nothing is allocated.
    pub fn overlap(&self, other: &Packed) -> usize {
        let Span { low, width } = self.span;
        if let Some(codes) = Codes::new(&self.keys, &self.template, low, width) {
            return codes.overlap(other, &self.template);
        }
        let mut keys = self.keys();
        let n = keys.len();
        let Some(first) = keys.next() else {
            return 0;
        };
        let last = keys.next_back().unwrap_or(first);
        // Clip to both end members. An inclusive upper bound needs no
        // successor, which would not fit the key width after the last address.
        let stride = self.template.len();
        let (mut lo, mut hi) = ([0; MAX_KEY], [0; MAX_KEY]);
        for (key, projected) in [(&mut lo, first), (&mut hi, last)] {
            key[..stride].copy_from_slice(&self.template);
            self.span.deposit(projected, &mut key[..stride]);
        }
        let (start, end) = trim_range(other, stride, &lo[..stride], &hi[..stride]);
        let m = end - start;
        if m == 0 {
            return 0;
        }
        let window = slice_chunks(other.keys(stride), start, end);
        // Provisional comparison counts for searching and merging. This
        // choice affects speed only.
        let searches = |few: usize, many: usize| few.saturating_mul(many.ilog2() as usize + 1);
        if searches(m, n) < n + m {
            window.filter(|key| self.contains(key)).count()
        } else if searches(n, m) < n + m {
            self.count(|key| other.contains(key))
        } else {
            self.merge(window)
        }
    }

    // Project each compatible key once and advance through both lists.
    fn merge(&self, window: ChunksExact<'_, u8>) -> usize {
        let mut buffer = [0; MAX_KEY];
        let target = &mut buffer[..self.span.key_bytes()];
        let mut keys = self.keys().peekable();
        // Whole-byte spans need no gather or temporary buffer per probe.
        if self.span.low.is_multiple_of(8) {
            let end = self.template.len() - self.span.low / 8;
            let start = end - self.span.key_bytes();
            // The packed window was clipped to our first and last keys,
            // which share the entire high prefix. Only the suffix can differ.
            if end - start <= 8 {
                let mask = u64::MAX >> (64 - self.span.width);
                return super::merge::merge_u64_codes(
                    &self.keys,
                    end - start,
                    window,
                    false,
                    |key| {
                        if end != key.len() && key[end..] != self.template[end..] {
                            return None;
                        }
                        // Mask away the fixed prefix after loading the
                        // whole low word, avoiding a variable-size copy.
                        Some(super::masked::load(&key[..end], 0) & mask)
                    },
                );
            }
            if self.span.width.is_multiple_of(8) {
                return window
                    .filter(|key| {
                        if key[end..] != self.template[end..] {
                            return false;
                        }
                        let value = &key[start..end];
                        while keys.next_if(|&k| k < value).is_some() {}
                        keys.next_if(|&k| k == value).is_some()
                    })
                    .count();
            }
        }
        window
            .filter(|key| {
                if !self.span.matches_template(key, &self.template) {
                    return false;
                }
                self.span.project(key, target);
                while keys.next_if(|&k| k < &*target).is_some() {}
                keys.next_if(|&k| k == &*target).is_some()
            })
            .count()
    }
}

impl Frame for Projection {
    fn template(&self) -> &[u8] {
        &self.template
    }

    fn masks(&self) -> impl Iterator<Item = u64> + '_ {
        (0..self.template.len().div_ceil(8)).map(|i| self.span.word_mask(i))
    }

    fn code(&self, key: &[u8]) -> u64 {
        let mut word = [0; 8];
        self.span.project(key, &mut word[8 - self.key_bytes()..]);
        u64::from_be_bytes(word)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use num_bigint::BigUint;

    // Compare with integer arithmetic for every span position in short keys
    // and for spans touching byte and word boundaries in wide ones.
    #[test]
    fn spans_match_integer_shifts() {
        for stride in [1, 2, 3, 9, 128] {
            let bits = 8 * stride;
            let x = (0..stride).map(|i| (i * 151 + 0x9d) as u8);
            let x: Vec<u8> = x.collect();
            let n = BigUint::from_bytes_be(&x);
            let edges: Vec<_> = (0..=bits)
                .filter(|&i| bits <= 24 || i < 18 || i > bits - 18 || i % 61 == 0)
                .collect();
            for &low in &edges {
                for &high in edges.iter().filter(|&&high| high > low) {
                    let width = high - low;
                    let span = Span { low, width };
                    let one = BigUint::from(1u8);
                    let middle = (&n >> low) & ((&one << width) - 1u8);
                    let mut out = vec![0xff; span.key_bytes()];
                    span.project(&x, &mut out);
                    assert_eq!(BigUint::from_bytes_be(&out), middle);
                    assert_eq!(out[0] >> ((width - 1) % 8), out[0] >> ((width - 1) % 8) & 1);

                    for i in 0..stride.div_ceil(8) {
                        let mask = ((&one << width) - 1u8) << low;
                        let word = (mask >> (64 * i)) & BigUint::from(u64::MAX);
                        assert_eq!(BigUint::from(span.word_mask(i)), word);
                    }

                    let mut template = x.clone();
                    span.deposit(&out, &mut template);
                    assert_eq!(BigUint::from_bytes_be(&template), &n - (&middle << low));
                    assert!(span.matches_template(&x, &template));
                    for bit in [0, low.saturating_sub(1), low, high - 1, high, bits - 1] {
                        if bit < bits {
                            let mut y = x.clone();
                            y[stride - 1 - bit / 8] ^= 1 << (bit % 8);
                            let inside = (low..high).contains(&bit);
                            assert_eq!(span.matches_template(&y, &template), inside);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn projected_bounds_match_full_keys_across_every_byte_span() {
        for low in 0..8 {
            for width in 1..=8 - low {
                let span = Span { low, width };
                let varying = (u8::MAX >> (8 - width)) << low;
                for template in (0..=u8::MAX).filter(|x| x & varying == 0) {
                    let keys: Vec<_> = (0..=u8::MAX)
                        .filter(|x| x & !varying == template && x % 3 != 1)
                        .collect();
                    let stride = 1;
                    let projection =
                        Projection::new(span, keys.chunks_exact(stride), stride, usize::MAX)
                            .unwrap();
                    for key in 0..=u8::MAX {
                        assert_eq!(
                            projection.lower_bound_bytes(&[key]),
                            keys.partition_point(|&x| x < key)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn projected_bounds_check_whole_prefix_and_suffix_bytes() {
        for low in [16, 19, 60] {
            let fixed = (0xa5u128 << 120) | 0x5a;
            let keys = [0u128, 1, 4, 4095].map(|v| (fixed | (v << low)).to_be_bytes());
            let raw = keys.concat();
            let stride = 16;
            let full = raw.chunks_exact(stride);
            let p = Projection::new(Span::observe(full.clone()), full, stride, usize::MAX).unwrap();
            for key in keys {
                for bit in 0..128 {
                    let target = (u128::from_be_bytes(key) ^ (1 << bit)).to_be_bytes();
                    assert_eq!(
                        p.lower_bound_bytes(&target),
                        keys.partition_point(|x| *x < target)
                    );
                }
            }
        }
    }

    #[test]
    fn observe_uses_the_interior_keys() {
        let stride = size_of::<u16>();
        let span = |keys: &[u16]| {
            let bytes: Vec<_> = keys.iter().flat_map(|k| k.to_be_bytes()).collect();
            Span::observe(bytes.chunks_exact(stride))
        };
        assert_eq!(span(&[]), Span { low: 0, width: 1 });
        assert_eq!(span(&[0xffff]), Span { low: 0, width: 1 });
        assert_eq!(span(&[0x1200, 0x1300]), Span { low: 8, width: 1 });
        // The ends agree on eight low bits. Only the middle key breaks them.
        assert_eq!(span(&[0x1200, 0x1210, 0x1300]), Span { low: 4, width: 5 });
        assert_eq!(span(&[0x1200, 0x1201, 0x1300]), Span { low: 0, width: 9 });
        assert_eq!(span(&[0, 0xffff]), Span { low: 0, width: 16 });
    }
}

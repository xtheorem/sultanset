use crate::{Count, Error, Set};
use num_bigint::BigUint;
use std::ops::Range;

// Binary search sorted hole keys `H` for the smallest `k` where `H[k] > index + k`.
// Because `index < length - |H|`, `index + k < length <= 2^w` for every `k <= |H|`.
fn select_skipping_holes(
    holes: std::slice::ChunksExact<'_, u8>,
    stride: usize,
    index: &Count,
) -> Vec<u8> {
    let mut lo = 0usize;
    let mut hi = holes.len();
    while lo < hi {
        let mid = lo.midpoint(hi);
        let hole = holes.clone().nth(mid).unwrap();
        let probe = Count(&index.0 + mid).key(stride);
        if hole <= probe.as_slice() {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    Count(&index.0 + lo).key(stride)
}

fn select_skipping_sorted_vecs(holes: &[Vec<u8>], stride: usize, index: &Count) -> Vec<u8> {
    let mut lo = 0usize;
    let mut hi = holes.len();
    while lo < hi {
        let mid = lo.midpoint(hi);
        let probe = Count(&index.0 + mid).key(stride);
        if holes[mid].as_slice() <= probe.as_slice() {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    Count(&index.0 + lo).key(stride)
}

impl Set {
    // Each stored key reverses the base answer exactly once.
    pub(crate) fn corrected(&self, mut count: Count, window: Range<Count>) -> Count {
        if !self.keys.is_empty() {
            let keys = self.keys.window(&self.domain, window);
            let n = keys.len();
            let removed = match &self.base {
                None if self.inverted => n,
                None => 0,
                Some(_) => keys.filter(|key| self.base_value(key)).count(),
            };
            count.0 -= removed;
            count.0 += n - removed;
        }
        count
    }

    /// Number of members strictly below `end`. The domain length is valid.
    pub fn rank(&self, end: impl Into<Count>) -> Result<Count, Error> {
        let end = end.into();
        let length = self.domain.length();
        if end > length {
            return Err(Error::InvalidWindow);
        }
        if end.0 == BigUint::ZERO {
            return Ok(0.into());
        }
        if end == length {
            return Ok(self.count.clone());
        }
        let mut n = self
            .base
            .as_ref()
            .map_or(BigUint::ZERO, |d| d.below_fast(self.domain, &end));
        if self.inverted {
            n = &end.0 - n;
        }
        Ok(self.corrected(Count(n), 0.into()..end))
    }

    /// Exact count in a half-open numeric window.
    pub fn range_count<T: Into<Count>>(&self, range: Range<T>) -> Result<Count, Error> {
        let window = self.domain.window(range)?;
        if window.start == window.end {
            return Ok(0.into());
        }
        if window.start.0 == BigUint::ZERO {
            return self.rank(window.end);
        }
        let mut n = self.base.as_ref().map_or(BigUint::ZERO, |d| {
            d.range_base_count(self.domain, &window.start, &window.end)
        });
        if self.inverted {
            n = (&window.end.0 - &window.start.0) - n;
        }
        Ok(self.corrected(Count(n), window))
    }

    /// Zero-based numeric selection. Returns `None` past the last member.
    pub fn select(&self, index: impl Into<Count>) -> Option<Vec<u8>> {
        let mut index = index.into();
        if index >= self.count {
            return None;
        }
        let stride = self.domain.byte_len();
        if self.base.is_none() {
            return if !self.inverted {
                self.keys
                    .keys(stride)
                    .nth(index.try_usize().ok()?)
                    .map(<[u8]>::to_vec)
            } else {
                Some(select_skipping_holes(
                    self.keys.keys(stride),
                    stride,
                    &index,
                ))
            };
        }
        let d = self.base.as_deref().unwrap();
        if let Some(constant) = d.constant() {
            return if !(constant ^ self.inverted) {
                self.keys
                    .keys(stride)
                    .nth(index.try_usize().ok()?)
                    .map(<[u8]>::to_vec)
            } else {
                Some(select_skipping_holes(
                    self.keys.keys(stride),
                    stride,
                    &index,
                ))
            };
        }
        if !d.is_rule() {
            if d.numeric_root().is_some() {
                return Some(d.select_natural(
                    self.domain,
                    self.inverted,
                    &self.keys,
                    |k| self.base_value(k),
                    &index,
                ));
            }
            if d.is_list()
                && let Some(key) = self.select_non_natural_list(d, &index)
            {
                return Some(key);
            }
            return Some(d.select_non_natural(
                self.domain,
                self.inverted,
                &self.keys,
                |k| self.base_value(k),
                &index,
            ));
        }

        // Primitive rules have O(1) prefix formulas; descend in numeric order
        // with O(log |edits|) prefix-sum adjustments when edits are present.
        let mut start = Count::from(0);
        let length = self.domain.length();
        let has_edits = !self.keys.is_empty();
        let edit_keys = self.keys.keys(stride);
        let prefix_deltas = if has_edits {
            let mut prefix = Vec::with_capacity(edit_keys.len() + 1);
            prefix.push(0i64);
            let mut acc = 0i64;
            for key in edit_keys.clone() {
                acc += if self.base_value(key) { -1 } else { 1 };
                prefix.push(acc);
            }
            prefix
        } else {
            Vec::new()
        };
        let mut lo_idx = 0usize;
        let mut hi_idx = edit_keys.len();

        for free in (0..self.domain.width()).rev() {
            let size = BigUint::from(1u8) << free;
            let mid = Count(&start.0 + &size);
            if mid >= length {
                continue;
            }
            let mut n = d.completions(&start.0, free);
            if self.inverted {
                n = size - n;
            }
            let mid_idx = if lo_idx < hi_idx {
                let mid_bytes = mid.key(stride);
                let mut lo = lo_idx;
                let mut hi = hi_idx;
                while lo < hi {
                    let m = lo.midpoint(hi);
                    if edit_keys.clone().nth(m).unwrap() < mid_bytes.as_slice() {
                        lo = m + 1;
                    } else {
                        hi = m;
                    }
                }
                let delta = prefix_deltas[lo] - prefix_deltas[lo_idx];
                if delta > 0 {
                    n += delta as u64;
                } else if delta < 0 {
                    n -= (-delta) as u64;
                }
                lo
            } else {
                lo_idx
            };
            let lower = Count(n);
            if index >= lower {
                index.0 -= lower.0;
                start = mid;
                lo_idx = mid_idx;
            } else {
                hi_idx = mid_idx;
            }
        }
        Some(start.key(stride))
    }

    fn select_non_natural_list(&self, d: &crate::Diagram, index: &Count) -> Option<Vec<u8>> {
        let stride = self.domain.byte_len();
        let mut items = self.list_subset(d, usize::MAX, |_| true).ok()?;
        if !self.inverted {
            let target = index.try_usize().ok()?;
            let (_, nth, _) = items.select_nth_unstable(target);
            Some(std::mem::take(nth))
        } else {
            items.sort_unstable();
            Some(select_skipping_sorted_vecs(&items, stride, index))
        }
    }
}

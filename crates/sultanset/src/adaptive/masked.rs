//! Keys that vary only in some bits, wherever those bits are.
//!
//! Fix the bits outside a mask. Two keys that agree there first differ at a
//! varying bit, so gathering the varying bits in significance order keeps
//! the keys distinct and sorted. The gathered keys are a sorted list or a
//! bitmap. Keys that break the pattern are stored whole in a second sorted
//! list. They differ from the template on a fixed bit, which decides the
//! only place a key can be.
mod bits;
mod mask;
mod order;
use super::coordinates::{Codes, Frame, Relation, Shared, relate};
use super::integers;
use super::merge::merge_u64_codes;
use super::projection::Projection;
use crate::packed::{count_sorted, decode_u24, decode_u40, decode_u48, decode_u56};
#[cfg(test)]
mod coordinate_tests;
#[cfg(test)]
mod tests;

use crate::{Error, Packed};
use bits::{Step, gather, plan, scatter, scatter_u64};
pub(super) use bits::{WORDS, load, store};
pub(super) use mask::Mask;
use std::slice::ChunksExact;

/// Precomputed inline fast path for simple masks. Zero heap allocation and
/// excluded from retained buffer bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FastMask {
    /// Zero varying bits; only the template key is covered.
    Empty,
    /// Single contiguous varying run inside a 4-byte key.
    U32 {
        template: u32,
        shift: u8,
        max_val: u32,
    },
    /// Single contiguous varying run inside an 8-byte key.
    U64 {
        template: u64,
        shift: u8,
        max_val: u64,
    },
    /// Single contiguous run of 1..=64 bits fitting inside an 8-byte window
    /// ending at `byte_end` (`1 <= byte_end <= stride`).
    Window {
        byte_end: u8,
        shift: u8,
        tmpl_word: u64,
        max_val: u64,
    },
    /// Non-contiguous mask inside a key of at most 8 bytes (`steps.len() == 1`).
    SingleWord { tmpl_word: u64, fixed_mask: u64 },
    /// Multi-word non-contiguous mask or >64 varying bits.
    General,
}

impl FastMask {
    fn from_mask(mask: &Mask, template: &[u8], steps: &[Step]) -> Self {
        let stride = template.len();
        let vars = mask.variables();
        if vars == 0 {
            return Self::Empty;
        }
        let varying = mask.varying();
        if vars <= 64 {
            let first_word = varying.iter().position(|&w| w != 0).unwrap();
            let last_word = varying.iter().rposition(|&w| w != 0).unwrap();
            let low = first_word * 64 + varying[first_word].trailing_zeros() as usize;
            let high = last_word * 64 + (63 - varying[last_word].leading_zeros() as usize);
            if high - low + 1 == vars {
                let byte_shift = low % 8;
                if byte_shift + vars <= 64 {
                    if stride == 4 {
                        let tmpl = u32::from_be_bytes([
                            template[0],
                            template[1],
                            template[2],
                            template[3],
                        ]);
                        let max_val = u32::MAX >> (32 - vars);
                        if tmpl & (max_val << low) == 0 {
                            return Self::U32 {
                                template: tmpl,
                                shift: low as u8,
                                max_val,
                            };
                        }
                    } else if stride == 8 {
                        let tmpl = u64::from_be_bytes(template.try_into().unwrap());
                        let max_val = u64::MAX >> (64 - vars);
                        if tmpl & (max_val << low) == 0 {
                            return Self::U64 {
                                template: tmpl,
                                shift: low as u8,
                                max_val,
                            };
                        }
                    } else {
                        let byte_end = stride - low / 8;
                        let tmpl_word = if byte_end >= 8 {
                            u64::from_be_bytes(template[byte_end - 8..byte_end].try_into().unwrap())
                        } else {
                            load(&template[..byte_end], 0)
                        };
                        let max_val = u64::MAX >> (64 - vars);
                        if tmpl_word & (max_val << byte_shift) == 0 {
                            return Self::Window {
                                byte_end: byte_end as u8,
                                shift: byte_shift as u8,
                                tmpl_word,
                                max_val,
                            };
                        }
                    }
                }
            }
        }
        if stride <= 8 && steps.len() == 1 {
            return Self::SingleWord {
                tmpl_word: load(template, 0),
                fixed_mask: !steps[0].mask,
            };
        }
        Self::General
    }
}

pub(super) struct Masked {
    /// Fixed bits at full key width, zero where the mask varies.
    template: Vec<u8>,
    steps: Vec<Step>,
    /// Sorted gathered keys, or a bitmap with the lowest index in the least
    /// significant bit of the first byte.
    core: Vec<u8>,
    /// Keys that differ from the template, sorted at full width.
    exceptions: Vec<u8>,
    /// Members of the core.
    members: usize,
    /// Bytes per gathered key. Zero when nothing varies.
    width: usize,
    dense: bool,
    fast: FastMask,
}

fn reserve<T>(len: usize) -> Result<Vec<T>, Error> {
    let mut out = Vec::new();
    out.try_reserve_exact(len).map_err(|_| Error::Capacity)?;
    Ok(out)
}

impl Masked {
    /// Copy strictly increasing keys using at most `spare` bytes of new
    /// buffers. The mask must come from the same keys. Every key is checked
    /// again here, and a mask that miscounts its exceptions is refused with
    /// [`Error::Capacity`] because one of the lists would outgrow its share.
    pub fn new(
        mask: Mask,
        keys: ChunksExact<'_, u8>,
        stride: usize,
        dense: bool,
        spare: usize,
    ) -> Result<Self, Error> {
        let n = keys.len();
        let needed = mask.bytes(n, stride, dense).ok_or(Error::Capacity)?;
        if needed > spare {
            return Err(Error::Capacity);
        }
        let core = mask.core_bytes(n, dense).ok_or(Error::Capacity)?;
        let width = mask.variables().div_ceil(8);
        let mut out = Self {
            template: reserve(stride)?,
            steps: reserve(plan(mask.varying()).count())?,
            core: reserve(core)?,
            exceptions: reserve(mask.exceptions() * stride)?,
            members: 0,
            width,
            dense,
            fast: FastMask::General,
        };
        // An allocator may return more than requested.
        if out.retained_bytes() > spare {
            return Err(Error::Capacity);
        }
        out.template.resize(stride, 0);
        for i in 0..stride.div_ceil(8) {
            store(&mut out.template, i, mask.template()[i]);
        }
        out.steps.extend(plan(mask.varying()));
        out.fast = FastMask::from_mask(&mask, &out.template, &out.steps);
        out.core.resize(core, 0);
        let (members, exceptions) = (n - mask.exceptions(), mask.exceptions() * stride);
        if width <= 8 {
            for key in keys {
                let Some(code) = out.gather_if_covered_u64(key) else {
                    if out.exceptions.len() == exceptions {
                        return Err(Error::Capacity);
                    }
                    out.exceptions.extend_from_slice(key);
                    continue;
                };
                if out.members == members {
                    return Err(Error::Capacity);
                }
                if dense {
                    // The bitmap was allocated, so the index fits a usize.
                    let index = code as usize;
                    out.core[index >> 3] |= 1 << (index & 7);
                } else if width > 0 {
                    let bytes = code.to_be_bytes();
                    out.core[out.members * width..][..width].copy_from_slice(&bytes[8 - width..]);
                }
                out.members += 1;
            }
        } else {
            for key in keys {
                if !mask.covers(key) {
                    if out.exceptions.len() == exceptions {
                        return Err(Error::Capacity);
                    }
                    out.exceptions.extend_from_slice(key);
                    continue;
                }
                if out.members == members {
                    return Err(Error::Capacity);
                }
                let gathered = gather(&out.steps, key);
                let target = &mut out.core[out.members * width..][..width];
                for (i, &word) in gathered[..width.div_ceil(8)].iter().enumerate() {
                    store(target, i, word);
                }
                out.members += 1;
            }
        }
        if dense {
            debug_assert_eq!(
                out.members,
                out.core
                    .iter()
                    .map(|x| x.count_ones() as usize)
                    .sum::<usize>()
            );
        }
        Ok(out)
    }

    /// Bytes held by all buffers, counted by capacity.
    pub fn retained_bytes(&self) -> usize {
        self.template.capacity()
            + self.steps.capacity() * size_of::<Step>()
            + self.core.capacity()
            + self.exceptions.capacity()
    }

    fn total_len(&self) -> usize {
        self.members + self.exceptions.len() / self.template.len()
    }

    /// Check a key already validated against the original domain.
    #[inline]
    pub fn contains(&self, key: &[u8]) -> bool {
        if self.width <= 8 {
            let Some(code) = self.gather_if_covered_u64(key) else {
                return !self.exceptions.is_empty() && search(&self.exceptions, key);
            };
            if self.dense {
                let index = code as usize;
                return (self.core[index >> 3] >> (index & 7)) & 1 == 1;
            }
            if self.width == 0 {
                return self.members > 0;
            }
            return search_u64(&self.core, self.width, code);
        }
        if !self.covers(key) {
            return !self.exceptions.is_empty() && search(&self.exceptions, key);
        }
        let gathered = gather(&self.steps, key);
        let mut buffer = [0; WORDS * 8];
        let target = &mut buffer[..self.width];
        for (i, &word) in gathered[..self.width.div_ceil(8)].iter().enumerate() {
            store(target, i, word);
        }
        search(&self.core, target)
    }

    /// Check whether a validated key is in `self.core` (ignoring `self.exceptions`).
    #[inline]
    fn contains_core(&self, key: &[u8]) -> bool {
        if self.members == 0 {
            return false;
        }
        if self.width <= 8 {
            let Some(code) = self.gather_if_covered_u64(key) else {
                return false;
            };
            if self.dense {
                let index = code as usize;
                return (self.core[index >> 3] >> (index & 7)) & 1 == 1;
            }
            if self.width == 0 {
                return true;
            }
            return search_u64(&self.core, self.width, code);
        }
        if !self.covers(key) {
            return false;
        }
        let gathered = gather(&self.steps, key);
        let mut buffer = [0; WORDS * 8];
        let target = &mut buffer[..self.width];
        for (i, &word) in gathered[..self.width.div_ceil(8)].iter().enumerate() {
            store(target, i, word);
        }
        search(&self.core, target)
    }

    /// Whether a key has the template value on every fixed bit.
    #[inline]
    fn covers(&self, key: &[u8]) -> bool {
        let nwords = key.len().div_ceil(8);
        let mut s = 0usize;
        for i in 0..nwords {
            let w = load(key, i);
            let t = load(&self.template, i);
            if let Some(step) = self.steps.get(s)
                && usize::from(step.word) == i
            {
                if (w ^ t) & !step.mask != 0 {
                    return false;
                }
                s += 1;
            } else if w != t {
                return false;
            }
        }
        true
    }

    /// Check fixed bits and gather up to 64 varying bits in one pass.
    #[inline]
    fn gather_if_covered_u64(&self, key: &[u8]) -> Option<u64> {
        match self.fast {
            FastMask::Empty => (key == self.template.as_slice()).then_some(0),
            FastMask::U32 {
                template,
                shift,
                max_val,
            } => {
                let k = u32::from_be_bytes([key[0], key[1], key[2], key[3]]);
                let idx = (k ^ template).rotate_right(u32::from(shift));
                (idx <= max_val).then_some(u64::from(idx))
            }
            FastMask::U64 {
                template,
                shift,
                max_val,
            } => {
                let k = u64::from_be_bytes(key.try_into().unwrap());
                let idx = (k ^ template).rotate_right(u32::from(shift));
                (idx <= max_val).then_some(idx)
            }
            FastMask::Window {
                byte_end,
                shift,
                tmpl_word,
                max_val,
            } => {
                let end = usize::from(byte_end);
                let start = end.saturating_sub(8);
                if key[..start] != self.template[..start] || key[end..] != self.template[end..] {
                    return None;
                }
                let w = if end >= 8 {
                    u64::from_be_bytes(key[start..end].try_into().unwrap())
                } else {
                    load(&key[..end], 0)
                };
                let idx = (w ^ tmpl_word).rotate_right(u32::from(shift));
                (idx <= max_val).then_some(idx)
            }
            FastMask::SingleWord {
                tmpl_word,
                fixed_mask,
            } => {
                let w = load(key, 0);
                if (w ^ tmpl_word) & fixed_mask != 0 {
                    return None;
                }
                Some(self.steps[0].gather(w))
            }
            FastMask::General => self.covers_and_gather_u64(key),
        }
    }

    #[inline]
    fn covers_and_gather_u64(&self, key: &[u8]) -> Option<u64> {
        let (key_words, key_rem) = key.as_chunks::<8>();
        if key_rem.is_empty() {
            let (tmpl_words, _) = self.template.as_chunks::<8>();
            let nw = key_words.len();
            if self.steps.len() == nw {
                let mut bad = 0u64;
                let mut out = 0u64;
                for (step, (&kw, &tw)) in self
                    .steps
                    .iter()
                    .zip(key_words.iter().rev().zip(tmpl_words.iter().rev()))
                {
                    let w = u64::from_be_bytes(kw);
                    let t = u64::from_be_bytes(tw);
                    bad |= (w ^ t) & !step.mask;
                    out |= step.gather(w) << step.at;
                }
                return (bad == 0).then_some(out);
            }
            let mut s = 0usize;
            let mut out = 0u64;
            for i in 0..nw {
                let idx = nw - 1 - i;
                let w = u64::from_be_bytes(key_words[idx]);
                let t = u64::from_be_bytes(tmpl_words[idx]);
                if let Some(step) = self.steps.get(s)
                    && usize::from(step.word) == i
                {
                    if (w ^ t) & !step.mask != 0 {
                        return None;
                    }
                    out |= step.gather(w) << step.at;
                    s += 1;
                } else if w != t {
                    return None;
                }
            }
            return Some(out);
        }
        let nwords = key.len().div_ceil(8);
        let mut s = 0usize;
        let mut out = 0u64;
        for i in 0..nwords {
            let w = load(key, i);
            let t = load(&self.template, i);
            if let Some(step) = self.steps.get(s)
                && usize::from(step.word) == i
            {
                if (w ^ t) & !step.mask != 0 {
                    return None;
                }
                out |= step.gather(w) << step.at;
                s += 1;
            } else if w != t {
                return None;
            }
        }
        Some(out)
    }

    /// Visit full-width members in increasing order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = Vec<u8>> + '_ {
        let mut keys = self.keys();
        (0..self.total_len()).map(move |_| keys.next().expect("exact masked population"))
    }

    /// Work to enumerate all members, allowing for empty bitmap words.
    pub fn scan_cost(&self) -> usize {
        self.total_len().saturating_add(if self.dense {
            self.core.len().div_ceil(8)
        } else {
            0
        })
    }

    /// Count members accepted by a predicate. It sees every full-width member
    /// once, in increasing order. Nothing is allocated.
    pub fn count(&self, mut accept: impl FnMut(&[u8]) -> bool) -> usize {
        let (mut keys, mut hits) = (self.keys(), 0);
        while let Some(key) = keys.next_key() {
            hits += usize::from(accept(key));
        }
        hits
    }

    /// Write every member of a 32-bit domain in increasing order.
    pub fn integers(&self, out: &mut [u32]) {
        debug_assert_eq!(self.template.len(), 4);
        let template = load(&self.template, 0) as u32;
        // A key of one word has at most one step.
        let step = self.steps.first();
        let core = &mut out[..self.members];
        if self.dense {
            let mask = step.map_or(0, |step| step.mask as u32);
            integers::bitmap(&self.core, mask, template, core);
        } else if let Some(step) = step {
            if let Some(shift) = step.contiguous() {
                integers::list(&self.core, self.width, core, |code| {
                    template | (code << shift)
                });
            } else {
                let scatter = step.scatter32();
                integers::list(&self.core, self.width, core, |code| {
                    template | scatter(code)
                });
            }
        } else {
            core.fill(template);
        }
        if !self.exceptions.is_empty() {
            integers::insert(&self.exceptions, out);
        }
    }

    /// Count common members without rebuilding core keys, or decline.
    ///
    /// Conflicting fixed bits rule out a core/core hit. Equal coordinates
    /// allow direct AND/popcount, bitmap probing, or narrow list merging. Two
    /// bitmaps with different masks can share an aligned block, or every
    /// other bit of one block. A caller must probe when this returns `None`.
    pub fn shortcut(&self, other: &Self) -> Option<usize> {
        let stride = self.template.len();
        let relation = if stride <= 8 {
            let x = self.steps.first().map_or(0, |s| s.mask);
            let y = other.steps.first().map_or(0, |s| s.mask);
            let t0 = load(&self.template, 0);
            let t1 = load(&other.template, 0);
            if (t0 ^ t1) & !(x | y) != 0 {
                Relation::Disjoint
            } else if x == y {
                Relation::Same
            } else {
                Relation::Unequal
            }
        } else {
            relate(self, other)
        };
        // Even with disjoint cores, exceptions can still match. Avoid
        // walking a long exception list for a much smaller other operand.
        if relation != Relation::Same && self.exceptions_dominate(other) {
            return None;
        }
        let mut cores = 0;
        if relation != Relation::Disjoint && self.members > 0 && other.members > 0 {
            cores = if relation == Relation::Same {
                self.count_same(other)
            } else if self.dense && other.dense {
                self.count_unequal_dense(other)?
            } else {
                // When one side is a dense bitmap and the other is a list with
                // comparable or smaller size, probing the bitmap is O(1) per key
                // and avoids scattering the bitmap to binary search the list.
                if self.dense
                    && !other.dense
                    && other.total_len() <= self.total_len().saturating_mul(8)
                {
                    return Some(other.count(|key| self.contains(key)));
                }
                if other.dense
                    && !self.dense
                    && self.total_len() <= other.total_len().saturating_mul(8)
                {
                    return Some(self.count(|key| other.contains(key)));
                }
                return None;
            };
        }

        if relation == Relation::Same {
            // Equal masks and compatible templates share the exact same
            // covered set, so exceptions can only match exceptions.
            let exc = if self.exceptions.is_empty() || other.exceptions.is_empty() {
                0
            } else {
                count_sorted(&self.exceptions, &other.exceptions, stride)
            };
            return Some(cores + exc);
        }

        // A's exceptions against all of B includes exception/exception.
        // Only B's exceptions against A's core remain.
        let a = if self.exceptions.is_empty() {
            0
        } else {
            self.exceptions
                .chunks_exact(stride)
                .filter(|key| other.contains(key))
                .count()
        };
        let b = if other.exceptions.is_empty() {
            0
        } else {
            other
                .exceptions
                .chunks_exact(stride)
                .filter(|key| self.contains_core(key))
                .count()
        };
        Some(cores + a + b)
    }

    /// Count two compatible, non-disjoint dense bitmaps with unequal masks.
    /// Handles aligned sub-blocks and single-bit alternating even/odd layouts
    /// without repeated frame scans on single-word domains.
    fn count_unequal_dense(&self, other: &Self) -> Option<usize> {
        let shared = if self.template.len() <= 8 {
            let a = self.steps.first();
            let b = other.steps.first();
            let both = a.map_or(0, |s| s.mask) & b.map_or(0, |s| s.mask);
            Shared::from_codes(
                a.map_or(0, |s| s.gather(both)),
                b.map_or(0, |s| s.gather(both)),
                a.map_or(0, |s| s.gather(load(&other.template, 0))),
                b.map_or(0, |s| s.gather(load(&self.template, 0))),
            )?
        } else {
            Shared::new(self, other)?
        };
        if let Some((left, right)) = shared.block() {
            Some(and_popcount(&self.core[left], &other.core[right]))
        } else {
            shared.alternating_count(&self.core, &other.core)
        }
    }

    /// Count nonempty cores that share a template and mask.
    fn count_same(&self, other: &Self) -> usize {
        if self.dense && other.dense {
            // Enumerating even the sparser operand must still read its
            // whole bitmap. Count directly in shared coordinates.
            return and_popcount(&self.core, &other.core);
        }
        if self.width == 0 {
            return 1;
        }
        match (self.dense, other.dense) {
            (true, _) => count_list_in_bitmap(&self.core, &other.core, self.width, Some),
            (_, true) => count_list_in_bitmap(&other.core, &self.core, self.width, Some),
            _ => count_sorted(&self.core, &other.core, self.width),
        }
    }

    /// Whether checking both exception lists takes more probes than visiting
    /// the cheaper operand, which a caller does when a shortcut declines.
    fn exceptions_dominate(&self, other: &Self) -> bool {
        let exceptions = (self.exceptions.len() + other.exceptions.len()) / self.template.len();
        exceptions > self.scan_cost().min(other.scan_cost())
    }

    /// Count members shared with a projected list without rebuilding the keys
    /// that meet the core, or decline. The projected list has no exceptions.
    pub fn overlap_projected(&self, other: &Projection) -> Option<usize> {
        let n = other.keys().len();
        let relation = relate(self, other);
        let core = if relation == Relation::Disjoint || self.members == 0 || n == 0 {
            0
        } else if self.dense {
            self.probe_projected(other, relation)?
        } else if relation == Relation::Same {
            count_sorted(&self.core, other.codes(), self.width)
        } else {
            return None;
        };
        // Stored exceptions never follow the core pattern, so no key counts
        // twice. Walk the shorter side.
        let stride = self.template.len();
        let exceptions = if self.exceptions.len() / stride <= n {
            self.exceptions
                .chunks_exact(stride)
                .filter(|key| other.contains(key))
                .count()
        } else {
            other.count(|key| search(&self.exceptions, key))
        };
        Some(core + exceptions)
    }

    /// Test projected codes against the bitmap. Decline if the coordinates do
    /// not line up, or if visiting the few members of the bitmap is cheaper.
    fn probe_projected(&self, other: &Projection, relation: Relation) -> Option<usize> {
        let (mut codes, width) = (other.codes(), other.key_bytes());
        let shared = if relation == Relation::Same {
            None
        } else if width <= 8 {
            Some(Shared::new(other, self)?)
        } else {
            return None;
        };
        if let Some(shared) = shared {
            codes = shared.clip(codes, width);
        }
        // Provisional, speed only. Bitmap words are cheap to skip, but each
        // member found there costs a rebuilt key and a search.
        let words = self.core.len().div_ceil(8);
        if codes.len() / width > self.total_len().saturating_mul(8).saturating_add(words) {
            return None;
        }
        Some(match shared {
            None => count_list_in_bitmap(&self.core, codes, width, Some),
            Some(shared) => {
                count_list_in_bitmap(&self.core, codes, width, |code| shared.translate(code))
            }
        })
    }

    /// Count members shared with a sorted packed key list in the same domain.
    /// Zero allocation; caller handles inversion of `other`.
    pub fn overlap_packed(&self, other: &Packed) -> usize {
        if other.is_empty() || (self.members == 0 && self.exceptions.is_empty()) {
            return 0;
        }
        let exc = if self.exceptions.is_empty() {
            0
        } else {
            self.overlap_packed_exceptions(other)
        };
        let core = if self.members == 0 {
            0
        } else {
            self.overlap_packed_core(other)
        };
        core + exc
    }

    fn overlap_packed_exceptions(&self, other: &Packed) -> usize {
        let stride = self.template.len();
        let e = self.exceptions.len() / stride;
        let first = &self.exceptions[..stride];
        let last = &self.exceptions[self.exceptions.len() - stride..];
        let (lo, hi) = trim_range(other, stride, first, last);
        let w_len = hi - lo;
        if w_len == 0 {
            return 0;
        }
        if e.saturating_mul(8) < w_len {
            return self
                .exceptions
                .chunks_exact(stride)
                .filter(|key| other.contains(key))
                .count();
        }
        let window = slice_chunks(other.keys(stride), lo, hi);
        if w_len.saturating_mul(8) < e {
            return window.filter(|key| search(&self.exceptions, key)).count();
        }
        merge_bytes_with_chunks(&self.exceptions, window, stride)
    }

    fn overlap_packed_core(&self, other: &Packed) -> usize {
        let stride = self.template.len();
        if self.width == 0 {
            return usize::from(other.contains(&self.template));
        }
        if let Some(codes) = self.ordered() {
            return codes.overlap(other, &self.template);
        }

        // Compute tight [lo_key, hi_key] bounds for self.core without allocating.
        let mut lo_buf = [0u8; WORDS * 8];
        let mut hi_buf = [0u8; WORDS * 8];
        let (lo_key, hi_key): (&[u8], &[u8]) = if self.dense {
            let hi_slice = &mut hi_buf[..stride];
            hi_slice.copy_from_slice(&self.template);
            for step in &self.steps {
                let w = usize::from(step.word);
                store(hi_slice, w, load(hi_slice, w) | step.mask);
            }
            (self.template.as_slice(), hi_slice)
        } else {
            let lo_slice = &mut lo_buf[..stride];
            let hi_slice = &mut hi_buf[..stride];
            self.scatter_list_member(0, lo_slice);
            self.scatter_list_member(self.members - 1, hi_slice);
            (lo_slice, hi_slice)
        };

        let (lo, hi) = trim_range(other, stride, lo_key, hi_key);
        let w_len = hi - lo;
        if w_len == 0 {
            return 0;
        }

        if self.dense {
            if self.members.saturating_mul(16) < w_len && self.core.len() / 8 < w_len {
                return self.probe_core_into_packed(other);
            }
            return self.overlap_packed_dense(other, lo, hi);
        }

        let search_cost = self
            .members
            .saturating_mul(w_len.ilog2() as usize + 1)
            .saturating_mul(2);
        if search_cost < w_len {
            return self.probe_core_into_packed(other);
        }
        self.overlap_packed_list(other, lo, hi)
    }

    /// Listed codes of one contiguous run, as words of their full keys.
    fn ordered(&self) -> Option<Codes<'_>> {
        let stride = self.template.len();
        let (low, max) = match self.fast {
            _ if self.dense => return None,
            FastMask::U32 { shift, max_val, .. } => (usize::from(shift), max_val.into()),
            FastMask::U64 { shift, max_val, .. } => (usize::from(shift), max_val),
            FastMask::Window {
                byte_end,
                shift,
                max_val,
                ..
            } => (
                8 * (stride - usize::from(byte_end)) + usize::from(shift),
                max_val,
            ),
            _ => return None,
        };
        Codes::new(&self.core, &self.template, low, max.count_ones() as usize)
    }

    fn scatter_list_member(&self, index: usize, out: &mut [u8]) {
        out.copy_from_slice(&self.template);
        let raw = &self.core[index * self.width..][..self.width];
        if self.width <= 8 {
            let code = load(raw, 0);
            self.scatter_u64_into(code, out);
        } else {
            let mut gathered = [0u64; WORDS];
            for (i, word) in gathered[..self.width.div_ceil(8)].iter_mut().enumerate() {
                *word = load(raw, i);
            }
            scatter(&self.steps, &gathered, &self.template, out);
        }
    }

    #[inline]
    fn scatter_u64_into(&self, code: u64, key: &mut [u8]) {
        match self.fast {
            FastMask::Empty => {}
            FastMask::U32 {
                template, shift, ..
            } => {
                let value = template | ((code as u32) << shift);
                key[..4].copy_from_slice(&value.to_be_bytes());
            }
            FastMask::U64 {
                template, shift, ..
            } => {
                let value = template | (code << shift);
                key[..8].copy_from_slice(&value.to_be_bytes());
            }
            FastMask::Window {
                byte_end,
                shift,
                tmpl_word,
                ..
            } => {
                let end = usize::from(byte_end);
                let value = tmpl_word | (code << shift);
                if end >= 8 {
                    key[end - 8..end].copy_from_slice(&value.to_be_bytes());
                } else {
                    store(&mut key[..end], 0, value);
                }
            }
            FastMask::SingleWord { .. } | FastMask::General => {
                scatter_u64(&self.steps, code, &self.template, key);
            }
        }
    }

    fn probe_core_into_packed(&self, other: &Packed) -> usize {
        let stride = self.template.len();
        let mut key = [0u8; WORDS * 8];
        key[..stride].copy_from_slice(&self.template);
        let mut hits = 0usize;
        if self.dense {
            let mut next = 0usize;
            while let Some(rest) = self.core.get(next * 8..).filter(|r| !r.is_empty()) {
                let mut bits = load_le_u64_partial(rest);
                let base = (next as u64) * 64;
                next += 1;
                while bits != 0 {
                    let code = base + u64::from(bits.trailing_zeros());
                    bits &= bits - 1;
                    self.scatter_u64_into(code, &mut key[..stride]);
                    hits += usize::from(other.contains(&key[..stride]));
                }
            }
        } else if self.width <= 8 {
            for raw in self.core.chunks_exact(self.width) {
                self.scatter_u64_into(load(raw, 0), &mut key[..stride]);
                hits += usize::from(other.contains(&key[..stride]));
            }
        } else {
            let mut gathered = [0u64; WORDS];
            for raw in self.core.chunks_exact(self.width) {
                for (i, word) in gathered[..self.width.div_ceil(8)].iter_mut().enumerate() {
                    *word = load(raw, i);
                }
                scatter(&self.steps, &gathered, &self.template, &mut key[..stride]);
                hits += usize::from(other.contains(&key[..stride]));
            }
        }
        hits
    }

    fn overlap_packed_dense(&self, other: &Packed, lo: usize, hi: usize) -> usize {
        let core = self.core.as_slice();
        let stride = self.template.len();
        match self.fast {
            FastMask::Empty => usize::from(other.contains(&self.template)),
            FastMask::U32 {
                template,
                shift,
                max_val,
            } => {
                assert!(core.len() > (max_val as usize >> 3));
                let window = slice_chunks(other.keys(4), lo, hi);
                let mut hits = 0usize;
                if shift == 0 {
                    // Every key in the trimmed window [template, template | max_val] is covered.
                    for chunk in window {
                        let k = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                        let idx = ((k ^ template) & max_val) as usize;
                        hits += usize::from((core[idx >> 3] >> (idx & 7)) & 1 != 0);
                    }
                } else {
                    let shift = u32::from(shift);
                    for chunk in window {
                        let k = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                        let idx = (k ^ template).rotate_right(shift);
                        if idx <= max_val {
                            let idx = idx as usize;
                            hits += usize::from((core[idx >> 3] >> (idx & 7)) & 1 != 0);
                        }
                    }
                }
                hits
            }
            FastMask::U64 {
                template,
                shift,
                max_val,
            } => {
                assert!(core.len() > (max_val as usize >> 3));
                let window = slice_chunks(other.keys(8), lo, hi);
                let mut hits = 0usize;
                if shift == 0 {
                    for chunk in window {
                        let k = u64::from_be_bytes(chunk.try_into().unwrap());
                        let idx = ((k ^ template) & max_val) as usize;
                        hits += usize::from((core[idx >> 3] >> (idx & 7)) & 1 != 0);
                    }
                } else {
                    let shift = u32::from(shift);
                    for chunk in window {
                        let k = u64::from_be_bytes(chunk.try_into().unwrap());
                        let idx = (k ^ template).rotate_right(shift);
                        if idx <= max_val {
                            let idx = idx as usize;
                            hits += usize::from((core[idx >> 3] >> (idx & 7)) & 1 != 0);
                        }
                    }
                }
                hits
            }
            FastMask::Window {
                byte_end,
                shift,
                tmpl_word,
                max_val,
            } => {
                assert!(core.len() > (max_val as usize >> 3));
                let window = slice_chunks(other.keys(stride), lo, hi);
                let end = usize::from(byte_end);
                let mut hits = 0usize;
                if end == stride && shift == 0 {
                    // Every key in the trimmed window [template, template | max_val] is covered.
                    if stride >= 8 {
                        let start = stride - 8;
                        for chunk in window {
                            let w = u64::from_be_bytes(chunk[start..].try_into().unwrap());
                            let idx = ((w ^ tmpl_word) & max_val) as usize;
                            hits += usize::from((core[idx >> 3] >> (idx & 7)) & 1 != 0);
                        }
                    } else {
                        for chunk in window {
                            let w = load(chunk, 0);
                            let idx = ((w ^ tmpl_word) & max_val) as usize;
                            hits += usize::from((core[idx >> 3] >> (idx & 7)) & 1 != 0);
                        }
                    }
                } else if end == stride && stride >= 8 {
                    // Clipping proves the high prefix. With no whole suffix
                    // bytes, only the low fixed bits can reject this key.
                    let fixed = (1u64 << shift) - 1;
                    for chunk in window {
                        let w = u64::from_be_bytes(chunk[stride - 8..].try_into().unwrap());
                        let diff = w ^ tmpl_word;
                        let idx = ((diff >> shift) & max_val) as usize;
                        hits += usize::from(
                            (diff & fixed == 0) & (core[idx >> 3] >> (idx & 7) & 1 != 0),
                        );
                    }
                } else if end >= 8 {
                    // Prefix bytes `..end - 8` are strictly above the highest varying bit,
                    // so the trimmed window already matches `self.template[..end - 8]`.
                    let start = end - 8;
                    let suffix = &self.template[end..];
                    let shift = u32::from(shift);
                    for chunk in window {
                        if &chunk[end..] != suffix {
                            continue;
                        }
                        let w = u64::from_be_bytes(chunk[start..end].try_into().unwrap());
                        let idx = (w ^ tmpl_word).rotate_right(shift);
                        if idx <= max_val {
                            let idx = idx as usize;
                            hits += usize::from((core[idx >> 3] >> (idx & 7)) & 1 != 0);
                        }
                    }
                } else {
                    let suffix = &self.template[end..];
                    let shift = u32::from(shift);
                    for chunk in window {
                        if &chunk[end..] != suffix {
                            continue;
                        }
                        let w = load(&chunk[..end], 0);
                        let idx = (w ^ tmpl_word).rotate_right(shift);
                        if idx <= max_val {
                            let idx = idx as usize;
                            hits += usize::from((core[idx >> 3] >> (idx & 7)) & 1 != 0);
                        }
                    }
                }
                hits
            }
            FastMask::SingleWord {
                tmpl_word,
                fixed_mask,
            } => {
                let step = &self.steps[0];
                let mut hits = 0usize;
                if stride == 4 {
                    let tmpl = tmpl_word as u32;
                    let fixed = fixed_mask as u32;
                    for chunk in slice_chunks(other.keys(4), lo, hi) {
                        let w = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                        if (w ^ tmpl) & fixed == 0 {
                            let idx = step.gather(u64::from(w)) as usize;
                            hits += usize::from((core[idx >> 3] >> (idx & 7)) & 1 != 0);
                        }
                    }
                } else if stride == 8 {
                    for chunk in slice_chunks(other.keys(8), lo, hi) {
                        let w = u64::from_be_bytes(chunk.try_into().unwrap());
                        if (w ^ tmpl_word) & fixed_mask == 0 {
                            let idx = step.gather(w) as usize;
                            hits += usize::from((core[idx >> 3] >> (idx & 7)) & 1 != 0);
                        }
                    }
                } else {
                    for chunk in slice_chunks(other.keys(stride), lo, hi) {
                        let w = load(chunk, 0);
                        if (w ^ tmpl_word) & fixed_mask == 0 {
                            let idx = step.gather(w) as usize;
                            hits += usize::from((core[idx >> 3] >> (idx & 7)) & 1 != 0);
                        }
                    }
                }
                hits
            }
            FastMask::General => {
                let mut hits = 0usize;
                for chunk in slice_chunks(other.keys(stride), lo, hi) {
                    if let Some(idx) = self.covers_and_gather_u64(chunk) {
                        let idx = idx as usize;
                        hits += usize::from((core[idx >> 3] >> (idx & 7)) & 1 != 0);
                    }
                }
                hits
            }
        }
    }

    fn overlap_packed_list(&self, other: &Packed, lo: usize, hi: usize) -> usize {
        let stride = self.template.len();
        let w_len = hi - lo;
        let gallop = self.members >= w_len.saturating_mul(4);
        if self.width <= 8 {
            return match self.fast {
                FastMask::Empty => usize::from(other.contains(&self.template)),
                FastMask::Window {
                    byte_end,
                    shift,
                    tmpl_word,
                    max_val,
                } => {
                    let window = slice_chunks(other.keys(stride), lo, hi);
                    let end = usize::from(byte_end);
                    let suffix = &self.template[end..];
                    if end >= 8 {
                        let start = end - 8;
                        let shift = u32::from(shift);
                        merge_u64_codes(&self.core, self.width, window, gallop, |chunk| {
                            if &chunk[end..] != suffix {
                                return None;
                            }
                            let w = u64::from_be_bytes(chunk[start..end].try_into().unwrap());
                            let idx = (w ^ tmpl_word).rotate_right(shift);
                            (idx <= max_val).then_some(idx)
                        })
                    } else {
                        let shift = u32::from(shift);
                        merge_u64_codes(&self.core, self.width, window, gallop, |chunk| {
                            if &chunk[end..] != suffix {
                                return None;
                            }
                            let w = load(&chunk[..end], 0);
                            let idx = (w ^ tmpl_word).rotate_right(shift);
                            (idx <= max_val).then_some(idx)
                        })
                    }
                }
                FastMask::SingleWord {
                    tmpl_word,
                    fixed_mask,
                } => {
                    let step = &self.steps[0];
                    if stride == 4 {
                        let tmpl = tmpl_word as u32;
                        let fixed = fixed_mask as u32;
                        merge_u64_codes(
                            &self.core,
                            self.width,
                            slice_chunks(other.keys(4), lo, hi),
                            gallop,
                            |chunk| {
                                let w =
                                    u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                                ((w ^ tmpl) & fixed == 0).then(|| step.gather(u64::from(w)))
                            },
                        )
                    } else if stride == 8 {
                        merge_u64_codes(
                            &self.core,
                            self.width,
                            slice_chunks(other.keys(8), lo, hi),
                            gallop,
                            |chunk| {
                                let w = u64::from_be_bytes(chunk.try_into().unwrap());
                                ((w ^ tmpl_word) & fixed_mask == 0).then(|| step.gather(w))
                            },
                        )
                    } else {
                        merge_u64_codes(
                            &self.core,
                            self.width,
                            slice_chunks(other.keys(stride), lo, hi),
                            gallop,
                            |chunk| {
                                let w = load(chunk, 0);
                                ((w ^ tmpl_word) & fixed_mask == 0).then(|| step.gather(w))
                            },
                        )
                    }
                }
                // Runs in the last eight bytes compared whole words above.
                _ => merge_u64_codes(
                    &self.core,
                    self.width,
                    slice_chunks(other.keys(stride), lo, hi),
                    gallop,
                    |chunk| self.gather_if_covered_u64(chunk),
                ),
            };
        }

        // > 64 varying bits: gather into a stack buffer and merge/gallop in `self.core`.
        let window = slice_chunks(other.keys(stride), lo, hi);
        let width = self.width;
        let words = width.div_ceil(8);
        let n = self.members;
        let mut buf = [0u8; WORDS * 8];
        let mut i = 0usize;
        let mut hits = 0usize;
        for chunk in window {
            if !self.covers(chunk) {
                continue;
            }
            let gathered = gather(&self.steps, chunk);
            let target = &mut buf[..width];
            for (w, &word) in gathered[..words].iter().enumerate() {
                store(target, w, word);
            }
            if gallop {
                let start = i;
                let mut step = 1usize;
                let mut hi_idx = n;
                while step <= n - start {
                    let probe = start + step - 1;
                    if self.core[probe * width..][..width] >= *target {
                        hi_idx = probe;
                        break;
                    }
                    i = probe + 1;
                    step *= 2;
                }
                while i < hi_idx {
                    let mid = i.midpoint(hi_idx);
                    if self.core[mid * width..][..width] < *target {
                        i = mid + 1;
                    } else {
                        hi_idx = mid;
                    }
                }
            } else {
                while i < n && self.core[i * width..][..width] < *target {
                    i += 1;
                }
            }
            if i == n {
                break;
            }
            if self.core[i * width..][..width] == *target {
                hits += 1;
                i += 1;
                if i == n {
                    break;
                }
            }
        }
        hits
    }

    pub(super) fn keys(&self) -> Keys<'_> {
        let mut key = [0; WORDS * 8];
        key[..self.template.len()].copy_from_slice(&self.template);
        Keys {
            set: self,
            key,
            ready: false,
            next: 0,
            bits: 0,
            exceptions: &self.exceptions,
        }
    }
}

impl Frame for Masked {
    fn template(&self) -> &[u8] {
        &self.template
    }

    fn masks(&self) -> impl Iterator<Item = u64> + '_ {
        let mut steps = self.steps.iter().peekable();
        (0..self.template.len().div_ceil(8)).map(move |i| {
            let step = steps.next_if(|step| usize::from(step.word) == i);
            step.map_or(0, |step| step.mask)
        })
    }

    fn code(&self, key: &[u8]) -> u64 {
        debug_assert!(self.width <= 8);
        let steps = self.steps.iter();
        steps.fold(0, |code, step| {
            code | step.gather(load(key, step.word.into())) << step.at
        })
    }
}

#[inline]
pub(super) fn load_le_u64_partial(rest: &[u8]) -> u64 {
    if let Some(chunk) = rest.first_chunk::<8>() {
        return u64::from_le_bytes(*chunk);
    }
    let mut word = [0u8; 8];
    word[..rest.len()].copy_from_slice(rest);
    u64::from_le_bytes(word)
}

/// Wordwise AND + popcount over equal-coordinate bitmaps with tails.
#[inline]
fn and_popcount(left: &[u8], right: &[u8]) -> usize {
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    if left.len().min(right.len()) >= 64 {
        return crate::prepared32::x86::count_bytes_and::<true, true>(left, right);
    }
    crate::prepared32::count_bytes_and_portable(left, right)
}

/// Binary search in a sorted list of keys as long as the nonempty target.
#[inline]
fn search(list: &[u8], target: &[u8]) -> bool {
    crate::packed::search_bytes(list, target).is_ok()
}

/// Binary search in a sorted list of `width`-byte big-endian codes (`1..=8`).
#[inline]
fn search_u64(list: &[u8], width: usize, target: u64) -> bool {
    match width {
        1 => list.binary_search(&(target as u8)).is_ok(),
        2 => list
            .as_chunks::<2>()
            .0
            .binary_search_by_key(&(target as u16), |&c| u16::from_be_bytes(c))
            .is_ok(),
        3 => list
            .as_chunks::<3>()
            .0
            .binary_search_by_key(&(target as u32), |&c| decode_u24(c))
            .is_ok(),
        4 => list
            .as_chunks::<4>()
            .0
            .binary_search_by_key(&(target as u32), |&c| u32::from_be_bytes(c))
            .is_ok(),
        5 => list
            .as_chunks::<5>()
            .0
            .binary_search_by_key(&target, |&c| decode_u40(c))
            .is_ok(),
        6 => list
            .as_chunks::<6>()
            .0
            .binary_search_by_key(&target, |&c| decode_u48(c))
            .is_ok(),
        7 => list
            .as_chunks::<7>()
            .0
            .binary_search_by_key(&target, |&c| decode_u56(c))
            .is_ok(),
        8 => list
            .as_chunks::<8>()
            .0
            .binary_search_by_key(&target, |&c| u64::from_be_bytes(c))
            .is_ok(),
        _ => unreachable!("width in 1..=8"),
    }
}

/// Count sorted `width`-byte codes whose bitmap coordinate is set. `index`
/// gives that coordinate, or `None` for a code outside the bitmap's pattern.
#[inline]
fn count_list_in_bitmap(
    bitmap: &[u8],
    list: &[u8],
    width: usize,
    index: impl Fn(u64) -> Option<u64>,
) -> usize {
    let hit = |code: u64| {
        let Some(index) = index(code) else { return 0 };
        // The bitmap was allocated, so its indices fit a usize.
        let index = index as usize;
        usize::from((bitmap[index >> 3] >> (index & 7)) & 1 != 0)
    };
    match width {
        1 => list.iter().map(|&b| hit(u64::from(b))).sum(),
        2 => {
            let codes = list.as_chunks::<2>().0.iter();
            codes.map(|&c| hit(u16::from_be_bytes(c).into())).sum()
        }
        3 => {
            let codes = list.as_chunks::<3>().0.iter();
            codes.map(|&c| hit(decode_u24(c).into())).sum()
        }
        4 => {
            let codes = list.as_chunks::<4>().0.iter();
            codes.map(|&c| hit(u32::from_be_bytes(c).into())).sum()
        }
        _ => list.chunks_exact(width).map(|c| hit(load(c, 0))).sum(),
    }
}

/// Merge a strictly increasing byte slice with a `ChunksExact` iterator of the same stride.
fn merge_bytes_with_chunks(list: &[u8], mut window: ChunksExact<'_, u8>, stride: usize) -> usize {
    let mut a = list.chunks_exact(stride);
    let (mut cur_a, mut cur_b) = (a.next(), window.next());
    let mut hits = 0usize;
    while let (Some(x), Some(y)) = (cur_a, cur_b) {
        match x.cmp(y) {
            std::cmp::Ordering::Less => cur_a = a.next(),
            std::cmp::Ordering::Greater => cur_b = window.next(),
            std::cmp::Ordering::Equal => {
                hits += 1;
                cur_a = a.next();
                cur_b = window.next();
            }
        }
    }
    hits
}

/// Find the half-open index range `[lo, hi)` of keys in `other` lying in `[lo_key, hi_key]`.
pub(super) fn trim_range(
    other: &Packed,
    stride: usize,
    lo_key: &[u8],
    hi_key: &[u8],
) -> (usize, usize) {
    let keys = other.keys(stride);
    let m = keys.len();
    if m == 0 {
        return (0, 0);
    }
    let first = keys.clone().next().unwrap();
    let last = keys.clone().next_back().unwrap();
    if last < lo_key || first > hi_key {
        return (0, 0);
    }
    let lo = if first < lo_key {
        match other.search(lo_key) {
            Ok(i) | Err(i) => i,
        }
    } else {
        0
    };
    let hi = if last > hi_key {
        match other.search(hi_key) {
            Ok(i) => i + 1,
            Err(i) => i,
        }
    } else {
        m
    };
    if lo >= hi { (0, 0) } else { (lo, hi) }
}

/// Trim a `ChunksExact` iterator to index range `[lo, hi)` in O(1).
#[inline]
pub(super) fn slice_chunks(
    mut keys: ChunksExact<'_, u8>,
    lo: usize,
    hi: usize,
) -> ChunksExact<'_, u8> {
    let m = keys.len();
    if lo >= hi {
        if m > 0 {
            keys.nth(m - 1);
        }
        return keys;
    }
    if lo > 0 {
        keys.nth(lo - 1);
    }
    if hi < m {
        keys.nth_back(m - hi - 1);
    }
    keys
}

/// Merge of the core and the exceptions.
pub(super) struct Keys<'a> {
    set: &'a Masked,
    /// Template plus the varying bits of the latest core member.
    key: [u8; WORDS * 8],
    /// The buffered core member has not been returned yet.
    ready: bool,
    /// Next list position, or next bitmap word.
    next: usize,
    /// Unvisited members in the current bitmap word.
    bits: u64,
    exceptions: &'a [u8],
}

impl Keys<'_> {
    /// Buffer the next core member.
    fn advance(&mut self) -> bool {
        let set = self.set;
        let stride = set.template.len();
        if set.dense {
            while self.bits == 0 {
                let Some(rest) = set.core.get(self.next * 8..).filter(|r| !r.is_empty()) else {
                    return false;
                };
                self.bits = load_le_u64_partial(rest);
                self.next += 1;
            }
            let code = (self.next as u64 - 1) * 64 + u64::from(self.bits.trailing_zeros());
            self.bits &= self.bits - 1;
            set.scatter_u64_into(code, &mut self.key[..stride]);
            return true;
        }
        if self.next == set.members {
            return false;
        }
        let raw = &set.core[self.next * set.width..][..set.width];
        self.next += 1;
        if set.width <= 8 {
            let code = if set.width == 0 { 0 } else { load(raw, 0) };
            set.scatter_u64_into(code, &mut self.key[..stride]);
        } else {
            let mut gathered = [0u64; WORDS];
            for (i, word) in gathered[..set.width.div_ceil(8)].iter_mut().enumerate() {
                *word = load(raw, i);
            }
            scatter(
                &set.steps,
                &gathered,
                &set.template,
                &mut self.key[..stride],
            );
        }
        true
    }

    pub(super) fn next_key(&mut self) -> Option<&[u8]> {
        self.ready = self.ready || self.advance();
        let stride = self.set.template.len();
        if let Some((exception, rest)) = self.exceptions.split_at_checked(stride)
            && (!self.ready || *exception < self.key[..stride])
        {
            self.exceptions = rest;
            return Some(exception);
        }
        if !std::mem::take(&mut self.ready) {
            return None;
        }
        Some(&self.key[..stride])
    }
}

impl Iterator for Keys<'_> {
    type Item = Vec<u8>;

    fn next(&mut self) -> Option<Vec<u8>> {
        self.next_key().map(<[u8]>::to_vec)
    }
}

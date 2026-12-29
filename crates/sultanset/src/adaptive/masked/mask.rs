//! Choosing which bits to repeat. A mask splits every key into varying bits
//! and fixed bits with a template value. Keys that differ from the template
//! on a fixed bit are exceptions, so the two groups cannot share a member.
use super::bits::{Step, WORDS, Words, load, words};
use std::{ops::Range, slice::ChunksExact};

mod splits;
mod unions;

/// Keys used to decide whether a full pass is worthwhile. Sampling affects
/// speed and which mask is proposed, never which keys a mask covers.
const SAMPLE: usize = 128;
/// Bits needed to count to `SAMPLE`.
const SAMPLE_PLANES: usize = SAMPLE.ilog2() as usize + 1;
/// Keys read between checks for an early finish.
const BLOCK: usize = 16;

#[derive(Clone, Copy, Debug)]
pub struct Mask {
    varying: Words,
    /// Fixed bits, zero where `varying` is set.
    template: Words,
    exceptions: usize,
}

/// The masks to offer when some keys are left out, one for each layout.
/// They often agree. A bitmap may prefer more exceptions than a list.
#[derive(Clone, Copy, Debug)]
pub struct Proposal {
    list: Mask,
    dense: Mask,
}

impl Proposal {
    pub fn mask(&self, dense: bool) -> &Mask {
        if dense { &self.dense } else { &self.list }
    }

    /// Replace each mask by one that is cheaper in its own layout.
    fn consider(&mut self, mask: Mask, n: usize, stride: usize) {
        for (held, dense) in [(&mut self.list, false), (&mut self.dense, true)] {
            if let Some(cost) = mask.bytes(n, stride, dense)
                && held.bytes(n, stride, dense).is_none_or(|old| cost < old)
            {
                *held = mask;
            }
        }
    }
}

impl Mask {
    /// Select every bit that differs between two keys of a strictly
    /// increasing list. There are no exceptions.
    pub fn observe(mut keys: ChunksExact<'_, u8>, stride: usize) -> Self {
        let mut out = Self {
            varying: [0; WORDS],
            template: [0; WORDS],
            exceptions: 0,
        };
        let Some(first) = keys.next() else {
            return out;
        };
        debug_assert_eq!(first.len(), stride);
        out.template = words(first);
        let Some(last) = keys.next_back() else {
            return out;
        };
        let tail = words(last);
        out.varying = std::array::from_fn(|i| out.template[i] ^ tail[i]);
        let Some(top) = out.varying.iter().rposition(|&word| word != 0) else {
            return out;
        };
        // Every key lies between the ends, so it shares the bits above their
        // first difference. Stop when all bits below it have varied.
        let mut limit = [0; WORDS];
        limit[..top].fill(u64::MAX);
        limit[top] = u64::MAX >> out.varying[top].leading_zeros();
        if !out.absorb(&limit, sample(&keys)) {
            out.absorb(&limit, keys);
        }
        for (fixed, varying) in out.template.iter_mut().zip(&out.varying) {
            *fixed &= !varying;
        }
        out
    }

    /// Add bits that differ from the first key. Return whether every bit in
    /// the limit varies, which may leave some keys unread.
    fn absorb<'a>(&mut self, limit: &Words, mut keys: impl Iterator<Item = &'a [u8]>) -> bool {
        let mut open = 0..WORDS;
        loop {
            while !open.is_empty() && self.varying[open.start] == limit[open.start] {
                open.start += 1;
            }
            while !open.is_empty() && self.varying[open.end - 1] == limit[open.end - 1] {
                open.end -= 1;
            }
            if open.is_empty() {
                return true;
            }
            let mut read = 0;
            for key in keys.by_ref().take(BLOCK) {
                read += 1;
                for i in open.clone() {
                    self.varying[i] |= load(key, i) ^ self.template[i];
                }
            }
            if read < BLOCK {
                return false;
            }
        }
    }

    /// Propose a cheaper mask that leaves rare keys out, if one is found.
    /// Equivalent to [`Self::observe`] followed by [`Self::refine`].
    pub fn robust(keys: ChunksExact<'_, u8>, stride: usize) -> Option<Proposal> {
        Self::observe(keys.clone(), stride).refine(keys, stride)
    }

    /// Fix some of the observed bits at their usual value. The receiver must
    /// come from [`Self::observe`] on the same keys.
    ///
    /// Candidates group the rarely changing bits by the binary magnitude of
    /// their number of deviating keys, and fix all groups up to some size.
    /// One pass counts the exact exceptions of every candidate. The cheapest
    /// is returned if it covers at least half of the keys and beats the
    /// observed mask, by [`Self::bytes`] in its better layout. Bits that
    /// deviate in over a quarter of the sample are not considered.
    ///
    /// Bits that deviate equally often may still lose different keys. A
    /// second bounded search separates them. It may replace the mask of either
    /// layout by a cheaper one, so neither offer becomes larger.
    ///
    /// A third bounded step looks at the remaining bits, which deviate more
    /// often. It fixes those that change together on the sample, such as the
    /// bits that tell two prefixes apart, when an exact count shows a gain.
    pub fn refine(self, keys: ChunksExact<'_, u8>, stride: usize) -> Option<Proposal> {
        debug_assert_eq!(self.exceptions, 0);
        let n = keys.len();
        if n < 3 {
            return None;
        }
        let few = n.min(SAMPLE).div_ceil(4);
        let rare = self.rare(&keys, few);
        let previous = rare
            .as_ref()
            .and_then(|rare| self.rarely(rare, few, keys.clone(), stride));
        splits::improve(&self, previous, rare.as_ref(), keys, stride)
    }

    /// The search among rare bits: groups by magnitude, then closed unions.
    fn rarely(
        &self,
        rare: &Rare,
        few: usize,
        keys: ChunksExact<'_, u8>,
        stride: usize,
    ) -> Option<Proposal> {
        let n = keys.len();
        // Try the choice on the sample first. Charge a quarter of the
        // exceptions it predicts, so that only clear failures stop here.
        if n > SAMPLE {
            let groups = rare.groups(sample(&keys), SAMPLE, usize::MAX);
            self.cheapest(rare, &groups, n, stride, |lost| {
                (lost <= SAMPLE - few).then(|| lost * (n / SAMPLE) / 4)
            })?;
        }

        // Fixing a bit from group j leaves out at least 2^j full keys. Skip
        // groups for which these alone cost as much as the observed mask.
        let affordable = (self.cost(n, stride)? / stride).ilog2() as usize + 1;
        let groups = rare.groups(keys.clone(), n, affordable);
        let proposal = self.cheapest(rare, &groups, n, stride, |lost| {
            (lost <= n / 2).then_some(lost)
        });
        unions::improve(self, proposal, rare, &groups, keys, stride)
    }

    /// Varying bits that deviate from their usual value in at most `few`
    /// keys of the sample, if any.
    fn rare(&self, keys: &ChunksExact<'_, u8>, few: usize) -> Option<Rare> {
        let mut ones = [[0; WORDS]; SAMPLE_PLANES];
        for key in sample(keys) {
            let mut carry = words(key);
            for plane in &mut ones {
                for (sum, carry) in plane.iter_mut().zip(&mut carry) {
                    (*sum, *carry) = (*sum ^ *carry, *sum & *carry);
                }
            }
        }
        let sampled = keys.len().min(SAMPLE);
        let zero = at_most(&ones, few);
        let usual = at_most(&ones, sampled - few - 1).map(|word| !word);
        let bits: Words = std::array::from_fn(|i| (zero[i] | usual[i]) & self.varying[i]);
        let active =
            bits.iter().position(|&word| word != 0)?..bits.iter().rposition(|&word| word != 0)? + 1;
        Some(Rare {
            bits,
            usual,
            active,
        })
    }

    /// Fix varying bits at their usual value. Exceptions are not recounted.
    fn fix(&mut self, bits: &Words, usual: &Words) {
        for i in 0..WORDS {
            self.varying[i] &= !bits[i];
            self.template[i] |= bits[i] & usual[i];
        }
    }

    /// Fix groups one after another and keep the cheapest result that beats
    /// the receiver. Stop when `price` declines the number of keys lost.
    fn cheapest(
        &self,
        rare: &Rare,
        groups: &Groups,
        n: usize,
        stride: usize,
        price: impl Fn(usize) -> Option<usize>,
    ) -> Option<Self> {
        let (mut candidate, mut best) = (*self, None);
        let (mut best_cost, mut lost) = (self.cost(n, stride)?, 0);
        // Only a sample can miss every deviation of a varying bit.
        let steady = std::iter::once((&groups.steady, 0));
        for (group, more) in steady.chain(groups.bits.iter().zip(groups.lost)) {
            for i in rare.active.clone() {
                candidate.varying[i] &= !group[i];
                candidate.template[i] |= group[i] & rare.usual[i];
            }
            lost += more;
            let Some(exceptions) = price(lost) else {
                break;
            };
            candidate.exceptions = exceptions;
            if let Some(cost) = candidate.cost(n, stride).filter(|&cost| cost < best_cost) {
                (best_cost, best) = (cost, Some(candidate));
            }
        }
        best
    }

    /// A mask with an unchecked exception count.
    #[cfg(test)]
    pub(super) fn forge(varying: Words, template: Words, exceptions: usize) -> Self {
        Self {
            varying,
            template,
            exceptions,
        }
    }

    /// The smaller of the two layout costs.
    fn cost(&self, n: usize, stride: usize) -> Option<usize> {
        let costs = [false, true].map(|dense| self.bytes(n, stride, dense));
        costs.into_iter().flatten().min()
    }

    pub fn variables(&self) -> usize {
        self.varying.iter().map(|w| w.count_ones() as usize).sum()
    }

    pub fn exceptions(&self) -> usize {
        self.exceptions
    }

    pub(super) fn varying(&self) -> &Words {
        &self.varying
    }

    pub(super) fn template(&self) -> &Words {
        &self.template
    }

    /// Whether a key has the template value on every fixed bit.
    #[inline]
    pub(super) fn covers(&self, key: &[u8]) -> bool {
        (0..key.len().div_ceil(8))
            .all(|i| (load(key, i) ^ self.template[i]) & !self.varying[i] == 0)
    }

    /// Buffer lengths for `n` keys including exceptions, or `None` when the
    /// size does not fit a `usize` or the mask has more than `n` exceptions.
    ///
    /// The total is a full-width template, one [`Step`] for each key word with
    /// a varying bit, the exceptions at full width and the core. A step holds
    /// the mask word and its gather plan, 64 bytes on common targets.
    /// The core is a bitmap of 2^v bits, or v bits per key rounded up to bytes.
    pub fn bytes(&self, n: usize, stride: usize, dense: bool) -> Option<usize> {
        let steps = self.varying.iter().filter(|&&word| word != 0).count();
        self.core_bytes(n, dense)?
            .checked_add(self.exceptions.checked_mul(stride)?)?
            .checked_add(stride + steps * size_of::<Step>())
    }

    pub(super) fn core_bytes(&self, n: usize, dense: bool) -> Option<usize> {
        let members = n.checked_sub(self.exceptions)?;
        let variables = self.variables();
        if dense {
            let bits = 1usize.checked_shl(variables as u32)?;
            Some(bits.div_ceil(8))
        } else {
            members.checked_mul(variables.div_ceil(8))
        }
    }
}

/// Varying bits that nearly always have one value.
struct Rare {
    bits: Words,
    usual: Words,
    /// Words containing these bits.
    active: Range<usize>,
}

/// Rare bits by the leading binary digit of their number of deviating keys.
struct Groups {
    /// Bits that never deviated.
    steady: Words,
    bits: [Words; usize::BITS as usize],
    /// Keys whose rarest deviating bit is in each group. A key becomes an
    /// exception as soon as that bit is fixed.
    lost: [usize; usize::BITS as usize],
}

impl Rare {
    #[inline]
    fn deviation(&self, key: &[u8], i: usize) -> u64 {
        (load(key, i) ^ self.usual[i]) & self.bits[i]
    }

    /// Group the bits of `n` keys, then count the keys lost to the first
    /// `limit` groups.
    fn groups<'a>(
        &self,
        keys: impl Iterator<Item = &'a [u8]> + Clone,
        n: usize,
        limit: usize,
    ) -> Groups {
        // Bit-sliced counts. Plane j holds bit j of each count.
        let mut bits = [[0; WORDS]; usize::BITS as usize];
        let planes = &mut bits[..=n.ilog2() as usize];
        for key in keys.clone() {
            for i in self.active.clone() {
                let mut carry = self.deviation(key, i);
                for plane in &mut *planes {
                    if carry == 0 {
                        break;
                    }
                    (plane[i], carry) = (plane[i] ^ carry, plane[i] & carry);
                }
            }
        }
        // Keep each bit only in the plane of its leading digit.
        let mut steady = self.bits;
        for plane in planes.iter_mut().rev() {
            for (word, unseen) in plane.iter_mut().zip(&mut steady) {
                *word &= *unseen;
                *unseen &= !*word;
            }
        }
        let mut lost = [0; usize::BITS as usize];
        for key in keys {
            let mut odd = [0; WORDS];
            let mut any = 0;
            for i in self.active.clone() {
                odd[i] = self.deviation(key, i);
                any |= odd[i];
            }
            if any == 0 {
                continue;
            }
            let hit = |group: &Words| self.active.clone().any(|i| group[i] & odd[i] != 0);
            if let Some(j) = planes.iter().take(limit).position(hit) {
                lost[j] += 1;
            }
        }
        // Bits past the limit have no exact loss, so they must stay varying.
        planes
            .iter_mut()
            .skip(limit)
            .for_each(|group| group.fill(0));
        Groups { steady, bits, lost }
    }
}

/// Visit up to `SAMPLE` keys, one from each equal part of the list. The
/// offset within a part is scrambled so that regular keys do not alias.
fn sample<'a>(keys: &ChunksExact<'a, u8>) -> impl Iterator<Item = &'a [u8]> + Clone + use<'a> {
    let keys = keys.clone();
    let n = keys.len();
    let parts = n.min(SAMPLE);
    // The i-th boundary, i * n / parts, without a wide product.
    let start = move |i: usize| i * (n / parts) + i * (n % parts) / parts;
    (0..parts).filter_map(move |i| {
        let hash = (i as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32;
        let offset = hash as usize % (start(i + 1) - start(i));
        keys.clone().nth(start(i) + offset)
    })
}

/// Compare every bit-sliced counter with a limit.
fn at_most(planes: &[Words], limit: usize) -> Words {
    let mut out = [u64::MAX; WORDS];
    for (j, plane) in planes.iter().enumerate() {
        for (out, digit) in out.iter_mut().zip(plane) {
            *out = if limit >> j & 1 == 1 {
                *out | !digit
            } else {
                *out & !digit
            };
        }
    }
    out
}

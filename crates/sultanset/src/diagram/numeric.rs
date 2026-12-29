//! Fast numeric-order counting, selection, and finite-list traversal for decision diagrams.
use super::*;
use std::cmp::Ordering;

// Fixed-width little-endian 64-bit limb helpers. Every width is at most 1,024 bits,
// so any count strictly below 2^1024 fits in at most 16 u64 limbs (128 bytes).
const MAX_LIMBS: usize = 16;

#[inline]
fn limbs_for(bits: usize) -> usize {
    bits.div_ceil(64).max(1)
}

fn words_from_biguint(x: &BigUint, out: &mut [u64]) {
    out.fill(0);
    for (dst, src) in out.iter_mut().zip(x.iter_u64_digits()) {
        *dst = src;
    }
}

fn biguint_from_words(words: &[u64]) -> BigUint {
    let mut digits = [0u32; MAX_LIMBS * 2];
    let mut len = 0;
    for (i, &w) in words.iter().enumerate() {
        let lo = w as u32;
        let hi = (w >> 32) as u32;
        digits[2 * i] = lo;
        digits[2 * i + 1] = hi;
        if hi != 0 {
            len = 2 * i + 2;
        } else if lo != 0 {
            len = 2 * i + 1;
        }
    }
    if len == 0 {
        BigUint::ZERO
    } else {
        BigUint::from_slice(&digits[..len])
    }
}

#[inline]
fn add_pow2_assign(dst: &mut [u64], bit: usize) {
    let word = bit / 64;
    let mut carry = 1u64 << (bit % 64);
    for limb in &mut dst[word..] {
        let (sum, ov) = limb.overflowing_add(carry);
        *limb = sum;
        if !ov {
            return;
        }
        carry = 1;
    }
}

#[inline]
fn add_slice_assign(dst: &mut [u64], src: &[u64]) {
    let mut carry = 0u128;
    for (d, &s) in dst.iter_mut().zip(src.iter()) {
        let sum = u128::from(*d) + u128::from(s) + carry;
        *d = sum as u64;
        carry = sum >> 64;
    }
    if carry != 0 {
        for d in &mut dst[src.len()..] {
            let (sum, ov) = d.overflowing_add(1);
            *d = sum;
            if !ov {
                return;
            }
        }
    }
}

fn add_shl_assign(dst: &mut [u64], src: &[u64], shift: usize) {
    if shift == 0 {
        add_slice_assign(dst, src);
        return;
    }
    let word_shift = shift / 64;
    let bit_shift = shift % 64;
    if word_shift >= dst.len() {
        return;
    }
    if bit_shift == 0 {
        let n = (dst.len() - word_shift).min(src.len());
        add_slice_assign(&mut dst[word_shift..], &src[..n]);
    } else {
        let mut carry = 0u128;
        let mut prev = 0u64;
        let limit = (word_shift + src.len() + 1).min(dst.len());
        for (i, slot) in dst[word_shift..limit].iter_mut().enumerate() {
            let cur = src.get(i).copied().unwrap_or(0);
            let shifted = (cur << bit_shift) | (prev >> (64 - bit_shift));
            prev = cur;
            let sum = u128::from(*slot) + u128::from(shifted) + carry;
            *slot = sum as u64;
            carry = sum >> 64;
        }
        if carry != 0 {
            for d in &mut dst[limit..] {
                let (sum, ov) = d.overflowing_add(1);
                *d = sum;
                if !ov {
                    return;
                }
            }
        }
    }
}

fn set_shl(dst: &mut [u64], src: &[u64], shift: usize) {
    dst.fill(0);
    add_shl_assign(dst, src, shift);
}

#[inline]
fn avg_into(dst: &mut [u64], a: &[u64], b: &[u64]) {
    let mut carry = 0u64;
    for (i, slot) in dst.iter_mut().enumerate() {
        let sum = u128::from(a[i]) + u128::from(b[i]) + u128::from(carry);
        *slot = sum as u64;
        carry = (sum >> 64) as u64;
    }
    let mut high_bit = carry;
    for limb in dst.iter_mut().rev() {
        let next_high = *limb & 1;
        *limb = (*limb >> 1) | (high_bit << 63);
        high_bit = next_high;
    }
    debug_assert_eq!(high_bit, 0);
}

#[inline]
fn cmp_words(a: &[u64], b: &[u64]) -> Ordering {
    for (&x, &y) in a.iter().zip(b.iter()).rev() {
        match x.cmp(&y) {
            Ordering::Equal => {}
            ord => return ord,
        }
    }
    Ordering::Equal
}

#[inline]
fn sub_assign(dst: &mut [u64], rhs: &[u64]) {
    let mut borrow = false;
    for (d, &r) in dst.iter_mut().zip(rhs.iter()) {
        let (v1, b1) = d.overflowing_sub(r);
        let (v2, b2) = v1.overflowing_sub(u64::from(borrow));
        *d = v2;
        borrow = b1 || b2;
    }
    debug_assert!(!borrow);
}

#[inline]
fn add_u64_assign(dst: &mut [u64], v: u64) {
    let mut carry = v;
    for limb in dst.iter_mut() {
        let (sum, ov) = limb.overflowing_add(carry);
        *limb = sum;
        if !ov {
            return;
        }
        carry = 1;
    }
    debug_assert_eq!(carry, 0);
}

#[inline]
fn sub_u64_assign(dst: &mut [u64], v: u64) {
    let mut borrow = v;
    for limb in dst.iter_mut() {
        let (diff, under) = limb.overflowing_sub(borrow);
        *limb = diff;
        if !under {
            return;
        }
        borrow = 1;
    }
    debug_assert_eq!(borrow, 0);
}

/// Bottom-up satisfying assignment counts for every internal node of a
/// natural-order diagram, stored in one contiguous limb buffer.
pub(crate) struct NaturalCounts {
    limbs: usize,
    table: Vec<u64>,
}

impl NaturalCounts {
    pub(crate) fn new(d: &Diagram) -> Self {
        let w = d.bits.len();
        let size = d.bdd.size();
        if d.bdd.root_pointer().is_terminal() {
            return Self {
                limbs: limbs_for(w),
                table: Vec::new(),
            };
        }
        if d.is_list()
            && let Some(counts) = Self::try_narrow_list(d, w, size)
        {
            return counts;
        }
        // Prefix bits skipped by the root multiply the answer, never
        // the count stored at a node. A nonterminal at level v has
        // strictly fewer than 2^(w-v) solutions below it. Descendants
        // start even later. Apply the skipped factor at query time.
        let first = d.bdd.var_of(d.bdd.root_pointer()).to_index();
        let limbs = limbs_for(w - first);
        let mut table = vec![0u64; size * limbs];
        let mut acc = [0u64; MAX_LIMBS];
        for i in 2..size {
            let p = Ptr::from_index(i);
            let v = d.bdd.var_of(p).to_index();
            let active = limbs_for(w - v).min(limbs);
            let dst = &mut acc[..active];
            dst.fill(0);
            for child in [d.bdd.low_link_of(p), d.bdd.high_link_of(p)] {
                if child.is_zero() {
                    continue;
                }
                if child.is_one() {
                    add_pow2_assign(dst, w - 1 - v);
                } else {
                    let vc = d.bdd.var_of(child).to_index();
                    let shift = vc - v - 1;
                    let c_active = limbs_for(w - vc).min(limbs);
                    let c_idx = child.to_index() * limbs;
                    add_shl_assign(dst, &table[c_idx..c_idx + c_active], shift);
                }
            }
            let row = i * limbs;
            table[row..row + active].copy_from_slice(dst);
        }
        Self { limbs, table }
    }

    // For a finite list diagram, every internal subtree has at most |D| < 2^64
    // completions. Use one u64 per node unless an intermediate shift overflows.
    fn try_narrow_list(d: &Diagram, w: usize, size: usize) -> Option<Self> {
        let mut table = vec![0u64; size];
        let shl = |val: u64, shift: usize| -> Option<u64> {
            if val == 0 {
                Some(0)
            } else {
                // Fall back to limbs if the mathematical result would truncate.
                (shift <= val.leading_zeros() as usize).then(|| val << shift)
            }
        };
        for i in 2..size {
            let p = Ptr::from_index(i);
            let v = d.bdd.var_of(p).to_index();
            let mut sum = 0u64;
            for child in [d.bdd.low_link_of(p), d.bdd.high_link_of(p)] {
                let term = if child.is_zero() {
                    0
                } else if child.is_one() {
                    shl(1, w - 1 - v)?
                } else {
                    let vc = d.bdd.var_of(child).to_index();
                    shl(table[child.to_index()], vc - v - 1)?
                };
                sum = sum.checked_add(term)?;
            }
            table[i] = sum;
        }
        Some(Self { limbs: 1, table })
    }

    #[inline]
    fn sat(&self, p: Ptr) -> &[u64] {
        let start = p.to_index() * self.limbs;
        &self.table[start..start + self.limbs]
    }

    /// Count base members strictly below `bound` in one O(width) descent.
    pub(crate) fn below(&self, d: &Diagram, bound: &Count) -> BigUint {
        if bound.0 == BigUint::ZERO {
            return BigUint::ZERO;
        }
        let root = d.bdd.root_pointer();
        if root.is_zero() {
            return BigUint::ZERO;
        }
        if root.is_one() {
            return bound.0.clone();
        }
        let w = d.bits.len();
        let out_limbs = limbs_for(w);
        let mut out_buf = [0u64; MAX_LIMBS];
        let out = &mut out_buf[..out_limbs];
        if bound.0.bits() > w as u64 {
            // bound == 2^w; root is non-terminal so count < 2^w fits in out_limbs.
            let v_root = d.bdd.var_of(root).to_index();
            set_shl(out, self.sat(root), v_root);
            return biguint_from_words(out);
        }

        let mut bound_buf = [0u64; MAX_LIMBS];
        let bound_words = &mut bound_buf[..out_limbs];
        words_from_biguint(&bound.0, bound_words);
        let bound_bit = |level: usize| -> bool {
            let bit_pos = w - 1 - level;
            (bound_words[bit_pos / 64] >> (bit_pos % 64)) & 1 != 0
        };

        let mut node = root;
        let mut level = 0usize;
        while level < w {
            if node.is_zero() {
                break;
            }
            if node.is_one() {
                // Add bound mod 2^(w - level).
                let rem_bits = w - level;
                let mut rem = [0u64; MAX_LIMBS];
                let full_words = rem_bits / 64;
                let extra = rem_bits % 64;
                rem[..full_words].copy_from_slice(&bound_words[..full_words]);
                if extra != 0 {
                    rem[full_words] = bound_words[full_words] & ((1u64 << extra) - 1);
                }
                add_shl_assign(out, &rem[..out_limbs], 0);
                break;
            }
            let v = d.bdd.var_of(node).to_index();
            debug_assert!(v >= level);
            let sat_node = self.sat(node);
            for k in level..v {
                if bound_bit(k) {
                    add_shl_assign(out, sat_node, v - 1 - k);
                }
            }
            if bound_bit(v) {
                let low = d.bdd.low_link_of(node);
                if low.is_one() {
                    add_pow2_assign(out, w - 1 - v);
                } else if !low.is_zero() {
                    let vc = d.bdd.var_of(low).to_index();
                    add_shl_assign(out, self.sat(low), vc - v - 1);
                }
                node = d.bdd.high_link_of(node);
            } else {
                node = d.bdd.low_link_of(node);
            }
            level = v + 1;
        }
        biguint_from_words(out)
    }

    /// Count completions of `low_node` over the `free` bits below `level`.
    #[inline]
    fn lower_count(&self, d: &Diagram, low_node: Ptr, level: usize, free: usize, out: &mut [u64]) {
        out.fill(0);
        if low_node.is_zero() {
            return;
        }
        if low_node.is_one() {
            add_pow2_assign(out, free);
        } else {
            let vc = d.bdd.var_of(low_node).to_index();
            add_shl_assign(out, self.sat(low_node), vc - level - 1);
        }
    }
}

/// Reusable flat-limb scratch buffers for non-natural prefix counting and selection.
pub(crate) struct NonNaturalScratch {
    positions: Vec<u16>,
    alias: Vec<u32>,
    values: Vec<u64>,
}

impl NonNaturalScratch {
    pub(crate) fn new(d: &Diagram) -> Self {
        let size = d.bdd.size();
        let positions = d.node_positions();
        let max_limbs = limbs_for(d.bits.len());
        Self {
            positions,
            alias: vec![0; size],
            values: vec![0; size * max_limbs],
        }
    }

    /// Compute completions of `d` with bits >= `free` fixed from `start_words`.
    /// Requires `free < d.bits.len()` (so 2^free fits in `limbs_for(free + 1) <= MAX_LIMBS`).
    pub(crate) fn completions_into(
        &mut self,
        d: &Diagram,
        start_words: &[u64],
        free: usize,
        out: &mut [u64],
    ) {
        out.fill(0);
        if d.bdd.is_false() {
            return;
        }
        if d.bdd.is_true() {
            add_pow2_assign(out, free);
            return;
        }
        if free == 0 {
            let mut node = d.bdd.root_pointer();
            while !node.is_terminal() {
                let pos = self.positions[node.to_index()] as usize;
                let bit_set = (start_words[pos / 64] >> (pos % 64)) & 1 != 0;
                node = if bit_set {
                    d.bdd.high_link_of(node)
                } else {
                    d.bdd.low_link_of(node)
                };
            }
            out[0] = u64::from(node.is_one());
            return;
        }
        let limbs = limbs_for(free + 1);
        debug_assert!(limbs <= out.len());
        self.alias[0] = 0;
        self.alias[1] = 1;
        self.values[0..limbs].fill(0);
        self.values[limbs..2 * limbs].fill(0);
        self.values[limbs + free / 64] = 1u64 << (free % 64);

        let mut tmp = [0u64; MAX_LIMBS];
        let size = d.bdd.size();
        for i in 2..size {
            let pos = self.positions[i] as usize;
            let p = Ptr::from_index(i);
            if pos >= free {
                let bit_set = (start_words[pos / 64] >> (pos % 64)) & 1 != 0;
                let child = if bit_set {
                    d.bdd.high_link_of(p)
                } else {
                    d.bdd.low_link_of(p)
                };
                self.alias[i] = self.alias[child.to_index()];
            } else {
                let a = self.alias[d.bdd.low_link_of(p).to_index()] as usize;
                let b = self.alias[d.bdd.high_link_of(p).to_index()] as usize;
                if a == b {
                    self.alias[i] = a as u32;
                } else {
                    let a_off = a * limbs;
                    let b_off = b * limbs;
                    avg_into(
                        &mut tmp[..limbs],
                        &self.values[a_off..a_off + limbs],
                        &self.values[b_off..b_off + limbs],
                    );
                    let dst = i * limbs;
                    self.values[dst..dst + limbs].copy_from_slice(&tmp[..limbs]);
                    self.alias[i] = i as u32;
                }
            }
        }
        let root_alias = self.alias[d.bdd.root_pointer().to_index()] as usize;
        let off = root_alias * limbs;
        out[..limbs].copy_from_slice(&self.values[off..off + limbs]);
    }

    pub(crate) fn below(&mut self, d: &Diagram, bound: &Count) -> BigUint {
        if bound.0 == BigUint::ZERO {
            return BigUint::ZERO;
        }
        if d.bdd.is_false() {
            return BigUint::ZERO;
        }
        if d.bdd.is_true() {
            return bound.0.clone();
        }
        let w = d.bits.len();
        if bound.0.bits() > w as u64 {
            return d.bdd.exact_cardinality();
        }
        let out_limbs = limbs_for(w);
        let mut bound_buf = [0u64; MAX_LIMBS];
        words_from_biguint(&bound.0, &mut bound_buf[..out_limbs]);
        let below_blocks = bound.0.count_ones();
        let complement_bound = (BigUint::from(1u8) << w) - &bound.0;
        let above_blocks = complement_bound.count_ones();
        if above_blocks + 1 < below_blocks {
            // Partition [bound, 2^w) into aligned blocks at set bits of (2^w - bound)
            // and subtract from exact_cardinality(). Avoids up to w passes near 2^w.
            let mut cur = bound_buf;
            let mut above = [0u64; MAX_LIMBS];
            let mut block = [0u64; MAX_LIMBS];
            for pos in 0..w {
                if (cur[pos / 64] >> (pos % 64)) & 1 != 0 {
                    self.completions_into(d, &cur[..out_limbs], pos, &mut block[..out_limbs]);
                    add_slice_assign(&mut above[..out_limbs], &block[..out_limbs]);
                    // Advance cur += 2^pos; stop once cur reaches 2^w.
                    let mut carry = 1u64 << (pos % 64);
                    let mut overflowed = true;
                    for limb in &mut cur[pos / 64..out_limbs] {
                        let (sum, ov) = limb.overflowing_add(carry);
                        *limb = sum;
                        if !ov {
                            overflowed = false;
                            break;
                        }
                        carry = 1;
                    }
                    if overflowed
                        || (!w.is_multiple_of(64) && cur[out_limbs - 1] >= (1u64 << (w % 64)))
                    {
                        break;
                    }
                }
            }
            return d.bdd.exact_cardinality() - biguint_from_words(&above[..out_limbs]);
        }
        let mut start = [0u64; MAX_LIMBS];
        let mut sum = [0u64; MAX_LIMBS];
        let mut block = [0u64; MAX_LIMBS];
        for pos in (0..w).rev() {
            if (bound_buf[pos / 64] >> (pos % 64)) & 1 != 0 {
                self.completions_into(d, &start[..out_limbs], pos, &mut block[..out_limbs]);
                add_slice_assign(&mut sum[..out_limbs], &block[..out_limbs]);
                start[pos / 64] |= 1u64 << (pos % 64);
            }
        }
        biguint_from_words(&sum[..out_limbs])
    }
}

// Precompute prefix sums of +1 (insertion) / -1 (deletion) for sorted toggle edits.
fn edit_prefix_deltas(
    edits: &Packed,
    stride: usize,
    base_value: &impl Fn(&[u8]) -> bool,
) -> Vec<i64> {
    let keys = edits.keys(stride);
    let mut prefix = Vec::with_capacity(keys.len() + 1);
    prefix.push(0i64);
    let mut acc = 0i64;
    for key in keys {
        if base_value(key) {
            acc -= 1;
        } else {
            acc += 1;
        }
        prefix.push(acc);
    }
    prefix
}

// Binary search for the first edit key >= `target` inside `lo..hi`.
fn edit_partition_point(
    edits: std::slice::ChunksExact<'_, u8>,
    mut lo: usize,
    mut hi: usize,
    target: &[u8],
) -> usize {
    while lo < hi {
        let mid = lo.midpoint(hi);
        let key = edits.clone().nth(mid).unwrap();
        if key < target {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

impl Diagram {
    pub(crate) fn is_rule(&self) -> bool {
        matches!(self.origin, Origin::Rule(_))
    }

    pub(crate) fn node_count(&self) -> usize {
        self.bdd.size()
    }

    pub(super) fn bit_rule_target(&self) -> Option<Bit> {
        if let Origin::Rule(Rule::Bit(_)) = self.origin {
            Some(self.bits[self.bdd.var_of(self.bdd.root_pointer()).to_index()])
        } else {
            None
        }
    }

    pub(crate) fn node_positions(&self) -> Vec<u16> {
        let w = self.bits.len();
        let size = self.bdd.size();
        let mut positions = vec![0u16; size];
        for (i, position) in positions.iter_mut().enumerate().skip(2) {
            let p = Ptr::from_index(i);
            *position = self.bits[self.bdd.var_of(p).to_index()].position(w) as u16;
        }
        positions
    }

    /// Count base members strictly below `bound` using the fastest available method.
    pub(crate) fn below_fast(&self, domain: Domain, bound: &Count) -> BigUint {
        if let Origin::Rule(rule) = self.origin {
            return rule.below(self.bits.len(), bound);
        }
        if bound.0 == BigUint::ZERO || self.bdd.is_false() {
            return BigUint::ZERO;
        }
        if self.bdd.is_true() {
            return bound.0.clone();
        }
        if self.numeric_root().is_some() {
            return NaturalCounts::new(self).below(self, bound);
        }
        if self.is_list() {
            let stride = domain.byte_len();
            let bound_bytes = (bound < &domain.length()).then(|| bound.key(stride));
            let mut count = 0usize;
            let _ = self.try_for_each_list_key::<()>(domain, |key| {
                if bound_bytes.as_deref().is_none_or(|b| key < b) {
                    count += 1;
                }
                Ok(())
            });
            return count.into();
        }
        NonNaturalScratch::new(self).below(self, bound)
    }

    /// Count base members in `[start, end)` sharing any per-diagram setup across both endpoints.
    pub(crate) fn range_base_count(&self, domain: Domain, start: &Count, end: &Count) -> BigUint {
        if start == end || self.bdd.is_false() {
            return BigUint::ZERO;
        }
        if let Origin::Rule(rule) = self.origin {
            return rule.below(self.bits.len(), end) - rule.below(self.bits.len(), start);
        }
        if self.bdd.is_true() {
            return &end.0 - &start.0;
        }
        if self.numeric_root().is_some() {
            let counts = NaturalCounts::new(self);
            return counts.below(self, end) - counts.below(self, start);
        }
        if self.is_list() {
            let stride = domain.byte_len();
            let start_bytes = start.key(stride);
            let end_bytes = (end < &domain.length()).then(|| end.key(stride));
            let mut count = 0usize;
            let _ = self.try_for_each_list_key::<()>(domain, |key| {
                if key >= start_bytes.as_slice() && end_bytes.as_deref().is_none_or(|e| key < e) {
                    count += 1;
                }
                Ok(())
            });
            return count.into();
        }
        let mut scratch = NonNaturalScratch::new(self);
        scratch.below(self, end) - scratch.below(self, start)
    }

    /// Zero-based numeric selection for a natural-order diagram, preserving
    /// inversion, clipped domains and sorted toggle edits.
    pub(crate) fn select_natural(
        &self,
        domain: Domain,
        inverted: bool,
        edits: &Packed,
        base_value: impl Fn(&[u8]) -> bool,
        index: &Count,
    ) -> Vec<u8> {
        let w = domain.width();
        let stride = domain.byte_len();
        let padding = stride * 8 - w;
        let out_limbs = limbs_for(w);
        let counts = NaturalCounts::new(self);
        let mut idx_buf = [0u64; MAX_LIMBS];
        let idx = &mut idx_buf[..out_limbs];
        words_from_biguint(&index.0, idx);

        let has_edits = !edits.is_empty();
        let edit_keys = edits.keys(stride);
        let prefix_deltas = if has_edits {
            edit_prefix_deltas(edits, stride, &base_value)
        } else {
            Vec::new()
        };
        let mut lo_idx = 0usize;
        let mut hi_idx = edit_keys.len();

        let mut key_bytes = vec![0u8; stride];
        let mut lower_buf = [0u64; MAX_LIMBS];
        let mut size_buf = [0u64; MAX_LIMBS];
        let mut node = self.bdd.root_pointer();
        let full_width = domain.full_width();

        for level in 0..w {
            let free = w - 1 - level;
            let (low_node, high_node) = if node.is_terminal() {
                (node, node)
            } else if self.bdd.var_of(node).to_index() == level {
                (self.bdd.low_link_of(node), self.bdd.high_link_of(node))
            } else {
                (node, node)
            };

            let offset = padding + level;
            let byte = offset / 8;
            let mask = 0x80u8 >> (offset % 8);
            key_bytes[byte] |= mask;

            if !full_width && domain.check(&key_bytes).is_err() {
                key_bytes[byte] &= !mask;
                node = low_node;
                continue;
            }

            let lower = &mut lower_buf[..out_limbs];
            counts.lower_count(self, low_node, level, free, lower);
            if inverted {
                let size = &mut size_buf[..out_limbs];
                size.fill(0);
                add_pow2_assign(size, free);
                sub_assign(size, lower);
                lower.copy_from_slice(size);
            }

            let mid_idx = if lo_idx < hi_idx {
                let m = edit_partition_point(edit_keys.clone(), lo_idx, hi_idx, &key_bytes);
                let delta = prefix_deltas[m] - prefix_deltas[lo_idx];
                if delta > 0 {
                    add_u64_assign(lower, delta as u64);
                } else if delta < 0 {
                    sub_u64_assign(lower, (-delta) as u64);
                }
                m
            } else {
                lo_idx
            };

            if cmp_words(idx, lower) != Ordering::Less {
                sub_assign(idx, lower);
                node = high_node;
                lo_idx = mid_idx;
            } else {
                key_bytes[byte] &= !mask;
                node = low_node;
                hi_idx = mid_idx;
            }
        }
        key_bytes
    }

    /// Zero-based numeric selection for a non-natural diagram using reusable
    /// flat-limb scratch storage and O(1) prefix-sum edit adjustments.
    pub(crate) fn select_non_natural(
        &self,
        domain: Domain,
        inverted: bool,
        edits: &Packed,
        base_value: impl Fn(&[u8]) -> bool,
        index: &Count,
    ) -> Vec<u8> {
        let w = domain.width();
        let stride = domain.byte_len();
        let padding = stride * 8 - w;
        let out_limbs = limbs_for(w);
        let mut scratch = NonNaturalScratch::new(self);
        let mut idx_buf = [0u64; MAX_LIMBS];
        let idx = &mut idx_buf[..out_limbs];
        words_from_biguint(&index.0, idx);

        let has_edits = !edits.is_empty();
        let edit_keys = edits.keys(stride);
        let prefix_deltas = if has_edits {
            edit_prefix_deltas(edits, stride, &base_value)
        } else {
            Vec::new()
        };
        let mut lo_idx = 0usize;
        let mut hi_idx = edit_keys.len();

        let mut start_words = [0u64; MAX_LIMBS];
        let mut key_bytes = vec![0u8; stride];
        let mut lower_buf = [0u64; MAX_LIMBS];
        let mut size_buf = [0u64; MAX_LIMBS];
        let full_width = domain.full_width();

        for level in 0..w {
            let free = w - 1 - level;
            let offset = padding + level;
            let byte = offset / 8;
            let mask = 0x80u8 >> (offset % 8);
            key_bytes[byte] |= mask;

            if !full_width && domain.check(&key_bytes).is_err() {
                key_bytes[byte] &= !mask;
                continue;
            }

            let lower = &mut lower_buf[..out_limbs];
            scratch.completions_into(self, &start_words[..out_limbs], free, lower);
            if inverted {
                let size = &mut size_buf[..out_limbs];
                size.fill(0);
                add_pow2_assign(size, free);
                sub_assign(size, lower);
                lower.copy_from_slice(size);
            }

            let mid_idx = if lo_idx < hi_idx {
                let m = edit_partition_point(edit_keys.clone(), lo_idx, hi_idx, &key_bytes);
                let delta = prefix_deltas[m] - prefix_deltas[lo_idx];
                if delta > 0 {
                    add_u64_assign(lower, delta as u64);
                } else if delta < 0 {
                    sub_u64_assign(lower, (-delta) as u64);
                }
                m
            } else {
                lo_idx
            };

            if cmp_words(idx, lower) != Ordering::Less {
                sub_assign(idx, lower);
                start_words[free / 64] |= 1u64 << (free % 64);
                lo_idx = mid_idx;
            } else {
                key_bytes[byte] &= !mask;
                hi_idx = mid_idx;
            }
        }
        key_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_list_counts_decline_when_a_shift_discards_the_high_bit() {
        // A real list this large cannot be materialized. Mark a synthetic
        // graph as a list to exercise both defensive word-size guards.
        for bits in [usize::BITS as usize, 64] {
            let width = bits + 2;
            let domain = Domain::new(width).unwrap();
            let rule = Diagram::rule(domain, Rule::Bit(0), Order::Natural).unwrap();
            let mut graph = Diagram::rule(domain, Rule::Bit(bits), Order::Natural).unwrap();
            graph.bdd = rule.bdd.and(&graph.bdd);
            graph.origin = Origin::List;
            // Two accepted suffixes, then bits - 1 unconstrained levels.
            if bits == usize::BITS as usize {
                assert_eq!(graph.count_list_bit_rule(&rule), None);
            }
            let counts = NaturalCounts::new(&graph);
            assert_eq!(
                counts.below(&graph, &domain.length()),
                BigUint::from(1u8) << bits
            );
        }
    }

    #[test]
    fn a_short_suffix_uses_short_rows_even_in_a_full_wide_universe() {
        let d = Domain::new(1024).unwrap();
        for suffix in [1, 40, 64, 65, 128, 129, 1024] {
            let rule = Diagram::rule(d, Rule::Bit(1024 - suffix), Order::Natural).unwrap();
            let counts = NaturalCounts::new(&rule);
            assert_eq!(counts.limbs, suffix.div_ceil(64));
            assert_eq!(
                counts.below(&rule, &d.length()),
                BigUint::from(1u8) << 1023usize
            );
            let before_max = Count(d.length().0 - 1u8);
            assert_eq!(
                counts.below(&rule, &before_max),
                (BigUint::from(1u8) << 1023usize) - 1u8
            );
        }
    }
}

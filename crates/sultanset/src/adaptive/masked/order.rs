//! Seek in the two disjoint sorted streams without a resident rank index.
use super::{Masked, WORDS, load, load_le_u64_partial, store};

fn population(bytes: &[u8]) -> usize {
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    if bytes.len() >= 64 {
        return crate::prepared32::x86::count_bytes_popcnt::<true, true>(bytes);
    }
    crate::prepared32::count_bytes_popcnt_portable(bytes)
}

impl Masked {
    // Count coordinates below target, including unset positions. At the
    // highest mismatched fixed bit, all completions of the matching prefix
    // are on the same side. Skip that entire block if target is greater.
    // Dense construction proves 2^variables fits usize, even for the end.
    fn dense_bound(&self, target: &[u8]) -> usize {
        let mut steps = self.steps.iter().rev().peekable();
        let mut prefix = 0usize;
        for i in (0..target.len().div_ceil(8)).rev() {
            let word = load(target, i);
            let step = steps.next_if(|s| usize::from(s.word) == i);
            let mask = step.map_or(0, |s| s.mask);
            let fixed = load(&self.template, i);
            let diff = (word ^ fixed) & !mask;
            if diff != 0 {
                let lower = u64::MAX >> diff.leading_zeros();
                if let Some(s) = step {
                    prefix |= (s.gather(word & !lower) as usize) << s.at;
                }
                let decisive = lower ^ (lower >> 1);
                if word & decisive != 0 {
                    let below = steps
                        .peek()
                        .map_or(0, |s| u32::from(s.at) + s.mask.count_ones());
                    prefix += 1usize << (below + (mask & lower).count_ones());
                }
                break;
            }
            if let Some(s) = step {
                prefix |= (s.gather(word) as usize) << s.at;
            }
        }
        prefix
    }

    fn lower_bound(&self, target: &[u8]) -> usize {
        if self.dense {
            return self.dense_bound(target);
        }
        let mut hi = self.members;
        let mut lo = 0;
        let mut buf = [0; WORDS * 8];
        let key = &mut buf[..target.len()];
        key.copy_from_slice(&self.template);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            self.scatter_list_member(mid, key);
            if &*key < target {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    fn exceptions_before(&self, target: &[u8]) -> usize {
        match crate::packed::search_bytes(&self.exceptions, target) {
            Ok(i) | Err(i) => i,
        }
    }

    fn core_rank(&self, target: &[u8]) -> usize {
        let i = self.lower_bound(target);
        if !self.dense {
            return i;
        }
        if i == 0 {
            return 0;
        }
        if i / 8 == self.core.len() {
            return self.members;
        }
        let (prefix, rest) = self.core.split_at(i / 8);
        let mask = (1u8 << (i % 8)) - 1;
        if prefix.len() < rest.len() {
            population(prefix) + (rest[0] & mask).count_ones() as usize
        } else {
            // The suffix includes i. Padding bits are always zero.
            self.members - population(&rest[1..]) - (rest[0] & !mask).count_ones() as usize
        }
    }

    pub fn rank(&self, target: &[u8]) -> usize {
        self.core_rank(target) + self.exceptions_before(target)
    }

    // A range query needs cursors, not the population of earlier words.
    pub fn seek(&self, target: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.keys_from(target)
    }

    /// Visit members from `target` on until `visit` returns false. Returns
    /// whether the members ran out first.
    pub fn visit_from(&self, target: &[u8], mut visit: impl FnMut(&[u8]) -> bool) -> bool {
        let mut keys = self.keys_from(target);
        while let Some(key) = keys.next_key() {
            if !visit(key) {
                return false;
            }
        }
        true
    }

    /// Same count as [`Masked::count`], in the same order. A plain bitmap whose
    /// low six coordinates share the last key word scatters once per bitmap
    /// word and not once per member.
    pub fn count_by_word(&self, mut accept: impl FnMut(&[u8]) -> bool) -> usize {
        let Some(step) = self.steps.first().filter(|s| {
            self.dense && self.exceptions.is_empty() && s.word == 0 && s.mask.count_ones() >= 6
        }) else {
            return self.count(accept);
        };
        let spread: [u64; 64] = std::array::from_fn(|i| step.scatter(i as u64));
        let mut buffer = [0; WORDS * 8];
        let key = &mut buffer[..self.template.len()];
        key.copy_from_slice(&self.template);
        let mut hits = 0;
        for (i, word) in self.core.chunks(8).enumerate() {
            let mut bits = load_le_u64_partial(word);
            if bits == 0 {
                continue;
            }
            self.scatter_u64_into(i as u64 * 64, key);
            let base = load(key, 0);
            while bits != 0 {
                store(key, 0, base | spread[bits.trailing_zeros() as usize]);
                bits &= bits - 1;
                hits += usize::from(accept(key));
            }
        }
        hits
    }

    fn keys_from(&self, target: &[u8]) -> super::Keys<'_> {
        let mut keys = self.keys();
        keys.exceptions = &self.exceptions[self.exceptions_before(target) * target.len()..];
        let i = self.lower_bound(target);
        if self.dense {
            let word = load_le_u64_partial(&self.core[i / 64 * 8..]);
            keys.bits = word & (u64::MAX << (i % 64));
            keys.next = i / 64 + 1;
        } else {
            keys.next = i;
        }
        keys
    }

    pub fn select(&self, index: usize) -> Option<Vec<u8>> {
        // Exception j has exactly j earlier exceptions and core_rank(key)
        // earlier core keys. These positions increase strictly, even for
        // adjacent exceptions. A miss leaves lo exceptions before index.
        let stride = self.template.len();
        let (mut lo, mut hi) = (0, (self.exceptions.len() / stride).min(index + 1));
        while lo < hi {
            let j = lo + (hi - lo) / 2;
            let key = &self.exceptions[j * stride..][..stride];
            match (j + self.core_rank(key)).cmp(&index) {
                std::cmp::Ordering::Equal => return Some(key.to_vec()),
                std::cmp::Ordering::Less => lo = j + 1,
                std::cmp::Ordering::Greater => hi = j,
            }
        }
        self.select_core(index - lo)
    }

    fn select_core(&self, mut index: usize) -> Option<Vec<u8>> {
        let mut key = self.template.clone();
        if !self.dense {
            self.scatter_list_member(index, &mut key);
            return Some(key);
        }
        // Dense planes have a power-of-two length. A partial word can
        // only occur when the entire plane is smaller than one word.
        let (words, tail) = self.core.as_chunks::<8>();
        let (i, mut word) = if words.is_empty() {
            (0, load_le_u64_partial(tail))
        } else {
            debug_assert!(tail.is_empty());
            let backwards = index > self.members / 2;
            if backwards {
                index = self.members - 1 - index;
            }
            let skip = |&(_, word): &(usize, u64)| {
                let count = word.count_ones() as usize;
                if index < count {
                    return true;
                }
                index -= count;
                false
            };
            let mut words = words.iter().copied().map(u64::from_le_bytes).enumerate();
            if backwards {
                let hit = words.rfind(skip)?;
                index = hit.1.count_ones() as usize - 1 - index;
                hit
            } else {
                words.find(skip)?
            }
        };
        for _ in 0..index {
            word &= word - 1;
        }
        self.scatter_u64_into((i * 64) as u64 + u64::from(word.trailing_zeros()), &mut key);
        Some(key)
    }
}

#[test]
fn dense_bound_matches_every_six_bit_frame() {
    use super::Mask;
    // Every bit may be fixed low, fixed high or variable. Check gaps,
    // both ends and the positions of every coordinate, even unset ones.
    for mask in 0u8..64 {
        for base in (0u8..64).filter(|x| x & mask == 0) {
            let all: Vec<u8> = (0..64).filter(|x| x & !mask == base).collect();
            let stride = 1;
            let frame = Mask::observe(all.chunks_exact(stride), stride);
            let data =
                Masked::new(frame, all.chunks_exact(stride), stride, true, usize::MAX).unwrap();
            for key in 0..=64 {
                let pos = all.partition_point(|&x| x < key);
                assert_eq!(data.dense_bound(&[key]), pos);
                assert_eq!(data.rank(&[key]), pos);
                assert_eq!(data.seek(&[key]).next(), all.get(pos).map(|&x| vec![x]));
            }
        }
    }
}

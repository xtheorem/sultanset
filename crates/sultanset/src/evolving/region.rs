//! One aligned window of addresses, held as a sorted list or a bitmap.
use crate::Error;

/// Fewest edits that count as evidence for an automatic conversion.
const MIN_WAIT: u32 = 64;
/// The required evidence can double this many times.
const MAX_BACKOFF: u32 = 6;

#[derive(Clone)]
enum Store {
    /// Strictly increasing offsets.
    Sparse(Vec<u16>),
    /// One bit per offset. `len` is the number of set bits.
    Dense { bits: Vec<u64>, len: usize },
}

/// Members of one window. All regions of a set use the same bitmap length.
#[derive(Clone)]
pub(super) struct Region {
    store: Store,
    /// Effective edits since this region was created or last converted.
    edits: u32,
    /// Edits required before the next automatic conversion.
    wait: u32,
}

/// Edits an automatic conversion must follow at first, one per eight bytes
/// of bitmap. This bounds conversion allocations by the number of edits.
fn base_wait(words: usize) -> u32 {
    (words as u32).max(MIN_WAIT)
}

fn sparse_bytes(len: usize) -> usize {
    2 * len
}

fn dense_bytes(words: usize) -> usize {
    8 * words
}

impl Region {
    pub fn new(words: usize) -> Self {
        Self {
            store: Store::Sparse(Vec::new()),
            edits: 0,
            wait: base_wait(words),
        }
    }

    pub fn len(&self) -> usize {
        match &self.store {
            Store::Sparse(keys) => keys.len(),
            Store::Dense { len, .. } => *len,
        }
    }

    pub fn is_dense(&self) -> bool {
        matches!(self.store, Store::Dense { .. })
    }

    /// Capacity in bytes of the member buffer.
    pub fn buffer_bytes(&self) -> usize {
        match &self.store {
            Store::Sparse(keys) => 2 * keys.capacity(),
            Store::Dense { bits, .. } => 8 * bits.capacity(),
        }
    }

    pub fn contains(&self, key: u16) -> bool {
        match &self.store {
            Store::Sparse(keys) => keys.binary_search(&key).is_ok(),
            Store::Dense { bits, .. } => bits[usize::from(key >> 6)] >> (key & 63) & 1 == 1,
        }
    }

    /// Set the membership of one offset and return whether it changed.
    /// Only an insertion can fail, and a failure leaves the region as it was.
    pub fn assign(&mut self, key: u16, present: bool) -> Result<bool, Error> {
        match &mut self.store {
            Store::Sparse(keys) => {
                // Ascending input appends without a search.
                let slot = if keys.last().is_none_or(|&last| last < key) {
                    Err(keys.len())
                } else {
                    keys.binary_search(&key)
                };
                match (slot, present) {
                    (Err(index), true) => {
                        keys.try_reserve(1).map_err(|_| Error::Capacity)?;
                        keys.insert(index, key);
                    }
                    (Ok(index), false) => {
                        keys.remove(index);
                    }
                    _ => return Ok(false),
                }
            }
            Store::Dense { bits, len } => {
                let word = &mut bits[usize::from(key >> 6)];
                let mask = 1 << (key & 63);
                if (*word & mask != 0) == present {
                    return Ok(false);
                }
                *word ^= mask;
                if present {
                    *len += 1;
                } else {
                    *len -= 1;
                }
            }
        }
        self.edits = self.edits.saturating_add(1);
        Ok(true)
    }

    pub fn for_each(&self, mut visit: impl FnMut(u16)) {
        match &self.store {
            Store::Sparse(keys) => keys.iter().copied().for_each(visit),
            Store::Dense { bits, .. } => {
                for (index, &word) in bits.iter().enumerate() {
                    let mut word = word;
                    while word != 0 {
                        visit((64 * index) as u16 | word.trailing_zeros() as u16);
                        word &= word - 1;
                    }
                }
            }
        }
    }

    /// Copy only when the smaller buffer fits the caller's remaining budget.
    /// Return the allocation charged, or zero when keeping the old buffer.
    pub fn compact(&mut self, budget: usize) -> Result<usize, Error> {
        let Store::Sparse(keys) = &mut self.store else {
            return Ok(0);
        };
        Self::shrink(keys, keys.len(), budget)
    }

    /// Keep headroom for refill. The quarter-full threshold amortizes
    /// each successful copy over the preceding removals.
    pub fn trim(&mut self, budget: usize) -> usize {
        let Store::Sparse(keys) = &mut self.store else {
            return 0;
        };
        if keys.capacity() <= 64 || keys.len() > keys.capacity() / 4 {
            return 0;
        }
        Self::shrink(keys, 2 * keys.len(), budget).unwrap_or(0)
    }

    fn shrink(keys: &mut Vec<u16>, slots: usize, budget: usize) -> Result<usize, Error> {
        if slots >= keys.capacity() || sparse_bytes(slots) > budget {
            return Ok(0);
        }
        let mut next = Vec::new();
        next.try_reserve_exact(slots).map_err(|_| Error::Capacity)?;
        let cost = sparse_bytes(next.capacity());
        if cost > budget || next.capacity() >= keys.capacity() {
            return Ok(0);
        }
        next.extend_from_slice(keys);
        *keys = next;
        Ok(cost)
    }

    /// Bytes needed to switch to the other form.
    fn conversion_bytes(&self, words: usize) -> usize {
        match &self.store {
            Store::Sparse(_) => dense_bytes(words),
            Store::Dense { len, .. } => sparse_bytes(*len),
        }
    }

    /// Switch to the smaller form if it is not the current one and its
    /// buffer fits. Returns the bytes allocated.
    pub fn optimize(&mut self, words: usize, max_bytes: usize) -> Result<Option<usize>, Error> {
        let (sparse, dense) = (sparse_bytes(self.len()), dense_bytes(words));
        let smaller = if self.is_dense() {
            sparse < dense
        } else {
            dense < sparse
        };
        if !smaller || self.conversion_bytes(words) > max_bytes {
            return Ok(None);
        }
        self.convert(words).map(Some)
    }

    /// Constant-time policy check after an edit, converting when it agrees.
    /// Three conditions must hold. The other form is clearly smaller, enough
    /// edits have landed here since the last conversion, and it fits.
    pub fn auto(&mut self, words: usize, max_bytes: usize) -> Option<usize> {
        if self.edits < self.wait {
            return None;
        }
        // Between half and five quarters of the bitmap size, keep either form.
        let (sparse, dense) = (sparse_bytes(self.len()), dense_bytes(words));
        let clear = if self.is_dense() {
            2 * sparse <= dense
        } else {
            4 * sparse >= 5 * dense
        };
        if !clear || self.conversion_bytes(words) > max_bytes {
            return None;
        }
        let base = base_wait(words);
        let wait = if self.edits / 4 >= self.wait {
            // The last choice lasted, so forgive one earlier reversal.
            (self.wait / 2).max(base)
        } else {
            (self.wait * 2).min(base << MAX_BACKOFF)
        };
        let converted = self.convert(words).ok();
        // A failed allocation also has to earn its next attempt.
        self.edits = 0;
        self.wait = wait;
        converted
    }

    fn convert(&mut self, words: usize) -> Result<usize, Error> {
        let next = match &self.store {
            Store::Sparse(keys) => {
                let mut bits = Vec::new();
                bits.try_reserve_exact(words).map_err(|_| Error::Capacity)?;
                bits.resize(words, 0u64);
                for &key in keys {
                    bits[usize::from(key >> 6)] |= 1 << (key & 63);
                }
                Store::Dense {
                    bits,
                    len: keys.len(),
                }
            }
            Store::Dense { len, .. } => {
                let mut keys = Vec::new();
                keys.try_reserve_exact(*len).map_err(|_| Error::Capacity)?;
                self.for_each(|key| keys.push(key));
                Store::Sparse(keys)
            }
        };
        self.store = next;
        self.edits = 0;
        Ok(self.buffer_bytes())
    }
}

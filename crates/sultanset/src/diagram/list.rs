//! Traverse imported lists only. The original input bounds the number of
//! valuations even if the set has subsequently been inverted.
use super::*;

impl Diagram {
    /// Visit every concrete key in a finite list diagram in arbitrary BDD order,
    /// reusing a single stack buffer without per-key heap allocations.
    pub(crate) fn try_for_each_list_key<E>(
        &self,
        domain: Domain,
        mut visit: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        assert!(self.is_list());
        let root = self.bdd.root_pointer();
        if root.is_zero() {
            return Ok(());
        }
        let stride = domain.byte_len();
        let w = self.bits.len();
        let mut key = [0u8; 128];
        let mut free_bits: Vec<Bit> = Vec::new();

        enum Frame {
            Enter { ptr: Ptr, from_level: usize },
            High { ptr: Ptr, level: usize },
            ClearBit { level: usize },
            PopFree { count: usize },
        }

        let mut stack = Vec::with_capacity(w.min(64));
        stack.push(Frame::Enter {
            ptr: root,
            from_level: 0,
        });

        while let Some(frame) = stack.pop() {
            match frame {
                Frame::ClearBit { level } => {
                    let b = self.bits[level];
                    key[b.byte as usize] &= !b.mask;
                }
                Frame::PopFree { count } => {
                    free_bits.truncate(free_bits.len() - count);
                }
                Frame::High { ptr, level } => {
                    let b = self.bits[level];
                    key[b.byte as usize] |= b.mask;
                    stack.push(Frame::ClearBit { level });
                    stack.push(Frame::Enter {
                        ptr: self.bdd.high_link_of(ptr),
                        from_level: level + 1,
                    });
                }
                Frame::Enter { ptr, from_level } => {
                    if ptr.is_zero() {
                        continue;
                    }
                    if ptr.is_one() {
                        let extra = w - from_level;
                        free_bits.extend_from_slice(&self.bits[from_level..w]);
                        let k = free_bits.len();
                        if k == 0 {
                            visit(&key[..stride])?;
                        } else {
                            // Finite list diagrams always have 2^k <= |D| < 2^64.
                            debug_assert!(k < 64);
                            visit(&key[..stride])?;
                            let total = 1u64 << k;
                            for step in 1..total {
                                let idx = step.trailing_zeros() as usize;
                                let b = free_bits[idx];
                                key[b.byte as usize] ^= b.mask;
                                visit(&key[..stride])?;
                            }
                            // Gray code of (2^k - 1) leaves only free_bits[k - 1] set.
                            let last = free_bits[k - 1];
                            key[last.byte as usize] ^= last.mask;
                        }
                        free_bits.truncate(free_bits.len() - extra);
                        continue;
                    }
                    let level = self.bdd.var_of(ptr).to_index();
                    debug_assert!(level >= from_level);
                    let skipped = level - from_level;
                    if skipped > 0 {
                        free_bits.extend_from_slice(&self.bits[from_level..level]);
                        stack.push(Frame::PopFree { count: skipped });
                    }
                    let high = self.bdd.high_link_of(ptr);
                    let low = self.bdd.low_link_of(ptr);
                    if !high.is_zero() {
                        stack.push(Frame::High { ptr, level });
                    }
                    if !low.is_zero() {
                        stack.push(Frame::Enter {
                            ptr: low,
                            from_level: level + 1,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// Count valuations in a finite list diagram matching a single-bit rule
    /// diagram in one O(|bdd|) pass. Returns `None` if `rule` is not a bit rule
    /// or if an intermediate count would overflow `usize`.
    pub(crate) fn count_list_bit_rule(&self, rule: &Diagram) -> Option<usize> {
        assert!(self.is_list());
        let target = rule.bit_rule_target()?;
        let target_level = self.bits.iter().position(|&b| b == target)?;
        let w = self.bits.len();
        let root = self.bdd.root_pointer();
        if root.is_zero() {
            return Some(0);
        }
        let shl = |val: usize, shift: usize| -> Option<usize> {
            if val == 0 {
                Some(0)
            } else {
                // checked_shl alone allows nonzero bits to be discarded.
                (shift <= val.leading_zeros() as usize).then(|| val << shift)
            }
        };
        if root.is_one() {
            return shl(1, w - 1);
        }
        let size = self.bdd.size();
        let mut dp = vec![0usize; size];
        for i in 2..size {
            let p = Ptr::from_index(i);
            let vu = self.bdd.var_of(p).to_index();
            let low = self.bdd.low_link_of(p);
            let high = self.bdd.high_link_of(p);
            if vu > target_level {
                let edge = |c: Ptr| -> Option<usize> {
                    if c.is_zero() {
                        Some(0)
                    } else if c.is_one() {
                        shl(1, w - 1 - vu)
                    } else {
                        let vc = self.bdd.var_of(c).to_index();
                        shl(dp[c.to_index()], vc - vu - 1)
                    }
                };
                dp[i] = edge(low)?.checked_add(edge(high)?)?;
            } else if vu == target_level {
                dp[i] = if high.is_zero() {
                    0
                } else if high.is_one() {
                    shl(1, w - 1 - vu)?
                } else {
                    let vc = self.bdd.var_of(high).to_index();
                    shl(dp[high.to_index()], vc - vu - 1)?
                };
            } else {
                let edge = |c: Ptr| -> Option<usize> {
                    if c.is_zero() {
                        Some(0)
                    } else if c.is_one() {
                        shl(1, w - 2 - vu)
                    } else {
                        let vc = self.bdd.var_of(c).to_index();
                        if vc > target_level {
                            shl(dp[c.to_index()], vc - vu - 2)
                        } else {
                            shl(dp[c.to_index()], vc - vu - 1)
                        }
                    }
                };
                dp[i] = edge(low)?.checked_add(edge(high)?)?;
            }
        }
        let v_root = self.bdd.var_of(root).to_index();
        if v_root > target_level {
            shl(dp[root.to_index()], v_root - 1)
        } else {
            shl(dp[root.to_index()], v_root)
        }
    }

    /// Decode a finite list diagram into a sorted `Packed` set without
    /// per-valuation `Vec<bool>` or `Vec<Vec<u8>>` intermediate allocations.
    pub(crate) fn packed_list_keys(&self, domain: Domain) -> Result<Packed, Error> {
        assert!(self.is_list());
        let stride = domain.byte_len();
        let mut raw = Vec::new();
        self.try_for_each_list_key(domain, |key| {
            raw.try_reserve(stride).map_err(|_| Error::Capacity)?;
            raw.extend_from_slice(key);
            Ok(())
        })?;
        let mut slices = Vec::new();
        let count = raw.len() / stride;
        slices
            .try_reserve_exact(count)
            .map_err(|_| Error::Capacity)?;
        slices.extend(raw.chunks_exact(stride));
        Packed::new(domain, slices)
    }
}

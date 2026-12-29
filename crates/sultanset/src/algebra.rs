use crate::{Count, Diagram, Error, Set};
use biodivine_lib_bdd::op_function;
use std::{borrow::Cow, sync::Arc};

#[derive(Clone, Copy)]
pub(crate) enum Op {
    Union,
    Intersection,
    Difference,
    Xor,
}

impl Op {
    pub fn partial(self, a: Option<bool>, b: Option<bool>) -> Option<bool> {
        match self {
            Self::Union => op_function::or(a, b),
            Self::Intersection => op_function::and(a, b),
            Self::Difference => op_function::and_not(a, b),
            Self::Xor => op_function::xor(a, b),
        }
    }

    fn eval(self, a: bool, b: bool) -> bool {
        self.partial(Some(a), Some(b)).unwrap()
    }
}

impl Set {
    /// Assign one membership value to a batch of concatenated, unsorted
    /// big-endian keys. Duplicates are harmless. On error the original set
    /// remains unchanged. The input limit counts bytes before deduplication,
    /// excluding the existing set, sorting workspace and the result.
    /// For a plain list, local edits merge only the affected window.
    /// An edit in the middle can move the suffix. Deletion may retain
    /// spare capacity for future batches. Sorting runs on the caller's
    /// thread. Symbolic inputs retain their base and update exceptions.
    pub fn assign_batch(
        &mut self,
        bytes: Vec<u8>,
        present: bool,
        max_input_bytes: usize,
    ) -> Result<(), Error> {
        self.assign_batch_with_max_workers(
            bytes,
            present,
            max_input_bytes,
            std::num::NonZeroUsize::MIN,
        )
    }

    /// Like [`Self::assign_batch`], with an explicit worker cap for
    /// sorting wide input keys. One keeps the entire edit serial.
    pub fn assign_batch_with_max_workers(
        &mut self,
        bytes: Vec<u8>,
        present: bool,
        max_input_bytes: usize,
        max_workers: std::num::NonZeroUsize,
    ) -> Result<(), Error> {
        if bytes.len() > max_input_bytes {
            return Err(Error::Capacity);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        let batch = Self::from_sorted_bytes(
            self.domain,
            self.domain
                .sort_bytes_with_max_workers(bytes, max_workers)?,
        )?;
        if self.base.is_none() {
            self.keys
                .assign_window(batch.keys, self.domain.byte_len(), present ^ self.inverted)?;
            self.count = Count(self.keys.len(self.domain).into());
            if self.inverted {
                self.count = Count(self.domain.length().0 - &self.count.0);
            }
            return Ok(());
        }
        // Each distinct assigned key needs an exception exactly when the
        // desired value differs from its base. Unassigned exceptions stay.
        let mut changed = 0usize;
        let next = self
            .keys
            .merge(&batch.keys, self.domain.byte_len(), |key, old, assigned| {
                if !assigned {
                    return old;
                }
                let new = self.base_value(key) != present;
                changed += usize::from(old != new);
                new
            })?;
        self.keys = next;
        if present {
            self.count.0 += changed;
        } else {
            self.count.0 -= changed;
        }
        Ok(())
    }

    /// Assign an ordinary integer without truncating it to the domain width.
    /// Returns true if membership changed.
    pub fn assign_u64(&mut self, key: u64, present: bool) -> Result<bool, Error> {
        let domain = self.domain;
        domain.with_u64(key, |key| self.assign(key, present))
    }

    /// Assign membership. Returns true if the set changed.
    pub fn assign(&mut self, key: &[u8], present: bool) -> Result<bool, Error> {
        self.domain.check(key)?;
        let base = self.base_value(key);
        match self.keys.search(key) {
            Ok(index) => {
                if (!base) == present {
                    return Ok(false);
                }
                self.keys.remove_at(index, key.len());
            }
            Err(index) => {
                if base == present {
                    return Ok(false);
                }
                self.keys.insert_at(index, key)?;
            }
        }
        if present {
            self.count.0 += 1u8;
        } else {
            self.count.0 -= 1u8;
        }
        Ok(true)
    }

    /// Insert a fixed-width big-endian key. Returns true for a new member.
    pub fn insert(&mut self, key: &[u8]) -> Result<bool, Error> {
        self.assign(key, true)
    }

    /// Remove a key. Returns true if it was a member.
    pub fn remove(&mut self, key: &[u8]) -> Result<bool, Error> {
        self.assign(key, false)
    }

    /// Flip a key and return its new membership.
    pub fn toggle(&mut self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        let base = self.base_value(key);
        let present = match self.keys.search(key) {
            Ok(index) => {
                self.keys.remove_at(index, key.len());
                base
            }
            Err(index) => {
                self.keys.insert_at(index, key)?;
                !base
            }
        };
        if present {
            self.count.0 += 1u8;
        } else {
            self.count.0 -= 1u8;
        }
        Ok(present)
    }

    /// Complement in place within the declared length. Exceptions are unchanged.
    pub fn invert(&mut self) {
        self.count = Count(self.domain.length().0 - &self.count.0);
        self.inverted = !self.inverted;
    }

    /// Return the relative complement, sharing the immutable diagram.
    pub fn complement(&self) -> Self {
        let mut out = self.clone();
        out.invert();
        out
    }

    /// Return all keys in either operand, with duplicates removed.
    pub fn union(&self, other: &Self) -> Result<Self, Error> {
        self.combine(other, Op::Union)
    }

    /// Return keys present in both operands.
    pub fn intersection(&self, other: &Self) -> Result<Self, Error> {
        self.combine(other, Op::Intersection)
    }

    // Count plain packed overlaps without materializing matching keys.
    // For uneven key distributions, narrow the candidate ranges before
    // choosing between merging and searching by local list size.
    // Two symbolic inputs use the same diagram construction as `intersection`.
    pub(crate) fn count_common(&self, other: &Self) -> Result<Count, Error> {
        if self.domain != other.domain {
            return Err(Error::WrongDomain);
        }
        let plain = |s: &Self| s.base.is_none() && !s.inverted;
        if plain(self) && plain(other) {
            let n = self
                .keys
                .intersection_count(&other.keys, self.domain.byte_len());
            return Ok(Count(n.into()));
        }
        if plain(self) {
            return Ok(self.filter_by(other)?.counts().overlap);
        }
        if plain(other) {
            return Ok(other.filter_by(self)?.counts().overlap);
        }
        Ok(self.intersection(other)?.count)
    }

    /// Members of this set absent from `other`.
    pub fn difference(&self, other: &Self) -> Result<Self, Error> {
        self.combine(other, Op::Difference)
    }

    /// Return keys present in exactly one operand.
    pub fn symmetric_difference(&self, other: &Self) -> Result<Self, Error> {
        self.combine(other, Op::Xor)
    }

    // Normalize only finite diagram imports. Never expand a rule, a combined
    // diagram, or the complement of a list to find its explicit exceptions.
    pub(crate) fn normalized(&self) -> Result<Cow<'_, Self>, Error> {
        if let Some(d) = &self.base
            && d.is_list()
        {
            let keys = d.packed_list_keys(self.domain)?.merge(
                &self.keys,
                self.domain.byte_len(),
                |_, a, b| a ^ b,
            )?;
            return Ok(Cow::Owned(Self {
                domain: self.domain,
                base: None,
                inverted: self.inverted,
                keys,
                count: self.count.clone(),
            }));
        }
        Ok(Cow::Borrowed(self))
    }

    fn combine(&self, other: &Self, op: Op) -> Result<Self, Error> {
        if self.domain != other.domain {
            return Err(Error::WrongDomain);
        }
        let a = self.normalized()?;
        let b = other.normalized()?;
        let domain = self.domain;
        // With a constant operand the new base is either a constant,
        // the other diagram, or its inverse. No diagram construction needed.
        let unary = |d: &Arc<Diagram>, zero, one| {
            (
                if zero == one {
                    None
                } else {
                    Some(Arc::clone(d))
                },
                zero,
            )
        };
        let (base, inverted) = match (&a.base, &b.base) {
            (None, None) => (None, op.eval(a.inverted, b.inverted)),
            (Some(d), None) => unary(
                d,
                op.eval(a.inverted, b.inverted),
                op.eval(!a.inverted, b.inverted),
            ),
            (None, Some(d)) => unary(
                d,
                op.eval(a.inverted, b.inverted),
                op.eval(a.inverted, !b.inverted),
            ),
            (Some(x), Some(y)) => {
                let d = Diagram::combine(domain, (x, a.inverted), (y, b.inverted), op)?;
                match d.constant() {
                    Some(value) => (None, value),
                    None => (Some(Arc::new(d)), false),
                }
            }
        };
        if a.base.is_none() && b.base.is_none() {
            let keep_left = op.eval(!a.inverted, b.inverted) != inverted;
            let keep_right = op.eval(a.inverted, !b.inverted) != inverted;
            let keep_both = op.eval(!a.inverted, !b.inverted) != inverted;
            let stride = domain.byte_len();
            let keys = match (keep_left, keep_right, keep_both) {
                (false, false, true) => Some(a.keys.intersection(&b.keys, stride)?),
                (true, true, true) => Some(a.keys.union(&b.keys, stride)?),
                (true, false, false) => Some(a.keys.difference(&b.keys, stride)?),
                (false, true, false) => Some(b.keys.difference(&a.keys, stride)?),
                (true, true, false) => Some(a.keys.symmetric_difference(&b.keys, stride)?),
                _ => None,
            };
            if let Some(keys) = keys {
                let len = keys.len(domain);
                let count = if inverted {
                    Count(domain.length().0 - len)
                } else {
                    Count(len.into())
                };
                return Ok(Self {
                    domain,
                    count,
                    base: None,
                    inverted,
                    keys,
                });
            }
        }
        // Outside this union both operands agree with their respective bases.
        let mut removed = 0usize;
        let keys = a
            .keys
            .merge(&b.keys, domain.byte_len(), |key, left, right| {
                let x = a.base_value(key);
                let y = b.base_value(key);
                let before = op.eval(x, y);
                let changed = op.eval(x ^ left, y ^ right) != before;
                removed += usize::from(changed && before);
                changed
            })?;
        let mut count = match &base {
            Some(d) => d.count(domain)?,
            None => 0.into(),
        };
        if inverted {
            count.0 = domain.length().0 - count.0;
        }
        count.0 -= removed;
        count.0 += keys.len(domain) - removed;
        Ok(Self {
            domain,
            count,
            base,
            inverted,
            keys,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{Domain, Rule, Set};
    #[test]
    fn batch_edits_preserve_the_base_and_polarity() -> Result<(), crate::Error> {
        let d = Domain::with_len(8, 11)?;
        for start in [
            Set::diagram(d, &[[1u8], [5]], crate::Order::Natural)?,
            Set::rule(d, Rule::Empty)?,
            Set::rule(d, Rule::OddParity)?,
            Set::from_sorted_bytes(d, vec![1, 5])?,
        ] {
            for inverted in [false, true] {
                let mut set = start.clone();
                if inverted {
                    set.invert();
                }
                let mut expected = [false; 11];
                for (i, bit) in expected.iter_mut().enumerate() {
                    *bit = start.contains_u64(i as u64)? ^ inverted;
                }
                for (keys, present) in [
                    ([4, 1, 1, 2], true),
                    ([5, 2, 1, 5], false),
                    ([5, 4, 2, 2], true),
                ] {
                    set.assign_batch(keys.to_vec(), present, 4)?;
                    for key in keys {
                        expected[key as usize] = present;
                    }
                    assert_eq!(set.inverted, inverted);
                    match (&start.base, &set.base) {
                        (Some(a), Some(b)) => assert!(std::sync::Arc::ptr_eq(a, b)),
                        (None, None) => (),
                        _ => panic!("batch changed the representation"),
                    }
                    for (i, bit) in expected.iter().enumerate() {
                        assert_eq!(set.contains_u64(i as u64)?, *bit);
                    }
                    assert_eq!(
                        set.cardinality(),
                        &crate::Count::from(expected.iter().filter(|&&b| b).count() as u64)
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn restoring_a_rule_removes_the_exception() {
        let domain = Domain::new(1024).unwrap();
        let mut set = Set::rule(domain, Rule::OddParity).unwrap();
        let original = set.clone();
        assert!(set.assign_u64(0, true).unwrap());
        assert_eq!(set.keys.len(domain), 1);
        assert!(!set.assign_u64(0, true).unwrap());
        assert!(!original.contains_bytes(&[0; 128]).unwrap());
        set.invert();
        assert!(!set.contains_bytes(&[0; 128]).unwrap());
        assert!(set.assign_u64(0, true).unwrap());
        assert!(set.keys.is_empty());
        set.invert();
        assert_eq!(set.cardinality(), original.cardinality());
        assert!(!set.contains_bytes(&[0; 128]).unwrap());
    }
}

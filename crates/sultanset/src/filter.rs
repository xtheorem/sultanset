use crate::{Count, Error, Set};

/// A validated comparison of a distinct list with an allowed set.
pub struct Filter<'a> {
    stock: &'a Set,
    allowed: &'a Set,
}

#[derive(Debug, PartialEq, Eq)]
/// Exact counts from comparing stock with allowed keys.
pub struct FilterCounts {
    /// Stocked keys outside the allowed set.
    pub rejected: Count,
    /// Stocked keys in the allowed set.
    pub overlap: Count,
    /// Allowed keys missing from stock.
    pub allowed_absent: Count,
}

impl Set {
    /// Filter a list (packed or diagram) against any set of the same domain.
    /// A rule as the stock operand is rejected to avoid implicit expansion.
    pub fn filter_by<'a>(&'a self, allowed: &'a Set) -> Result<Filter<'a>, Error> {
        if self.domain != allowed.domain {
            return Err(Error::WrongDomain);
        }
        if self.inverted || self.base.as_ref().is_some_and(|d| !d.is_list()) {
            return Err(Error::ExpectedList);
        }
        Ok(Filter {
            stock: self,
            allowed,
        })
    }
}

impl<'a> Filter<'a> {
    fn overlap(&self) -> usize {
        if let Some(d) = &self.stock.base {
            return self.diagram_overlap(d);
        }
        let allowed = self.allowed;
        let stride = self.stock.domain.byte_len();
        let keys = self.stock.keys.keys(stride);
        let n = keys.len();
        let edits = allowed.keys.keys(stride);
        if allowed.base.is_none() {
            let common = self.stock.keys.intersection_count(&allowed.keys, stride);
            return if allowed.inverted { n - common } else { common };
        }
        if let Some(d) = &allowed.base
            && (edits.len() == 0 || (d.is_bit_rule() && edits.len() <= n))
        {
            // Count the unchanged base once. Only edits shared with
            // stock reverse an answer. Correct before inverting.
            let mut count = d.count_matches(keys);
            if edits.len() != 0 {
                let mut correct = |key: &[u8]| {
                    if d.contains(key) {
                        count -= 1;
                    } else {
                        count += 1;
                    }
                };
                // Compare the binary-search comparison bound with a
                // scan of stock. Avoid a second pass for sparse edits.
                if edits.len() <= n / (n.ilog2() as usize + 1) {
                    for key in edits {
                        if self.stock.keys.contains(key) {
                            correct(key);
                        }
                    }
                } else {
                    self.stock
                        .keys
                        .common(&allowed.keys, stride)
                        .for_each(correct);
                }
            }
            return if allowed.inverted { n - count } else { count };
        }
        keys.filter(|key| allowed.contains_valid(key)).count()
    }

    fn diagram_overlap(&self, d: &crate::Diagram) -> usize {
        let allowed = self.allowed;
        let domain = self.stock.domain;
        let stride = domain.byte_len();
        let stock_len = self.stock.count.try_usize().expect("finite list");
        if allowed.base.is_none() {
            let allowed_edits = allowed.keys.len(domain);
            if allowed_edits == 0 {
                return if allowed.inverted { stock_len } else { 0 };
            }
            if allowed_edits < stock_len / 2 {
                let common = allowed
                    .keys
                    .keys(stride)
                    .filter(|key| self.stock.contains_valid(key))
                    .count();
                return if allowed.inverted {
                    stock_len - common
                } else {
                    common
                };
            }
        }
        if let Some(ad) = &allowed.base
            && stock_len > d.node_count()
            && allowed.keys.len(domain) <= stock_len
            && let Some(mut count) = d.count_list_bit_rule(ad)
        {
            // Count |D ∩ B| directly on the list diagram, then adjust for
            // stock edits, allowed inversion and allowed edits.
            for key in self.stock.keys.keys(stride) {
                if ad.contains(key) {
                    if d.contains(key) {
                        count -= 1;
                    } else {
                        count += 1;
                    }
                }
            }
            if allowed.inverted {
                count = stock_len - count;
            }
            for key in allowed.keys.keys(stride) {
                if self.stock.contains_valid(key) {
                    if allowed.base_value(key) {
                        count -= 1;
                    } else {
                        count += 1;
                    }
                }
            }
            return count;
        }
        // Walk the finite list diagram directly with a reusable stack
        // buffer instead of descending numeric prefixes via classify().
        let mut count = 0usize;
        let _ = d.try_for_each_list_key::<()>(domain, |key| {
            if allowed.contains_valid(key) {
                count += 1;
            }
            Ok(())
        });
        if !self.stock.keys.is_empty() {
            let mut removed = 0usize;
            let mut added = 0usize;
            for key in self.stock.keys.keys(stride) {
                if allowed.contains_valid(key) {
                    if d.contains(key) {
                        removed += 1;
                    } else {
                        added += 1;
                    }
                }
            }
            count = count - removed + added;
        }
        count
    }

    /// Count rejected distinct keys without allocating an output list.
    pub fn rejected_count(&self) -> Count {
        Count(&self.stock.count.0 - self.overlap())
    }

    /// Compute both differences and the overlap without an output list.
    pub fn counts(&self) -> FilterCounts {
        let overlap = self.overlap();
        FilterCounts {
            rejected: Count(&self.stock.count.0 - overlap),
            overlap: Count(overlap.into()),
            allowed_absent: Count(&self.allowed.count.0 - overlap),
        }
    }

    /// Return disallowed stocked keys in ascending order. Only list members are probed.
    /// Packed and natural-order stock stream directly. Other diagram orders
    /// collect and sort the rejected keys before returning the first one.
    pub fn rejected(&self) -> impl Iterator<Item = Vec<u8>> + 'a + use<'a> {
        let allowed = self.allowed;
        let domain = self.stock.domain;
        let iter: Box<dyn Iterator<Item = Vec<u8>> + 'a> = match &self.stock.base {
            None => Box::new(
                self.stock
                    .keys
                    .keys(domain.byte_len())
                    .filter(move |key| !allowed.contains_valid(key))
                    .map(<[u8]>::to_vec),
            ),
            Some(d) if d.numeric_root().is_some() => Box::new(
                self.stock
                    .members(domain.all())
                    .expect("full window")
                    .filter(move |key| !allowed.contains_valid(key)),
            ),
            Some(d) => {
                // Non-natural list diagrams avoid quadratic classify() traversal by
                // walking the list BDD once and sorting only the rejected members.
                // Fall back to streaming members() if allocation fails.
                if let Ok(mut rejected) = self
                    .stock
                    .list_subset(d, usize::MAX, |key| !allowed.contains_valid(key))
                {
                    rejected.sort_unstable();
                    Box::new(rejected.into_iter())
                } else {
                    Box::new(
                        self.stock
                            .members(domain.all())
                            .expect("full window")
                            .filter(move |key| !allowed.contains_valid(key)),
                    )
                }
            }
        };
        iter
    }
}

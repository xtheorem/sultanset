//! Exact zero-extension of a finite set into a wider numeric domain.
//!
//! Widening keeps every member's numeric value. The target must have at
//! least the source's width and at least its declared length, so each old
//! address is also a new one. Addresses the source domain lacked are absent
//! from the result. For any value `v` of the target domain,
//! `widened.contains(v) == (v < source.length() && source.contains(v))`.
//!
//! This path copies explicit members, so it accepts finite lists only. A
//! rule, a diagram or a complement is refused before any member is produced.
//! Building the same rule in the target domain is not a substitute, since
//! that rule also accepts addresses the old domain lacked. Some rules can be
//! zero-extended without listing, by moving the rule to the new width and
//! masking it to the old length. No function here does that.

use crate::adaptive::Options;
use crate::{AdaptiveSet, Domain, Error, Set};

/// Leading zero bytes each key gains, or [`Error::WrongDomain`] when the
/// target is narrower or shorter than the source.
fn padding(source: Domain, target: Domain) -> Result<usize, Error> {
    if target.width() < source.width() || target.length() < source.length() {
        return Err(Error::WrongDomain);
    }
    Ok(target.byte_len() - source.byte_len())
}

/// Reserve the widened key buffer within what the live source leaves free.
fn reserve(members: usize, target: Domain, spare: usize) -> Result<Vec<u8>, Error> {
    let size = members
        .checked_mul(target.byte_len())
        .ok_or(Error::Capacity)?;
    if size > spare {
        return Err(Error::Capacity);
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(|_| Error::Capacity)?;
    if bytes.capacity() > spare {
        return Err(Error::Capacity);
    }
    Ok(bytes)
}

// Big-endian keys are right-aligned, so zero bytes in front keep both the
// value and the order. The import below still checks order and the last key.
fn extend(bytes: &mut Vec<u8>, pad: usize, key: &[u8]) {
    bytes.resize(bytes.len() + pad, 0);
    bytes.extend_from_slice(key);
}

fn select(target: Domain, bytes: Vec<u8>, spare: usize) -> Result<AdaptiveSet, Error> {
    AdaptiveSet::from_sorted_bytes(target, bytes, Options::default().with_max_bytes(spare))
}

impl AdaptiveSet {
    /// Copy this inventory into a domain at least as wide and as long,
    /// keeping every value and choosing a layout for the new width.
    ///
    /// The target needs `target.width() >= self.domain().width()` and
    /// `target.length() >= self.domain().length()`. Anything else returns
    /// [`Error::WrongDomain`], even when every member would still fit.
    /// Members keep their numeric values and their order. Addresses outside
    /// the old domain are absent. An identical target shares this set's
    /// storage without copying or choosing again.
    ///
    /// `max_bytes` bounds the key and layout buffer bytes held at once,
    /// counted by capacity as in [`Options::max_bytes`]:
    ///
    /// - `self` stays live, so `self.retained_bytes()` is charged first.
    /// - The widened keys need `cardinality * target.byte_len()` bytes. They
    ///   are written straight from the current layout, without first
    ///   restoring keys at the old width.
    /// - What remains is the import budget for the default layout search.
    ///   A layout that does not fit is skipped and the widened keys stay
    ///   packed.
    ///
    /// A budget below the first two charges returns [`Error::Capacity`]
    /// before allocating. On success the result retains at most
    /// `max_bytes - self.retained_bytes()` bytes.
    ///
    /// ```
    /// use sultanset::{AdaptiveSet, Domain, Error};
    /// let old = AdaptiveSet::from_u64(Domain::with_len(16, 1000)?, [7, 999])?;
    /// let wide = old.widen(Domain::new(1024)?, 1 << 20)?;
    /// assert_eq!(wide.cardinality(), old.cardinality());
    /// assert!(wide.contains_u64(999)? && !wide.contains_u64(1000)?);
    /// assert_eq!(old.widen(Domain::new(8)?, 1 << 20).err(), Some(Error::WrongDomain));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn widen(&self, target: Domain, max_bytes: usize) -> Result<AdaptiveSet, Error> {
        let pad = padding(self.domain, target)?;
        let spare = max_bytes
            .checked_sub(self.retained_bytes())
            .ok_or(Error::Capacity)?;
        if target == self.domain {
            return Ok(self.clone());
        }
        let members = self.cardinality().try_usize()?;
        let mut bytes = reserve(members, target, spare)?;
        self.count_where(|key| {
            extend(&mut bytes, pad, key);
            false
        });
        select(target, bytes, spare)
    }
}

impl Set {
    /// Copy a plain list into a domain at least as wide and as long, keeping
    /// every value, and choose an immutable layout for the new width.
    ///
    /// Domain rules and the meaning of the result match
    /// [`AdaptiveSet::widen`]. `max_bytes` covers this list's key buffer,
    /// the widened keys and the layout buffers of the import.
    ///
    /// Rules, diagrams and complements return [`Error::ExpectedPacked`]
    /// without producing a member, because this path copies listed keys.
    /// Call [`Set::to_packed`] with a member limit first to make that
    /// conversion explicit. Reapplying a rule to the target domain can
    /// admit addresses that did not exist in the old one.
    /// Zero-extending a rule does not always need a list. Some rules can be
    /// moved to the new width and masked to the old length with set algebra,
    /// which this method does not attempt.
    ///
    /// ```
    /// use sultanset::{Domain, Error, Rule, Set};
    /// let narrow = Domain::new(8)?;
    /// let wide = Set::from_u64(narrow, &[3, 255])?.widen(Domain::new(64)?, 4096)?;
    /// assert!(wide.contains_u64(255)? && !wide.contains_u64(256)?);
    /// let odd = Set::rule(narrow, Rule::Bit(7))?;
    /// assert_eq!(odd.widen(Domain::new(64)?, 4096).err(), Some(Error::ExpectedPacked));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn widen(&self, target: Domain, max_bytes: usize) -> Result<AdaptiveSet, Error> {
        let pad = padding(self.domain, target)?;
        let keys = self.packed_keys()?;
        let spare = max_bytes
            .checked_sub(self.keys.capacity())
            .ok_or(Error::Capacity)?;
        let mut bytes = reserve(keys.len(), target, spare)?;
        if pad == 0 {
            bytes.extend_from_slice(self.keys.as_bytes());
        } else {
            for key in keys {
                extend(&mut bytes, pad, key);
            }
        }
        select(target, bytes, spare)
    }
}

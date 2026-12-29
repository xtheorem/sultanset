use super::{Block, Error, Result, Store};
use sultanset::{Count, Set};

pub(super) enum Pair<'a> {
    Left(&'a Block<&'a [u8]>),
    Right(&'a Block<&'a [u8]>),
    // Equal prefixes and their already counted common slots (at most 4096).
    Both(&'a Block<&'a [u8]>, &'a Block<&'a [u8]>, usize),
}

impl Store {
    /// Count common keys in two open stores of equal width and length.
    /// Includes each handle's pending changes without committing either.
    /// Checks every block and both counts before returning a result, even
    /// for disjoint stores. No member list or result set is materialized.
    /// Use [`Store::compare`] for several relationships in the same pass.
    ///
    /// A domain mismatch leaves both handles untouched. On a storage
    /// error only the failing handle needs reopening. Check [`Store::generation`]
    /// for [`Error::Reopen`] to identify it. The other handle may have
    /// flushed its dirty block within its still uncommitted transaction.
    ///
    /// ```
    /// use sultanset::Domain;
    /// use sultanset_store::{Options, Store};
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let domain = Domain::new(1024).unwrap();
    /// let mut a = Store::create(dir.path().join("a"), domain, Options::default())?;
    /// let mut b = Store::create(dir.path().join("b"), domain, Options::default())?;
    /// a.assign(&[0xff; 128], true)?;
    /// b.assign(&[0xff; 128], true)?;
    /// b.assign(&[0; 128], true)?;
    /// assert_eq!(a.intersection_count_with_store(&mut b)?, 1u64.into());
    /// # Ok::<(), sultanset_store::Error>(())
    /// ```
    pub fn intersection_count_with_store(&mut self, other: &mut Store) -> Result<Count> {
        self.merge_blocks(other, |_| Ok(())).map(Count::from)
    }

    pub(super) fn merge_blocks<E: From<Error>>(
        &mut self,
        other: &mut Store,
        visit: impl FnMut(Pair<'_>) -> std::result::Result<(), E>,
    ) -> std::result::Result<u64, E> {
        self.ready()?;
        other.ready()?;
        if self.domain != other.domain {
            return Err(Error::Key(sultanset::Error::WrongDomain).into());
        }
        self.with_blocks(|left| other.with_blocks(|right| merge(left, right, visit)))
    }

    // Validate before entering guarded storage code. Caller errors must
    // leave a pending transaction usable.
    fn resident_keys<'a>(
        &self,
        other: &'a Set,
    ) -> Result<impl Iterator<Item = &'a [u8]> + use<'a>> {
        self.ready()?;
        if self.domain != other.domain() {
            return Err(Error::Key(sultanset::Error::WrongDomain));
        }
        other.packed_keys().map_err(Error::Key)
    }

    /// Count common members of the visible store and a plain packed set.
    /// Checks every stored block and the aggregate count, even for an empty
    /// operand. Includes pending edits without committing them. No member
    /// list is materialized. Width and declared length must agree.
    pub fn intersection_count(&mut self, other: &Set) -> Result<Count> {
        let mut keys = self.resident_keys(other)?.peekable();
        self.guarded(|s| {
            let mut hits = 0u64;
            // Each decoded block contributes at most its validated count.
            s.walk_blocks(|block| hits += block.count_matches(&mut keys))?;
            Ok(hits.into())
        })
    }

    /// Probe a plain packed set against the current store, including edits.
    /// Useful for a short list. Only fetched blocks are validated. Unrelated
    /// blocks and the aggregate count are unchecked. An empty list reads
    /// nothing. Use [`Store::intersection_count`] for a full check.
    pub fn intersection_count_by_probe(&mut self, other: &Set) -> Result<Count> {
        let keys = self.resident_keys(other)?;
        self.guarded(|s| {
            let mut hits = 0u64;
            for key in keys {
                let slot = s.select(key)?;
                hits += u64::from(s.cache.as_ref().unwrap().contains(slot));
            }
            Ok(hits.into())
        })
    }
}

fn merge<E: From<Error>>(
    left: &mut super::cursor::Blocks<'_>,
    right: &mut super::cursor::Blocks<'_>,
    mut visit: impl FnMut(Pair<'_>) -> std::result::Result<(), E>,
) -> std::result::Result<u64, E> {
    use std::cmp::Ordering::*;
    let mut a = left.next()?;
    let mut b = right.next()?;
    let mut hits = 0u64;
    while let (Some(x), Some(y)) = (&a, &b) {
        let order = x.prefix.cmp(y.prefix);
        match order {
            Less => visit(Pair::Left(x))?,
            Greater => visit(Pair::Right(y))?,
            Equal => {
                // Each pair contributes at most the count charged to either cursor.
                let shared = x.common_slots(y);
                hits += shared;
                visit(Pair::Both(x, y, shared as usize))?;
            }
        }
        if order != Greater {
            a = left.next()?;
        }
        if order != Less {
            b = right.next()?;
        }
    }
    // Each cursor at None has already verified its aggregate count.
    while let Some(x) = a {
        visit(Pair::Left(&x))?;
        a = left.next()?;
    }
    while let Some(y) = b {
        visit(Pair::Right(&y))?;
        b = right.next()?;
    }
    Ok(hits)
}

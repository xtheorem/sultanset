use super::{Error, Result, Store, intersection::Pair};
use std::result::Result as StdResult;
use std::{convert::Infallible, fmt};
use sultanset::Count;

/// Membership change from the receiver to the argument of [`Store::scan_changes`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    /// Present only in the receiver.
    Removed,
    /// Present only in the argument.
    Added,
}

/// What prevented a change scan from completing.
#[derive(Debug)]
pub enum ScanError<E> {
    /// Domain, handle, storage or validation error.
    Store(Error),
    /// The consumer stopped the scan. Unread rows have not been validated.
    Consumer(E),
}

impl<E> From<Error> for ScanError<E> {
    fn from(error: Error) -> Self {
        Self::Store(error)
    }
}

impl<E: fmt::Display> fmt::Display for ScanError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(e) => write!(f, "store scan failed: {e}"),
            Self::Consumer(e) => write!(f, "change consumer failed: {e}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for ScanError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(e) => Some(e),
            Self::Consumer(e) => Some(e),
        }
    }
}

/// Exact counts and relationships at the time of [`Store::compare`].
/// Left is the receiver and right is its argument. The result owns no
/// keys or handles. Later edits leave it unchanged.
#[derive(Clone, Copy, Debug)]
pub struct StoreComparison {
    left: u64,
    right: u64,
    shared: u64,
}

impl Store {
    /// Compare two open stores in one checked pass. All queries on the
    /// returned comparison use only the three validated counts.
    ///
    /// As with [`Store::intersection_count_with_store`], both domains must
    /// match. Pending changes are visible. Neither store is committed.
    /// On storage failure only the failing handle requires reopening.
    ///
    /// ```
    /// use sultanset::Domain;
    /// use sultanset_store::{Options, Store};
    ///
    /// let dir = tempfile::tempdir().unwrap();
    /// let d = Domain::new(8).unwrap();
    /// let mut old = Store::create(dir.path().join("old"), d, Options::default())?;
    /// let mut new = Store::create(dir.path().join("new"), d, Options::default())?;
    /// old.assign(&[7], true)?;
    /// new.assign(&[7], true)?;
    /// new.assign(&[8], true)?;
    /// let change = old.compare(&mut new)?;
    /// assert!(change.left_is_subset());
    /// assert_eq!(change.right_only_count(), 1.into());
    /// assert_eq!(change.union_count(), 2.into());
    /// # Ok::<(), sultanset_store::Error>(())
    /// ```
    pub fn compare(&mut self, other: &mut Store) -> Result<StoreComparison> {
        self.compare_blocks(other, |_| Ok(()))
    }

    /// Visit every changed key once in ascending numeric order and return
    /// the same summary as [`Store::compare`]. Each big-endian key is
    /// borrowed only for the callback. Neither input is exported or committed.
    ///
    /// Width and declared length must match. Pending edits on both sides
    /// are visible. Stage output until success. A late storage error can
    /// follow any number of callbacks, including the last, and requires
    /// reopening the failing handle. If the callback unwinds, reopen both.
    ///
    /// ```
    /// use sultanset::Domain;
    /// use sultanset_store::{Change, Options, Store};
    /// let dir = tempfile::tempdir().unwrap();
    /// let d = Domain::new(8).unwrap();
    /// let mut old = Store::create(dir.path().join("old"), d, Options::default())?;
    /// let mut new = Store::create(dir.path().join("new"), d, Options::default())?;
    /// old.assign(&[7], true)?;
    /// new.assign(&[3], true)?;
    /// let mut changes = Vec::new();
    /// let summary = old.scan_changes(&mut new, |key, change| changes.push((key[0], change)))?;
    /// assert_eq!(changes, [(3, Change::Added), (7, Change::Removed)]);
    /// assert_eq!(summary.symmetric_difference_count(), 2.into());
    /// # Ok::<(), sultanset_store::Error>(())
    /// ```
    pub fn scan_changes(
        &mut self,
        new: &mut Store,
        mut visit: impl FnMut(&[u8], Change),
    ) -> Result<StoreComparison> {
        self.try_scan_changes(new, |key, change| {
            visit(key, change);
            Ok::<_, Infallible>(())
        })
        .map_err(|e| match e {
            ScanError::Store(error) => error,
            ScanError::Consumer(never) => match never {},
        })
    }

    /// Like [`Store::scan_changes`], but an error from the callback stops
    /// immediately, including within a block. [`ScanError::Consumer`] returns
    /// that error unchanged. Both stores remain usable with their pending
    /// edits. No further keys are visited or rows checked, even if the
    /// callback failed on the last change. Only success certifies both tails.
    /// Keep output provisional until then. A panic still requires reopening both.
    ///
    /// ```
    /// use sultanset::Domain;
    /// use sultanset_store::{Options, ScanError, Store};
    /// let dir = tempfile::tempdir().unwrap();
    /// let d = Domain::new(8).unwrap();
    /// let mut old = Store::create(dir.path().join("old"), d, Options::default())?;
    /// let mut new = Store::create(dir.path().join("new"), d, Options::default())?;
    /// new.assign(&[7], true)?;
    /// let first = old.try_scan_changes(&mut new, |key, _| Err(key.to_vec()));
    /// assert!(matches!(first, Err(ScanError::Consumer(key)) if key == [7]));
    /// assert_eq!(new.sync()?, 1);
    /// # Ok::<(), sultanset_store::Error>(())
    /// ```
    pub fn try_scan_changes<E>(
        &mut self,
        new: &mut Store,
        mut visit: impl FnMut(&[u8], Change) -> StdResult<(), E>,
    ) -> StdResult<StoreComparison, ScanError<E>> {
        self.compare_blocks(new, |pair| {
            match pair {
                Pair::Left(old) => old.try_visit(|key| visit(key, Change::Removed)),
                Pair::Right(new) => new.try_visit(|key| visit(key, Change::Added)),
                Pair::Both(old, new, shared) => {
                    if shared == old.len() && shared == new.len() {
                        return Ok(());
                    }
                    old.try_visit_changes(new, &mut visit)
                }
            }
            .map_err(ScanError::Consumer)
        })
    }

    pub(super) fn compare_blocks<E: From<Error>>(
        &mut self,
        other: &mut Store,
        visit: impl FnMut(Pair<'_>) -> StdResult<(), E>,
    ) -> StdResult<StoreComparison, E> {
        let shared = self.merge_blocks(other, visit)?;
        Ok(StoreComparison {
            left: self.count,
            right: other.count,
            shared,
        })
    }
}

impl StoreComparison {
    /// Members of the left store, including shared keys.
    pub fn left_count(&self) -> Count {
        self.left.into()
    }

    /// Members of the right store, including shared keys.
    pub fn right_count(&self) -> Count {
        self.right.into()
    }

    /// Members present in both stores.
    pub fn intersection_count(&self) -> Count {
        self.shared.into()
    }

    /// Members present in the left store and absent from the right.
    pub fn left_only_count(&self) -> Count {
        (self.left - self.shared).into()
    }

    /// Members present in the right store and absent from the left.
    pub fn right_only_count(&self) -> Count {
        (self.right - self.shared).into()
    }

    /// Members present in either or both stores. Can exceed u64::MAX.
    pub fn union_count(&self) -> Count {
        Count::from_u128(u128::from(self.left) + u128::from(self.right - self.shared))
    }

    /// Members present in exactly one store. Can exceed u64::MAX.
    pub fn symmetric_difference_count(&self) -> Count {
        Count::from_u128(self.difference_len())
    }

    pub(super) fn difference_len(&self) -> u128 {
        u128::from(self.left - self.shared) + u128::from(self.right - self.shared)
    }

    /// Every left member is also in the right store, allowing equality.
    pub fn left_is_subset(&self) -> bool {
        self.shared == self.left
    }

    /// Every right member is also in the left store, allowing equality.
    pub fn right_is_subset(&self) -> bool {
        self.shared == self.right
    }

    /// Both stores contain exactly the same members.
    pub fn is_equal(&self) -> bool {
        self.left_is_subset() && self.right_is_subset()
    }

    /// No common members. Two empty stores are both equal and disjoint.
    pub fn is_disjoint(&self) -> bool {
        self.shared == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_at_store_capacity() {
        let max = u64::MAX;
        let disjoint = StoreComparison {
            left: max,
            right: max,
            shared: 0,
        };
        let union = disjoint.union_count();
        assert_eq!(union.to_string(), "36893488147419103230");
        assert_eq!(union.try_u64(), Err(sultanset::Error::CountOverflow));
        assert_eq!(disjoint.symmetric_difference_count(), union);

        let almost = StoreComparison {
            shared: max - 1,
            ..disjoint
        };
        assert_eq!(almost.union_count().to_string(), "18446744073709551616");
        assert_eq!(almost.symmetric_difference_count(), 2.into());
        assert_eq!(almost.left_only_count(), 1.into());
        assert!(!almost.is_equal());

        let equal = StoreComparison {
            shared: max,
            ..disjoint
        };
        assert_eq!(equal.union_count(), max.into());
        assert_eq!(equal.symmetric_difference_count(), 0.into());
        assert!(equal.is_equal());
    }
}

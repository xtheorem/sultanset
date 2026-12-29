use super::{Format, Store, StoreComparison, compact::Delta, overhead};
use crate::{Error, Result};
use std::fmt;

/// Experimental change files with an event count and checksum.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ChangeFormat {
    /// Flat records, the default for [`Store::publish_changes`].
    Sdc2,
    /// Grouped changes with a pair of maps for large groups.
    Sdc3,
    /// Single maps for large one-way changes.
    Sdc4,
    /// Packed counts and full-key singletons.
    Sdc5,
}

/// Why a mathematical size cannot be used as a publication budget.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ChangeLimit {
    /// The common event-count field would overflow.
    EventCount,
    /// The selected file would exceed the writer's u64 byte limit.
    FileSize,
}

impl fmt::Display for ChangeLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EventCount => "change count exceeds u64",
            Self::FileSize => "change file size exceeds u64",
        })
    }
}
impl std::error::Error for ChangeLimit {}

/// Exact complete file sizes at the time of a single store comparison.
/// No files, locks or keys are retained. Edits can invalidate the prediction
/// even if neither store's committed generation has changed.
#[derive(Clone, Copy, Debug)]
pub struct ChangePlan {
    comparison: StoreComparison,
    flat: u128,
    compact: u128,
    directional: u128,
    packed: u128,
}

impl ChangePlan {
    /// Includes the intersection and both directional change counts.
    pub fn comparison(&self) -> StoreComparison {
        self.comparison
    }

    /// Exact number of additions plus removals, possibly greater than u64::MAX.
    pub fn event_count(&self) -> u128 {
        self.comparison.difference_len()
    }

    /// Mathematical bytes including the domain, count and checksum, even
    /// when the writer's size or event limits would prevent publication.
    pub fn bytes(&self, format: ChangeFormat) -> u128 {
        match format {
            ChangeFormat::Sdc2 => self.flat,
            ChangeFormat::Sdc3 => self.compact,
            ChangeFormat::Sdc4 => self.directional,
            ChangeFormat::Sdc5 => self.packed,
        }
    }

    /// Exact writer budget, checking the event count before the file size.
    /// Compare it to your own limit before attempting publication.
    pub fn publication_bytes(&self, format: ChangeFormat) -> std::result::Result<u64, ChangeLimit> {
        budget(self.event_count(), self.bytes(format))
    }
}

fn budget(events: u128, bytes: u128) -> std::result::Result<u64, ChangeLimit> {
    if events > u128::from(u64::MAX) {
        return Err(ChangeLimit::EventCount);
    }
    u64::try_from(bytes).map_err(|_| ChangeLimit::FileSize)
}

impl Store {
    /// Price SDC2 through SDC5 in one checked merge, with the same domain,
    /// pending edit and recovery semantics as [`Store::compare`]. Uses
    /// constant auxiliary space. No payloads are encoded or files staged.
    /// A subsequent publication performs its own validation and byte checks.
    ///
    /// ```
    /// use sultanset::Domain;
    /// use sultanset_store::{ChangeFormat, Options, Store};
    /// let dir = tempfile::tempdir()?;
    /// let d = Domain::new(1024)?;
    /// let mut old = Store::create(dir.path().join("a"), d, Options::default())?;
    /// let mut new = Store::create(dir.path().join("b"), d, Options::default())?;
    /// new.assign(&[255; 128], true)?;
    /// let plan = old.plan_changes(&mut new)?;
    /// assert_eq!(plan.event_count(), 1);
    /// let bytes = plan.publication_bytes(ChangeFormat::Sdc5)?;
    /// assert_eq!(bytes, 277);
    /// if bytes <= 1024 {
    ///     old.publish_packed_changes(&mut new, dir.path().join("changes"), bytes)?;
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn plan_changes(&mut self, new: &mut Store) -> Result<ChangePlan> {
        let domain = self.domain();
        let k = domain.byte_len();
        let base = u128::from(overhead(domain.length().to_be_bytes().len(), true));
        let mut compact = base;
        let mut directional = base;
        let mut packed = base;
        // Each store contributes at most u64::MAX events. Even one maximum
        // frame per event costs less than 2^76 bytes, including framing.
        let comparison = self.compare_blocks(new, |pair| -> Result<()> {
            let delta = Delta::from_pair(&pair);
            if delta.count() != 0 {
                let add = |sum: u128, format| {
                    sum.checked_add(delta.bytes(format, k) as u128)
                        .ok_or(Error::Overflow)
                };
                compact = add(compact, Format::Compact)?;
                directional = add(directional, Format::Directional)?;
                packed = add(packed, Format::Packed)?;
            }
            Ok(())
        })?;
        let flat = comparison
            .difference_len()
            .checked_mul((k + 1) as u128)
            .and_then(|records| records.checked_add(base))
            .ok_or(Error::Overflow)?;
        Ok(ChangePlan {
            comparison,
            flat,
            compact,
            directional,
            packed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_plan_after_a_late_count_failure() {
        let dir = tempfile::tempdir().unwrap();
        let [mut a, mut b] = ["a", "b"].map(|name| {
            Store::create(
                dir.path().join(name),
                sultanset::Domain::new(8).unwrap(),
                crate::Options::default(),
            )
            .unwrap()
        });
        b.assign(&[3], true).unwrap();
        b.count += 1;
        assert!(matches!(a.plan_changes(&mut b), Err(Error::Corrupt)));
        assert!(matches!(b.sync(), Err(Error::Reopen)));
        assert_eq!(a.generation().unwrap(), 0);
    }

    #[test]
    fn independent_wire_limits() {
        let max = u128::from(u64::MAX);
        assert_eq!(budget(max, max), Ok(u64::MAX));
        assert_eq!(budget(max + 1, max / 2), Err(ChangeLimit::EventCount));
        assert_eq!(budget(max / 2, max + 1), Err(ChangeLimit::FileSize));
        assert_eq!(
            budget(2 * max, 2 * max * 129 + 148),
            Err(ChangeLimit::EventCount)
        );
    }
}

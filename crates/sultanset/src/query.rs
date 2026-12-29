//! One spelling of each common query for both kinds of set.
use crate::{AdaptiveSet, Count, Error, Set};

mod sealed {
    pub trait Sealed {
        fn view(&self) -> super::View<'_>;
    }
}

/// The concrete set behind an [`Operand`].
pub enum View<'a> {
    Set(&'a Set),
    Adaptive(&'a AdaptiveSet),
}

/// Either kind of exact set, for operations that accept both.
///
/// Implemented for [`Set`], [`AdaptiveSet`] and references or standard owning
/// pointers to them. It is sealed, so other types cannot implement it.
///
/// ```
/// use sultanset::{AdaptiveSet, Count, Domain, Error, Operand, Rule, Set};
/// fn odd(stock: &impl Operand) -> Result<Count, Error> {
///     Set::rule(Domain::new(16)?, Rule::Bit(15))?.intersection_count(stock)
/// }
/// let d = Domain::new(16)?;
/// assert_eq!(odd(&AdaptiveSet::from_u64(d, [7, 2, 7])?)?, 1.into());
/// assert_eq!(odd(&Set::from_u64(d, &[7, 2, 7])?)?, 1.into());
/// # Ok::<(), Error>(())
/// ```
pub trait Operand: sealed::Sealed {}

impl sealed::Sealed for Set {
    fn view(&self) -> View<'_> {
        View::Set(self)
    }
}
impl Operand for Set {}

impl sealed::Sealed for AdaptiveSet {
    fn view(&self) -> View<'_> {
        View::Adaptive(self)
    }
}
impl Operand for AdaptiveSet {}

// A generic argument gets no deref coercion. Accept the pointers that used
// to coerce to `&Set`, so callers holding one need no explicit reborrow.
macro_rules! pointers {
    ($($pointer:ty),*) => {$(
        impl<T: Operand + ?Sized> sealed::Sealed for $pointer {
            fn view(&self) -> View<'_> {
                (**self).view()
            }
        }
        impl<T: Operand + ?Sized> Operand for $pointer {}
    )*};
}
pointers!(&T, &mut T, Box<T>, std::rc::Rc<T>, std::sync::Arc<T>);

impl Set {
    /// Stream members from an inclusive endpoint to the end of the domain.
    /// Use `take(n)` to request a bounded page even on a symbolic set.
    pub fn members_from(
        &self,
        start: impl Into<Count>,
    ) -> Result<impl Iterator<Item = Vec<u8>> + '_, Error> {
        self.members(start.into()..self.domain().length())
    }

    /// Check membership of an ordinary integer without truncating it to the
    /// domain width. A value outside the domain is [`Error::OutOfDomain`].
    #[inline]
    pub fn contains_u64(&self, value: u64) -> Result<bool, Error> {
        self.domain.with_u64(value, |key| self.contains_bytes(key))
    }

    /// Count members shared with either kind of set in the same domain.
    ///
    /// Lists are counted without materializing the matching keys, and a list
    /// never expands a symbolic operand. Two symbolic sets build the same
    /// diagram as [`Set::intersection`] and share its limits.
    pub fn intersection_count(&self, other: &impl Operand) -> Result<Count, Error> {
        match other.view() {
            View::Set(other) => self.count_common(other),
            View::Adaptive(other) => other.count_common(self),
        }
    }

    /// Count members strictly below `end`, which may be the domain length.
    /// A member equal to `end` is not counted. Same as [`Set::rank`].
    pub fn count_below(&self, end: impl Into<Count>) -> Result<Count, Error> {
        self.rank(end)
    }

    /// Count members strictly below a fixed-width big-endian key. For a
    /// member this is its zero-based position, the inverse of [`Set::select`].
    /// The domain length is not a key. Pass it to [`Set::count_below`].
    pub fn rank_bytes(&self, key: &[u8]) -> Result<Count, Error> {
        self.domain.check(key)?;
        if self.base.is_none() {
            let listed = self.keys.lower_bound(key);
            return Ok(if self.inverted {
                Count(Count::from_key(key).0 - listed)
            } else {
                Count(listed.into())
            });
        }
        self.rank(Count::from_key(key))
    }
}

impl AdaptiveSet {
    /// Stream members from an inclusive endpoint to the end of the domain.
    /// Use `take(n)` to request a bounded page of the inventory.
    pub fn members_from(
        &self,
        start: impl Into<Count>,
    ) -> Result<impl Iterator<Item = Vec<u8>> + '_, Error> {
        self.members(start.into()..self.domain().length())
    }

    /// Check membership of an ordinary integer without truncating it to the
    /// domain width. A value outside the domain is [`Error::OutOfDomain`].
    #[inline]
    pub fn contains_u64(&self, value: u64) -> Result<bool, Error> {
        self.domain.with_u64(value, |key| self.contains_bytes(key))
    }

    /// Count members shared with either kind of set in the same domain.
    ///
    /// Compressed layouts merge with packed keys or probe the smaller
    /// side, correcting for inversion. Against a rule, each compressed
    /// member is tested. A symbolic operand is never expanded.
    pub fn intersection_count(&self, other: &impl Operand) -> Result<Count, Error> {
        match other.view() {
            View::Set(other) => self.count_common(other),
            View::Adaptive(other) => self.overlap(other),
        }
    }

    /// Count members strictly below `end`, which may be the domain length.
    /// A member equal to `end` is not counted. Same as [`AdaptiveSet::rank`].
    pub fn count_below(&self, end: impl Into<Count>) -> Result<Count, Error> {
        self.rank(end)
    }

    /// Count members strictly below a fixed-width big-endian key. For a
    /// member this is its zero-based position, the inverse of
    /// [`AdaptiveSet::select`]. The domain length is not a key. Pass it to
    /// [`AdaptiveSet::count_below`].
    pub fn rank_bytes(&self, key: &[u8]) -> Result<Count, Error> {
        self.domain.check(key)?;
        Ok(Count(self.rank_valid(key).into()))
    }
}

//! Experimental in-memory exact sets over 1- to 1,024-bit unsigned addresses.
//! Each set owns its edits, shares immutable diagrams and caches an exact count.
//! Binary operations require equal widths and lengths. They return a new set.
//! List diagrams and symbolic combinations have a one-million-node limit.
//! Combinations also limit distinct unresolved node pairs to one million.
//! Diagrams with different bit orders are converted to a common [`Order`].
//! Each attempted conversion is limited to one million steps.
//! Either limit can return [`Error::Capacity`]. Neither bounds total memory.
//!
//! Use [`MutableSet`] for frequent point edits and probes on clustered IDs.
//! Start with [`AdaptiveSet`] for a finite inventory that will only be read.
//! It accepts keys in any order and picks a compact layout. Use [`Set`] for
//! symbolic rules, edits and algebra. Both answer the same queries, and
//! [`intersection_count`](Set::intersection_count) accepts either.
//! ```
//! use sultanset::{AdaptiveSet, Domain, Error, Rule, Set};
//! let domain = Domain::with_len(64, 10)?;
//! let stock = AdaptiveSet::from_u64(domain, [7, 2, 7])?;
//! let odd = Set::rule(domain, Rule::Bit(63))?;
//! assert!(stock.contains_u64(7)?);
//! assert_eq!(stock.count_below(7)?, 1.into());
//! assert_eq!(stock.intersection_count(&odd)?, 1.into());
//! assert_eq!(odd.intersection_count(&stock)?, 1.into());
//! # Ok::<(), Error>(())
//! ```
//!
//! Combine lists and rules over addresses far wider than a machine integer.
//! ```
//! use sultanset::{Domain, Error, Order, Rule, Set};
//! let domain = Domain::new(1024)?;
//! let key = [0x55; 128];
//! let list = Set::packed(domain, &[key, key])?;
//! let equal = Set::symbolic(domain, Rule::EqualHalves, Order::Paired)?;
//! let address = domain.address(&key)?;
//! assert!(list.contains(address)? && equal.contains(address)?);
//! assert_eq!(list.cardinality().try_usize()?, 1);
//! assert_eq!(equal.cardinality().try_usize(), Err(Error::CountOverflow));
//! # Ok::<(), Error>(())
//! ```
//!
//! Import distinct stock and inspect a half-open window within a declared length.
//! ```
//! use sultanset::{Domain, Error, Rule, Set};
//! let d = Domain::with_len(64, 1000)?;
//! let stock = Set::from_u64(d, &[9, 7, 8, 9, 999])?;
//! assert!(stock.runs(0..100)?.eq([7.into()..10.into()]));
//! let odd = Set::rule(d, Rule::Bit(63))?;
//! let filter = stock.filter_by(&odd)?;
//! assert_eq!(filter.counts().allowed_absent, 497.into());
//! assert!(filter.rejected().eq([8u64.to_be_bytes()]));
//! # Ok::<(), Error>(())
//! ```
#![cfg_attr(
    not(all(feature = "simd", target_arch = "x86_64")),
    forbid(unsafe_code)
)]
#![deny(unsafe_code)]

pub mod adaptive;
mod algebra;
mod chunks;
mod count;
pub mod coverage;
mod diagram;
mod domain;
pub mod evolving;
pub mod execution;
mod export;
mod filter;
mod fixed;
mod import;
mod indexed_fixed;
mod packed;
mod prepared32;
mod query;
mod rank;
mod regional_fixed;
#[cfg(feature = "roaring")]
pub mod roaring;
#[cfg(feature = "snapshots")]
pub mod snapshot;
mod wide_sort;
mod widen;

pub use adaptive::AdaptiveSet;
pub use chunks::KeyBuffer;
pub use count::Count;
use diagram::Diagram;
pub use diagram::{Order, Rule};
pub use domain::{Address, Domain};
pub use evolving::MutableSet;
pub use filter::{Filter, FilterCounts};
pub use fixed::FixedSet;
pub use indexed_fixed::IndexedFixedSet;
use packed::Packed;
pub use prepared32::Prepared32;
pub use query::Operand;
pub use regional_fixed::RegionalFixedSet;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
/// A rejected domain, address, conversion or set operation.
#[non_exhaustive]
pub enum Error {
    /// Width is outside 1 through 1,024 bits.
    InvalidWidth,
    /// A key or packed byte buffer has the wrong length.
    WrongLength,
    /// Unused high bits in a key must be zero.
    NonzeroPadding,
    /// Operands differ in width or declared length.
    WrongDomain,
    /// A key is outside the declared domain.
    OutOfDomain,
    /// Range endpoints are reversed or outside the domain.
    InvalidWindow,
    /// The requested output exceeds the member limit.
    OutputLimit,
    /// Filtering requires explicit stock.
    ExpectedList,
    /// An operation requires a plain packed list.
    ExpectedPacked,
    /// The last address has no successor in this domain.
    AddressOverflow,
    /// A count exceeds the logical length.
    CountOutOfRange,
    /// A count cannot fit in the requested machine integer.
    CountOverflow,
    /// Input holds more or fewer keys than its declared count.
    WrongCount,
    /// A key cannot fit in the requested machine integer.
    KeyOverflow,
    /// Sorted input contains a duplicate or descending pair.
    UnsortedKeys,
    /// A variable order must include each logical bit exactly once.
    InvalidOrder,
    /// Equal halves require an even width.
    OddWidth,
    /// The requested bit is outside the address width.
    InvalidBit,
    /// Wide equality requires adjacent pairs.
    UnsupportedOrder,
    /// A size calculation, allocation or diagram work limit was exceeded.
    Capacity,
    /// A decision diagram violated a structural invariant.
    InvalidDiagram,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidWidth => "address width must be between 1 and 1024 bits",
            Self::WrongLength => "key length does not match the address width",
            Self::NonzeroPadding => "unused high bits must be zero",
            Self::WrongDomain => "address widths and logical lengths must agree",
            Self::OutOfDomain => "key must be below the declared length",
            Self::InvalidWindow => "expected start <= end <= domain length",
            Self::OutputLimit => {
                "too many members for the requested limit, narrow the window or stream the keys"
            }
            Self::ExpectedList => "use a finite list as the stock operand",
            Self::ExpectedPacked => "expected a plain packed set",
            Self::AddressOverflow => "no successor in this domain",
            Self::CountOutOfRange => "length or count exceeds the domain",
            Self::CountOverflow => "count does not fit the requested integer type",
            Self::WrongCount => "input does not hold the declared number of keys",
            Self::KeyOverflow => "key does not fit a u64",
            Self::UnsortedKeys => "expected strictly increasing keys",
            Self::InvalidOrder => "each logical bit must occur exactly once",
            Self::OddWidth => "pairing requires an even width",
            Self::InvalidBit => "bit index exceeds the address width",
            Self::UnsupportedOrder => "use adjacent pairs for wide equality",
            Self::Capacity => "requested storage exceeds capacity",
            Self::InvalidDiagram => "invalid decision diagram",
        })
    }
}

impl std::error::Error for Error {}

/// The stored keys toggle membership relative to the optional diagram.
/// With no diagram the base is empty. Inversion is relative to the domain.
#[derive(Clone)]
pub struct Set {
    domain: Domain,
    count: Count,
    base: Option<Arc<Diagram>>,
    inverted: bool,
    keys: Packed,
}

impl std::fmt::Debug for Set {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Set")
            .field("width", &self.domain.width())
            .field("count", &self.count)
            .field("symbolic", &self.base.is_some())
            .field("inverted", &self.inverted)
            .finish_non_exhaustive()
    }
}

impl Set {
    /// Import ordinary 64-bit integers using the domain's fixed-width encoding.
    pub fn from_u64(domain: Domain, values: &[u64]) -> Result<Self, Error> {
        Self::from_packed(domain, Packed::integers(domain, values)?)
    }

    /// Import strictly increasing integers without a sorting buffer.
    pub fn from_sorted_u64(domain: Domain, values: &[u64]) -> Result<Self, Error> {
        if values.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(Error::UnsortedKeys);
        }
        Self::from_packed(domain, Packed::sorted_integers(domain, values)?)
    }

    /// Use paired order for equality and natural order for other rules.
    pub fn rule(domain: Domain, rule: Rule) -> Result<Self, Error> {
        let order = if matches!(rule, Rule::EqualHalves) {
            Order::Paired
        } else {
            Order::Natural
        };
        Self::symbolic(domain, rule, order)
    }

    /// Sort and deduplicate fixed-width unsigned big-endian keys.
    pub fn packed(domain: Domain, keys: &[impl AsRef<[u8]>]) -> Result<Self, Error> {
        // Wide random keys are expensive to gather from a sorted pointer
        // array. Sort the destination in place instead. This stages all input
        // bytes including duplicates, even when the final set is small.
        if domain.byte_len() == 128 {
            return Self::from_sorted_bytes(domain, domain.sorted_keys(keys)?);
        }
        Self::from_packed(domain, Packed::new(domain, domain.validate(keys)?)?)
    }

    /// Consume an unsorted vector of fixed-width big-endian keys, reusing
    /// the allocation for sorting and dropping duplicates. Width, padding
    /// and any clipped length are still checked against the runtime domain.
    pub fn from_arrays<const N: usize>(
        domain: Domain,
        mut keys: Vec<[u8; N]>,
    ) -> Result<Self, Error> {
        if domain.byte_len() != N {
            return Err(Error::WrongLength);
        }
        for key in &keys {
            domain.check(key)?;
        }
        keys.sort_unstable();
        keys.dedup();
        Self::from_sorted_bytes(domain, keys.into_flattened())
    }

    /// Take ownership of a strictly increasing sequence of fixed-width
    /// big-endian keys. Each key occupies [`Domain::byte_len`] bytes with
    /// zero high padding. An empty buffer represents the empty set.
    ///
    /// This reuses the input allocation (including spare capacity). Partial
    /// keys, duplicates, descending keys and keys outside the domain are
    /// errors. Use [`Set::packed`] to sort and deduplicate arbitrary input.
    ///
    /// ```
    /// use sultanset::{Domain, Set};
    /// let d = Domain::with_len(9, 300)?;
    /// let s = Set::from_sorted_bytes(d, vec![0, 7, 1, 0, 1, 43])?;
    /// assert_eq!(s.to_u64_vec(3)?, [7, 256, 299]);
    /// # Ok::<(), sultanset::Error>(())
    /// ```
    pub fn from_sorted_bytes(domain: Domain, bytes: Vec<u8>) -> Result<Self, Error> {
        Self::from_packed(domain, Packed::checked_bytes(domain, bytes)?)
    }

    fn from_packed(domain: Domain, packed: Packed) -> Result<Self, Error> {
        let count = Count::checked(domain, packed.len(domain).into())?;
        Ok(Self {
            domain,
            count,
            base: None,
            inverted: false,
            keys: packed,
        })
    }

    /// Build a reduced decision diagram of a finite list. Limited to one million nodes, including terminals.
    pub fn diagram(
        domain: Domain,
        keys: &[impl AsRef<[u8]>],
        order: Order<'_>,
    ) -> Result<Self, Error> {
        let diagram = Diagram::list(domain, domain.validate(keys)?, order)?;
        Self::from_diagram(domain, diagram)
    }

    /// Construct a rule without enumerating its members.
    pub fn symbolic(domain: Domain, rule: Rule, order: Order<'_>) -> Result<Self, Error> {
        Self::from_diagram(domain, Diagram::rule(domain, rule, order)?)
    }

    fn from_diagram(domain: Domain, diagram: Diagram) -> Result<Self, Error> {
        let count = diagram.count(domain)?;
        Ok(Self {
            domain,
            count,
            base: Some(Arc::new(diagram)),
            inverted: false,
            keys: Packed::default(),
        })
    }

    /// The width and logical length shared by all members.
    pub fn domain(&self) -> Domain {
        self.domain
    }

    /// Borrow the cached exact member count, including edits.
    pub fn cardinality(&self) -> &Count {
        &self.count
    }

    /// Check membership of a validated address from the same domain.
    pub fn contains(&self, address: Address<'_>) -> Result<bool, Error> {
        if address.domain() != self.domain {
            return Err(Error::WrongDomain);
        }
        Ok(self.contains_valid(address.as_bytes()))
    }

    fn base_value(&self, key: &[u8]) -> bool {
        self.inverted ^ self.base.as_ref().is_some_and(|d| d.contains(key))
    }

    fn contains_valid(&self, key: &[u8]) -> bool {
        self.base_value(key) ^ self.keys.contains(key)
    }

    /// Validate a fixed-width big-endian key and check membership.
    pub fn contains_bytes(&self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        Ok(self.contains_valid(key))
    }
}

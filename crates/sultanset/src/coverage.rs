//! Exact coverage of typed fields by an inventory.
//!
//! A [`Schema`] names the bit fields of a key. [`Case`]s say which rows are
//! required. A [`Requirement`] counts the required rows an inventory lacks
//! and lists the first few, without expanding the rule or the inventory.
//!
//! ```
//! use sultanset::{AdaptiveSet, coverage::{Case, Error, Field, Schema, Value}};
//! let schema = Schema::new([
//!     Field::choice("os", ["linux", "mac", "windows"]),
//!     Field::flag("ipv6"),
//!     Field::uint("seed", 61),
//! ])?;
//! // Every seed on Linux, and the first thousand elsewhere.
//! let need = schema.require([
//!     Case::new().choice("os", "linux"),
//!     Case::new().range("seed", 0..1000),
//! ])?;
//! let tested = schema.key(&["mac".into(), true.into(), Value::Uint(0)])?;
//! let stock = AdaptiveSet::from_keys(schema.domain(), [tested])?;
//! let report = need.coverage(&stock)?;
//! assert_eq!(report.required.to_string(), "4611686018427391904");
//! assert_eq!(report.covered, 1.into());
//! let gaps = need.first_missing(&stock, 100)?;
//! assert_eq!(gaps.len(), 100);
//! assert_eq!(schema.row(&gaps[0])?[0], ("os", Value::Choice("linux")));
//! # Ok::<(), Error>(())
//! ```
use crate::{Count, Domain, Operand, query::View};
use num_bigint::BigUint;
use std::{cmp::Ordering, collections::HashSet, fmt, ops::Bound, ops::RangeBounds, sync::Arc};

mod rule;
mod scan;
use rule::{Graph, Ranges};
use scan::{Checker, Next, Rows};

/// Ranges examined for an inventory that is itself a rule. Finite lists
/// need no such limit, since their length bounds the work.
const MAX_STEPS: u128 = 1_000_000;

/// Members outside the rule passed over one by one before searching the
/// inventory for the next required row.
const MAX_SKIPS: u32 = 16;

/// Most rows searched one by one before trying to merge again.
const MAX_PROBES: u32 = 1 << 10;

/// A rejected schema, case, row or coverage query.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// A schema needs at least one field.
    NoFields,
    /// Unsigned fields hold 1 through 128 bits.
    InvalidField(String),
    /// Field names and the labels within a field must be distinct.
    Duplicate(String),
    /// No field has this name.
    UnknownField(String),
    /// The field has no such label.
    UnknownLabel {
        /// Field name.
        field: String,
        /// The label given.
        label: String,
    },
    /// The value is of another type than the field.
    WrongType(String),
    /// The value does not fit the field.
    OutOfRange(String),
    /// A row needs one value per field.
    WrongRow,
    /// At least one case is needed. An empty case requires every valid row.
    NoCases,
    /// Overlapping cases exceeded the work limit while compiling.
    RuleTooLarge,
    /// The rule and a symbolic inventory are both too fragmented to compare.
    TooManyRanges,
    /// The underlying set operation failed.
    Set(crate::Error),
}

impl From<crate::Error> for Error {
    fn from(e: crate::Error) -> Self {
        Self::Set(e)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoFields => f.write_str("a schema needs at least one field"),
            Self::InvalidField(n) => write!(
                f,
                "field {n:?} needs 1 to 128 bits, or at least one label. Split a wider value into several fields"
            ),
            Self::Duplicate(n) => write!(f, "{n:?} appears twice"),
            Self::UnknownField(n) => write!(f, "no field named {n:?}"),
            Self::UnknownLabel { field, label } => {
                write!(f, "field {field:?} has no label {label:?}")
            }
            Self::WrongType(n) => write!(f, "value has the wrong type for field {n:?}"),
            Self::OutOfRange(n) => write!(f, "value does not fit field {n:?}"),
            Self::WrongRow => f.write_str("a row needs exactly one value per field"),
            Self::NoCases => {
                f.write_str("give at least one case. An empty case requires every valid row")
            }
            Self::RuleTooLarge => f.write_str(
                "rule exceeds the compilation limit. Use fewer cases or values, or put shared fields first",
            ),
            Self::TooManyRanges => f.write_str(
                "too many separate ranges to compare with a symbolic set. Narrow the rule or use a finite inventory",
            ),
            Self::Set(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Set(e) => Some(e),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
enum Kind {
    Uint,
    Flag,
    Choice(Vec<String>),
}

/// A named field of a [`Schema`].
#[derive(Clone, Debug)]
pub struct Field {
    name: String,
    width: usize,
    kind: Kind,
}

impl Field {
    /// An unsigned integer of 1 through 128 bits.
    pub fn uint(name: impl Into<String>, width: usize) -> Self {
        Self {
            name: name.into(),
            width,
            kind: Kind::Uint,
        }
    }

    /// One bit, false before true.
    pub fn flag(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            width: 1,
            kind: Kind::Flag,
        }
    }

    /// One of the labels, stored as its position in the fewest whole bits.
    /// Unused bit patterns are invalid rows and are never required.
    pub fn choice<S: Into<String>>(
        name: impl Into<String>,
        labels: impl IntoIterator<Item = S>,
    ) -> Self {
        let labels: Vec<String> = labels.into_iter().map(Into::into).collect();
        let width = match labels.len() {
            0 => 0,
            n => (usize::BITS - (n - 1).leading_zeros()).max(1) as usize,
        };
        Self {
            name: name.into(),
            width,
            kind: Kind::Choice(labels),
        }
    }

    /// Bits occupied in the key.
    pub fn width(&self) -> usize {
        self.width
    }

    /// The name used in cases.
    pub fn name(&self) -> &str {
        &self.name
    }

    fn code(&self, value: Value<'_>) -> Result<u128, Error> {
        match (&self.kind, value) {
            (Kind::Uint, Value::Uint(n)) if self.width == 128 || n >> self.width == 0 => Ok(n),
            (Kind::Uint, Value::Uint(_)) => Err(Error::OutOfRange(self.name.clone())),
            (Kind::Flag, Value::Flag(b)) => Ok(b.into()),
            (Kind::Choice(labels), Value::Choice(label)) => labels
                .iter()
                .position(|l| l == label)
                .map(|i| i as u128)
                .ok_or_else(|| Error::UnknownLabel {
                    field: self.name.clone(),
                    label: label.into(),
                }),
            _ => Err(Error::WrongType(self.name.clone())),
        }
    }
}

/// A field value. Convert from `u128`, `bool` or a label.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Value<'a> {
    /// An unsigned integer.
    Uint(u128),
    /// A flag.
    Flag(bool),
    /// A label of a choice field.
    Choice(&'a str),
}

impl From<u128> for Value<'_> {
    fn from(n: u128) -> Self {
        Self::Uint(n)
    }
}
impl From<bool> for Value<'_> {
    fn from(b: bool) -> Self {
        Self::Flag(b)
    }
}
impl<'a> From<&'a str> for Value<'a> {
    fn from(s: &'a str) -> Self {
        Self::Choice(s)
    }
}

/// Position of a field in a big-endian key.
#[derive(Clone, Copy)]
struct Slot {
    /// Bits to its right.
    shift: usize,
    width: usize,
    last: u128,
}

impl Slot {
    fn read(&self, key: &[u8]) -> u128 {
        let end = key.len() - self.shift / 8;
        let bit = self.shift % 8;
        let start = end.saturating_sub(16);
        let mut low = [0; 16];
        low[16 - (end - start)..].copy_from_slice(&key[start..end]);
        let mut value = u128::from_be_bytes(low) >> bit;
        if bit + self.width > 128 {
            value |= u128::from(key[start - 1]) << (128 - bit);
        }
        value & (u128::MAX >> (128 - self.width))
    }

    /// Replace the field in a key.
    fn write(&self, key: &mut [u8], mut value: u128) {
        let (mut bit, mut left) = (self.shift, self.width);
        while left > 0 {
            let (at, low) = (key.len() - 1 - bit / 8, bit % 8);
            let take = (8 - low).min(left);
            let mask = (0xff >> (8 - take)) << low;
            key[at] = key[at] & !mask | (value as u8) << low & mask;
            value >>= take;
            bit += take;
            left -= take;
        }
    }

    /// Set or clear every bit to the right of the field.
    fn fill(&self, key: &mut [u8], ones: bool) {
        let (bytes, bits) = (self.shift / 8, self.shift % 8);
        let end = key.len() - bytes;
        key[end..].fill(if ones { 0xff } else { 0 });
        if bits > 0 {
            let mask = 0xff >> (8 - bits);
            key[end - 1] = if ones {
                key[end - 1] | mask
            } else {
                key[end - 1] & !mask
            };
        }
    }
}

/// Named fields packed into one key, the first in the most significant bits.
/// Ascending keys therefore sort rows by the first field, then the next.
#[derive(Clone)]
pub struct Schema {
    domain: Domain,
    fields: Arc<[Field]>,
    slots: Arc<[Slot]>,
}

impl fmt::Debug for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Schema")
            .field("domain", &self.domain)
            .field("fields", &self.fields)
            .finish()
    }
}

impl Schema {
    /// Pack the fields without gaps. Their widths sum to at most 1,024 bits.
    pub fn new(fields: impl IntoIterator<Item = Field>) -> Result<Self, Error> {
        let fields: Vec<Field> = fields.into_iter().collect();
        if fields.is_empty() {
            return Err(Error::NoFields);
        }
        let mut names = HashSet::new();
        let mut width = 0usize;
        for field in &fields {
            if !names.insert(&field.name) {
                return Err(Error::Duplicate(field.name.clone()));
            }
            if !(1..=128).contains(&field.width) {
                return Err(Error::InvalidField(field.name.clone()));
            }
            if let Kind::Choice(labels) = &field.kind {
                let mut seen = HashSet::new();
                if let Some(label) = labels.iter().find(|l| !seen.insert(*l)) {
                    return Err(Error::Duplicate(label.clone()));
                }
            }
            width = width.saturating_add(field.width);
        }
        let domain = Domain::new(width)?;
        let mut shift = width;
        let slots = fields
            .iter()
            .map(|field| {
                shift -= field.width;
                Slot {
                    shift,
                    width: field.width,
                    last: match &field.kind {
                        Kind::Choice(labels) => labels.len() as u128 - 1,
                        _ => u128::MAX >> (128 - field.width),
                    },
                }
            })
            .collect();
        Ok(Self {
            domain,
            fields: fields.into(),
            slots,
        })
    }

    /// Keep only keys below `length`. Inventories must declare the same length.
    pub fn with_len(&self, length: impl Into<Count>) -> Result<Self, Error> {
        Ok(Self {
            domain: Domain::with_len(self.domain.width(), length)?,
            ..self.clone()
        })
    }

    /// The domain an inventory of these rows must use.
    pub fn domain(&self) -> Domain {
        self.domain
    }

    /// Fields from most to least significant.
    pub fn fields(&self) -> &[Field] {
        &self.fields
    }

    /// Encode one value per field, in schema order.
    pub fn key(&self, row: &[Value<'_>]) -> Result<Vec<u8>, Error> {
        if row.len() != self.fields.len() {
            return Err(Error::WrongRow);
        }
        let mut n = BigUint::ZERO;
        for (field, &value) in self.fields.iter().zip(row) {
            n = (n << field.width) + field.code(value)?;
        }
        let key = Count(n).key(self.domain.byte_len());
        self.domain.check(&key)?;
        Ok(key)
    }

    /// Decode a key into field names and values.
    pub fn row(&self, key: &[u8]) -> Result<Vec<(&str, Value<'_>)>, Error> {
        self.domain.check(key)?;
        self.fields
            .iter()
            .zip(&*self.slots)
            .map(|(field, slot)| {
                let n = slot.read(key);
                let value = match &field.kind {
                    Kind::Uint => Value::Uint(n),
                    Kind::Flag => Value::Flag(n == 1),
                    Kind::Choice(labels) => Value::Choice(
                        labels
                            .get(n as usize)
                            .ok_or_else(|| Error::OutOfRange(field.name.clone()))?,
                    ),
                };
                Ok((field.name.as_str(), value))
            })
            .collect()
    }

    /// Require the rows matching any of the cases.
    pub fn require(&self, cases: impl IntoIterator<Item = Case>) -> Result<Requirement, Error> {
        self.require_except(cases, [])
    }

    /// Require the rows matching any case in `cases` and none in `excluded`.
    ///
    /// Compiling uses bounded work. Many cases that constrain different
    /// fields can return [`Error::RuleTooLarge`], before any inventory is read.
    pub fn require_except(
        &self,
        cases: impl IntoIterator<Item = Case>,
        excluded: impl IntoIterator<Item = Case>,
    ) -> Result<Requirement, Error> {
        // Charge dense case slots and explicit values before resolving.
        // The graph has its own separate state and edge work budget.
        let mut left = 1usize << 20;
        let mut resolve = |case: Case| {
            left = left
                .checked_sub(self.fields.len())
                .ok_or(Error::RuleTooLarge)?;
            for (_, test) in &case.tests {
                let n = match test {
                    Test::Values(values) => values.len(),
                    Test::Range(..) => 1,
                };
                left = left.checked_sub(n).ok_or(Error::RuleTooLarge)?;
            }
            self.resolve(case)
        };
        let cases = cases
            .into_iter()
            .map(&mut resolve)
            .collect::<Result<Vec<_>, _>>()?;
        if cases.is_empty() {
            return Err(Error::NoCases);
        }
        let excluded = excluded
            .into_iter()
            .map(resolve)
            .collect::<Result<Vec<_>, _>>()?;
        let graph = Graph::new(&self.slots, &cases, &excluded)?;
        let (count, segments) = if self.domain.full_width() {
            (graph.count(), graph.segments())
        } else {
            graph.below(
                &self.slots,
                &self.domain.length().key(self.domain.byte_len()),
            )
        };
        Ok(Requirement {
            schema: self.clone(),
            graph: Arc::new(graph),
            count: Count(count),
            segments,
        })
    }

    fn resolve(&self, case: Case) -> Result<Vec<Ranges>, Error> {
        let mut out: Vec<Ranges> = vec![None; self.fields.len()];
        for (name, test) in case.tests {
            let i = self
                .fields
                .iter()
                .position(|f| f.name == name)
                .ok_or_else(|| Error::UnknownField(name.clone()))?;
            let (field, last) = (&self.fields[i], self.slots[i].last);
            let ranges = match test {
                Test::Range(lo, end) => {
                    if !matches!(field.kind, Kind::Uint) {
                        return Err(Error::WrongType(name));
                    }
                    let hi = match end {
                        End::At(hi) => Some(hi),
                        End::Open => Some(last),
                        End::Never => None,
                    };
                    match (lo, hi) {
                        (None, _) if matches!(end, End::Open) => {
                            return Err(Error::OutOfRange(name));
                        }
                        (Some(lo), _) if matches!(end, End::Open) && lo > last => {
                            return Err(Error::OutOfRange(name));
                        }
                        (Some(lo), Some(hi)) if lo <= hi => {
                            if hi > last {
                                return Err(Error::OutOfRange(name));
                            }
                            vec![(lo, hi)]
                        }
                        _ => Vec::new(),
                    }
                }
                Test::Values(values) => {
                    let mut codes = values
                        .iter()
                        .map(|v| field.code(v.borrow()))
                        .collect::<Result<Vec<_>, _>>()?;
                    codes.sort_unstable();
                    codes.dedup();
                    let mut runs: Vec<(u128, u128)> = Vec::new();
                    for n in codes {
                        match runs.last_mut() {
                            Some(run) if run.1 + 1 == n => run.1 = n,
                            _ => runs.push((n, n)),
                        }
                    }
                    runs
                }
            };
            out[i] = Some(match out[i].take() {
                None => ranges,
                Some(old) => intersect(&old, &ranges),
            });
        }
        // A test that accepts every value is no test at all.
        for (ranges, slot) in out.iter_mut().zip(&*self.slots) {
            if ranges.as_deref() == Some(&[(0, slot.last)]) {
                *ranges = None;
            }
        }
        Ok(out)
    }
}

fn intersect(a: &[(u128, u128)], b: &[(u128, u128)]) -> Vec<(u128, u128)> {
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
        let (lo, hi) = (x.0.max(y.0), x.1.min(y.1));
        if lo <= hi {
            out.push((lo, hi));
        }
        if x.1 < y.1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

#[derive(Clone, Debug)]
enum Owned {
    Uint(u128),
    Flag(bool),
    Choice(String),
}

impl Owned {
    fn borrow(&self) -> Value<'_> {
        match self {
            Self::Uint(n) => Value::Uint(*n),
            Self::Flag(b) => Value::Flag(*b),
            Self::Choice(s) => Value::Choice(s),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum End {
    /// Inclusive.
    At(u128),
    /// The largest value of the field.
    Open,
    /// Below zero, so the range is empty.
    Never,
}

#[derive(Clone, Debug)]
enum Test {
    /// The first value, or `None` past the largest integer, and the end.
    Range(Option<u128>, End),
    Values(Vec<Owned>),
}

/// Field tests that must all hold. Fields left out accept every valid value.
/// Repeating a field narrows it. Names and types are checked by
/// [`Schema::require`].
#[derive(Clone, Debug, Default)]
pub struct Case {
    tests: Vec<(String, Test)>,
}

impl Case {
    /// Accept every valid row.
    pub fn new() -> Self {
        Self::default()
    }

    fn values(mut self, field: impl Into<String>, values: Vec<Owned>) -> Self {
        self.tests.push((field.into(), Test::Values(values)));
        self
    }

    /// Match one integer.
    pub fn uint(self, field: impl Into<String>, value: u128) -> Self {
        self.values(field, vec![Owned::Uint(value)])
    }

    /// Match any of these integers.
    pub fn uints(self, field: impl Into<String>, values: impl IntoIterator<Item = u128>) -> Self {
        self.values(field, values.into_iter().map(Owned::Uint).collect())
    }

    /// Match a contiguous range such as `0..1000`, `5..=9` or `7..`.
    /// A bounded end past the field is an error. An empty range matches nothing.
    pub fn range(mut self, field: impl Into<String>, range: impl RangeBounds<u128>) -> Self {
        let lo = match range.start_bound() {
            Bound::Included(&n) => Some(n),
            Bound::Excluded(&n) => n.checked_add(1),
            Bound::Unbounded => Some(0),
        };
        let hi = match range.end_bound() {
            Bound::Included(&n) => End::At(n),
            Bound::Excluded(&n) => n.checked_sub(1).map_or(End::Never, End::At),
            Bound::Unbounded => End::Open,
        };
        self.tests.push((field.into(), Test::Range(lo, hi)));
        self
    }

    /// Match a flag.
    pub fn flag(self, field: impl Into<String>, value: bool) -> Self {
        self.values(field, vec![Owned::Flag(value)])
    }

    /// Match one label.
    pub fn choice(self, field: impl Into<String>, label: impl Into<String>) -> Self {
        self.values(field, vec![Owned::Choice(label.into())])
    }

    /// Match any of these labels.
    pub fn choices<S: Into<String>>(
        self,
        field: impl Into<String>,
        labels: impl IntoIterator<Item = S>,
    ) -> Self {
        let labels = labels.into_iter().map(|s| Owned::Choice(s.into()));
        self.values(field, labels.collect())
    }
}

/// Exact counts from [`Requirement::coverage`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Coverage {
    /// Rows the rule asks for.
    pub required: Count,
    /// Required rows in the inventory.
    pub covered: Count,
    /// Required rows absent from the inventory.
    pub missing: Count,
    /// Inventory members the rule does not ask for, including invalid rows.
    pub extra: Count,
}

/// A compiled rule over the rows of a [`Schema`]. Clones share the rule.
#[derive(Clone)]
pub struct Requirement {
    schema: Schema,
    graph: Arc<Graph>,
    segments: u128,
    count: Count,
}

impl fmt::Debug for Requirement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Requirement")
            .field("count", &self.count)
            .field("nodes", &self.graph.nodes())
            .finish_non_exhaustive()
    }
}

impl Requirement {
    /// The schema whose rows are required.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// Exact number of required rows.
    pub fn cardinality(&self) -> &Count {
        &self.count
    }

    /// Whether the rule asks for this row.
    pub fn contains_bytes(&self, key: &[u8]) -> Result<bool, Error> {
        self.schema.domain.check(key)?;
        Ok(self.graph.contains(&self.schema.slots, key))
    }

    /// Count required, covered, missing and extra rows.
    ///
    /// Takes the cheaper of testing each inventory member and counting the
    /// inventory within each range of the rule. Neither side is expanded
    /// into another buffer. A symbolic [`Set`](crate::Set) has no member
    /// list to test, so a rule or inventory needing more than a million
    /// steps returns [`Error::TooManyRanges`].
    pub fn coverage(&self, stock: &impl Operand) -> Result<Coverage, Error> {
        let stock = Stock::new(self, stock.view())?;
        let held = stock.cardinality();
        let segments = self.segments;
        // A range costs two ranks. A member costs at most one descent.
        let covered =
            if BigUint::from(segments) * stock.range_cost() < held.0 && segments <= MAX_STEPS {
                self.by_range(&stock)?
            } else {
                self.by_member(&stock)?
            };
        Ok(Coverage {
            required: self.count.clone(),
            missing: Count(&self.count.0 - &covered),
            extra: Count(&held.0 - &covered),
            covered: Count(covered),
        })
    }

    /// Test each member of a finite inventory against the rule.
    fn by_member(&self, stock: &Stock<'_>) -> Result<BigUint, Error> {
        let mut rule = Checker::new(&self.graph, &self.schema.slots, stock.1);
        let mut accept = |key: &[u8]| rule.accepts(key);
        Ok(match stock.0 {
            View::Adaptive(s) => s.count_ordered(accept).into(),
            View::Set(s) => match s.packed_keys() {
                Ok(keys) => keys.filter(|key| accept(key)).count().into(),
                Err(_) if stock.cardinality().0 <= BigUint::from(MAX_STEPS) => {
                    let keys = s.members(self.schema.domain.all())?;
                    keys.filter(|key| accept(key)).count().into()
                }
                Err(_) if self.segments <= MAX_STEPS => self.by_range(stock)?,
                Err(_) => return Err(Error::TooManyRanges),
            },
        })
    }

    fn by_range(&self, stock: &Stock<'_>) -> Result<BigUint, Error> {
        let mut total = BigUint::ZERO;
        for (start, end) in self.ranges() {
            total += stock.within(&start, &end)?;
        }
        Ok(total)
    }

    /// Rule ranges clipped to the domain, in ascending order.
    fn ranges(&self) -> impl Iterator<Item = (BigUint, BigUint)> + '_ {
        let length = self.schema.domain.length().0;
        self.graph
            .iter(&self.schema.slots)
            .map_while(move |(start, end)| {
                (start < length).then(|| {
                    let end = end.min(length.clone());
                    (start, end)
                })
            })
    }

    /// Up to `limit` missing rows, in ascending key order.
    ///
    /// Stops once it has enough and needs no count first. Long contiguous
    /// runs can be skipped by counting. Repeating patterns may instead
    /// visit individual keys while merging with a finite inventory.
    pub fn first_missing(&self, stock: &impl Operand, limit: usize) -> Result<Vec<Vec<u8>>, Error> {
        let stock = Stock::new(self, stock.view())?;
        let mut out = Vec::new();
        if limit == 0 {
            return Ok(out);
        }
        let max_rows = isize::MAX as usize / std::mem::size_of::<Vec<u8>>();
        if limit > max_rows && self.count.0 > &stock.cardinality().0 + max_rows {
            return Err(crate::Error::OutputLimit.into());
        }
        let finite = stock.finite();
        let mut push = |key: Vec<u8>| {
            out.try_reserve(1).map_err(|_| crate::Error::Capacity)?;
            out.push(key);
            Ok::<_, Error>(out.len() == limit)
        };
        let length = self.schema.domain.length().0;
        let last = (length != BigUint::ZERO).then(|| Count(length - 1u8).key(stock.1));
        // Runs no longer than a range count is worth are checked key by key.
        // Only a finite list, whose length bounds the work, may join ranges.
        let walk = self.graph.walk(&self.schema.slots, last, finite);
        let steps = if finite { u128::MAX } else { MAX_STEPS };
        let mut rows = Rows::new(walk, stock.1, stock.range_cost() as u64, steps);
        let merge = stock.sorted_list();
        let mut exhausted = false;
        // After a merge that met too few required rows, search for the next
        // ones. Double their number each time, so that an inventory of
        // mostly unrelated members costs little more than searching alone.
        let (mut probes, mut backoff) = (0, MAX_SKIPS);
        let mut next = rows.advance();
        loop {
            match next {
                Next::End => return Ok(out),
                Next::Limit => return Err(Error::TooManyRanges),
                Next::Key if merge && !exhausted && probes == 0 => {
                    // Merge with the members from here on. Stop at a long
                    // run, a full page or a stretch of unrelated members.
                    let start = rows.key.clone();
                    let (mut skips, mut met, mut done) = (0, 0u32, Ok(false));
                    exhausted = stock.visit_from(&start, |member| {
                        loop {
                            match rows.compare(member) {
                                Ordering::Less => {
                                    skips += 1;
                                    return skips <= MAX_SKIPS;
                                }
                                Ordering::Equal => {
                                    skips = 0;
                                    met = met.saturating_add(1);
                                    next = rows.advance();
                                    return matches!(next, Next::Key);
                                }
                                Ordering::Greater => {
                                    done = push(rows.key.clone());
                                    if !matches!(done, Ok(false)) {
                                        return false;
                                    }
                                    next = rows.advance();
                                    if !matches!(next, Next::Key) {
                                        return false;
                                    }
                                }
                            }
                        }
                    });
                    if done? {
                        return Ok(out);
                    }
                    if met > MAX_SKIPS {
                        backoff = MAX_SKIPS;
                    } else if skips > MAX_SKIPS {
                        probes = backoff;
                        backoff = (2 * backoff).min(MAX_PROBES);
                    }
                }
                Next::Key => {
                    if (exhausted || !stock.has(&rows.key)?) && push(rows.key.clone())? {
                        return Ok(out);
                    }
                    probes = probes.saturating_sub(1);
                    next = rows.advance();
                }
                Next::Run => {
                    let mut at = BigUint::from_bytes_be(&rows.key);
                    let end = BigUint::from_bytes_be(&rows.hi) + 1u8;
                    let mut covered = stock.within(&at, &end)?;
                    while at < end {
                        if &end - &at == covered {
                            break;
                        }
                        if covered != BigUint::ZERO && stock.contains(&at)? {
                            let next = stock.run_end(&at, &end)?;
                            covered -= &next - &at;
                            at = next;
                            continue;
                        }
                        if push(stock.key(&at))? {
                            return Ok(out);
                        }
                        at += 1u8;
                    }
                    next = rows.advance();
                }
            }
        }
    }

    /// Every missing row, or [`crate::Error::OutputLimit`] if there are
    /// more than `limit`. Use [`Self::first_missing`] for a partial list.
    pub fn missing(&self, stock: &impl Operand, limit: usize) -> Result<Vec<Vec<u8>>, Error> {
        let held = Stock::new(self, stock.view())?;
        // Even perfect overlap cannot remove more than the inventory holds.
        // A huge requested limit cannot make a Vec larger than isize::MAX.
        let limit = limit.min(isize::MAX as usize / std::mem::size_of::<Vec<u8>>());
        if self.count.0 > &held.cardinality().0 + limit {
            return Err(crate::Error::OutputLimit.into());
        }
        let rows = self.first_missing(stock, limit + 1)?;
        if rows.len() > limit {
            return Err(crate::Error::OutputLimit.into());
        }
        Ok(rows)
    }
}

/// An inventory in the same domain as the rule.
struct Stock<'a>(View<'a>, usize);

impl<'a> Stock<'a> {
    fn new(rule: &Requirement, view: View<'a>) -> Result<Self, Error> {
        let domain = match view {
            View::Set(s) => s.domain(),
            View::Adaptive(s) => s.domain(),
        };
        if domain != rule.schema.domain {
            return Err(crate::Error::WrongDomain.into());
        }
        Ok(Self(view, domain.byte_len()))
    }

    fn cardinality(&self) -> &Count {
        match self.0 {
            View::Set(s) => s.cardinality(),
            View::Adaptive(s) => s.cardinality(),
        }
    }

    /// Member tests that cost about as much as counting one range, which
    /// takes two ranks. A rank searches a sorted list but reads up to half
    /// of a bitmap. Two workloads put the price of a range between 1/275
    /// and 1/2063 of a member test per retained byte. The low end keeps
    /// more rules on the range route. On one workload a range of a list took as
    /// long as 180 to 580 tests of consecutive members. The fixed part is well
    /// below that, since ranks of a small inventory are cheaper. Members of a rule
    /// or regional directory are found by search and keep the old price.
    fn range_cost(&self) -> usize {
        use crate::adaptive::Layout::{Dense, DenseExceptions};
        match self.0 {
            View::Adaptive(s) if matches!(s.layout(), Dense | DenseExceptions) => {
                64 + s.retained_bytes() / 2048
            }
            _ if self.sorted_list() => 64,
            _ => 8,
        }
    }

    fn finite(&self) -> bool {
        match self.0 {
            View::Set(s) => s.packed_keys().is_ok(),
            View::Adaptive(_) => true,
        }
    }

    /// Whether members come in order faster than a search finds each one.
    /// A bitmap answers a probe directly.
    fn sorted_list(&self) -> bool {
        use crate::adaptive::Layout::{MaskedExceptions, MaskedList, Packed, Projected};
        match self.0 {
            View::Set(_) => self.finite(),
            View::Adaptive(s) => matches!(
                s.layout(),
                Packed | Projected | MaskedList | MaskedExceptions
            ),
        }
    }

    /// Visit members of a finite inventory from `start` on, in order, until
    /// `visit` returns false. Returns whether the members ran out first.
    fn visit_from(&self, start: &[u8], mut visit: impl FnMut(&[u8]) -> bool) -> bool {
        match self.0 {
            View::Set(s) => {
                let from = s.keys.lower_bound(start) * self.1;
                s.keys.as_bytes()[from..].chunks_exact(self.1).all(visit)
            }
            View::Adaptive(s) => s.visit_from(start, &mut visit),
        }
    }

    fn key(&self, n: &BigUint) -> Vec<u8> {
        Count(n.clone()).key(self.1)
    }

    fn contains(&self, n: &BigUint) -> Result<bool, crate::Error> {
        self.has(&self.key(n))
    }

    fn has(&self, key: &[u8]) -> Result<bool, crate::Error> {
        match self.0 {
            View::Set(s) => s.contains_bytes(key),
            View::Adaptive(s) => s.contains_bytes(key),
        }
    }

    /// Members in a nonempty half-open range.
    fn within(&self, start: &BigUint, end: &BigUint) -> Result<BigUint, crate::Error> {
        let range = Count(start.clone())..Count(end.clone());
        Ok(match self.0 {
            View::Set(s) => s.range_count(range)?.0,
            View::Adaptive(s) => s.rank(range.end)?.0 - s.rank(range.start)?.0,
        })
    }

    /// The first absent key after a present one, or `end`. Doubles the
    /// distance and then bisects, using counts alone.
    fn run_end(&self, at: &BigUint, end: &BigUint) -> Result<BigUint, crate::Error> {
        let mut good = at + 1u8;
        let mut step = BigUint::from(1u8);
        let mut bad = loop {
            if &good == end {
                return Ok(good);
            }
            let next = (&good + &step).min(end.clone());
            if self.within(&good, &next)? != &next - &good {
                break next;
            }
            good = next;
            step <<= 1;
        };
        // Everything below `good` is present. Something below `bad` is not.
        while &good + 1u8 < bad {
            let middle = (&good + &bad) >> 1usize;
            if self.within(&good, &middle)? == &middle - &good {
                good = middle;
            } else {
                bad = middle;
            }
        }
        Ok(good)
    }
}

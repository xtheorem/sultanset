//! Integer sets for CPython. All set operations use the Rust library.
#![forbid(unsafe_code)]
use core_set::{
    Count, Domain, Error, KeyBuffer, Rule, Set,
    adaptive::{AdaptiveSet, Decision, Layout, Options, Search},
    roaring,
};
use num_bigint::{BigInt, BigUint};
use pyo3::{
    exceptions::{PyMemoryError, PyOverflowError, PyTypeError, PyValueError},
    prelude::*,
    sync::PyOnceLock,
    types::{PyBool, PyByteArray, PyBytes, PyInt, PyList, PyMemoryView, PyString, PyTuple},
};
use std::borrow::Cow;
mod builder;
mod coverage;
mod execution;
mod fixed;
mod mutable;
mod policy;
mod roaring_view;
mod snapshot_view;
mod snapshots;

pyo3::create_exception!(
    sultanset,
    ImportRefused,
    PyValueError,
    "The requested storage policy could not be satisfied."
);

fn wire_error(e: roaring::Error) -> PyErr {
    match e {
        roaring::Error::Limit => PyOverflowError::new_err(e.to_string()),
        roaring::Error::Allocation => PyMemoryError::new_err(e.to_string()),
        _ => PyValueError::new_err(e.to_string()),
    }
}

fn error(e: Error) -> PyErr {
    match e {
        Error::Capacity => PyMemoryError::new_err(e.to_string()),
        Error::OutputLimit | Error::CountOverflow => PyOverflowError::new_err(e.to_string()),
        _ => PyValueError::new_err(e.to_string()),
    }
}

fn integer(value: &Bound<'_, PyAny>, name: &str) -> PyResult<BigUint> {
    if value.is_instance_of::<PyBool>() {
        return Err(PyTypeError::new_err(format!(
            "{name} must be an integer, not bool"
        )));
    }
    // Preserve exceptions from __index__, including OverflowError. Only a
    // successfully converted negative integer is a domain error here.
    value
        .extract::<BigInt>()?
        .try_into()
        .map_err(|_| PyValueError::new_err(format!("{name} must be nonnegative")))
}

fn worker_cap(value: Option<&Bound<'_, PyAny>>) -> PyResult<std::num::NonZeroUsize> {
    let cap = value
        .map(|v| size(v, "max_workers"))
        .transpose()?
        .unwrap_or(usize::MAX);
    std::num::NonZeroUsize::new(cap)
        .ok_or_else(|| PyValueError::new_err("max_workers must be positive"))
}

fn size(value: &Bound<'_, PyAny>, name: &str) -> PyResult<usize> {
    usize::try_from(integer(value, name)?)
        .map_err(|_| PyOverflowError::new_err(format!("{name} exceeds platform size")))
}

// A Python bound may be larger than the machine. A tiny actual result
// should still succeed. No list of this many BigUints can fit in a Vec.
const MAX_LIST: usize = isize::MAX as usize / std::mem::size_of::<BigUint>();
fn output_limit(value: &Bound<'_, PyAny>) -> PyResult<usize> {
    upper_bound(value, "limit")
}

fn upper_bound(value: &Bound<'_, PyAny>, name: &str) -> PyResult<usize> {
    Ok(usize::try_from(integer(value, name)?).unwrap_or(usize::MAX))
}

fn number(count: &Count) -> BigUint {
    BigUint::from_bytes_be(&count.to_be_bytes())
}

fn endpoint(d: Domain, value: &Bound<'_, PyAny>) -> PyResult<Count> {
    Count::from_be_bytes(d, &integer(value, "endpoint")?.to_bytes_be()).map_err(error)
}

fn domain(width: &Bound<'_, PyAny>, length: Option<&Bound<'_, PyAny>>) -> PyResult<Domain> {
    let width =
        usize::try_from(integer(width, "width")?).map_err(|_| error(Error::InvalidWidth))?;
    let d = Domain::new(width).map_err(error)?;
    match length {
        None => Ok(d),
        Some(end) => Domain::with_len(d.width(), endpoint(d, end)?).map_err(error),
    }
}

fn key(d: Domain, value: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
    let n = integer(value, "key")?;
    if n.bits() > d.width() as u64 {
        return Err(error(Error::OutOfDomain));
    }
    let mut bytes = n.to_bytes_le();
    bytes.resize(d.byte_len(), 0);
    bytes.reverse();
    Ok(bytes)
}

/// Whether a plain int fits sixteen bytes. Asking first costs one
/// comparison. A refused conversion would raise and discard an exception.
fn fits_u128(value: &Bound<'_, PyAny>) -> bool {
    static LAST: PyOnceLock<Py<PyInt>> = PyOnceLock::new();
    let py = value.py();
    let last = LAST.get_or_init(py, || {
        let Ok(n) = u128::MAX.into_pyobject(py);
        n.unbind()
    });
    value.le(last.bind(py)).unwrap_or(false)
}

/// Run `f` on the fixed-width key of a Python integer.
///
/// A plain int skips the arbitrary-precision conversion and its heap
/// buffers. It is read into a machine integer when it fits one, and a
/// wider key comes from `int.to_bytes`. The general path rejects bool,
/// reads int subclasses by value and calls other objects' `__index__`
/// once. It also handles anything the shortcut or `f` refuses, so every error is
/// the one `key` and `f` would report without the shortcut.
fn with_key<R>(
    d: Domain,
    value: &Bound<'_, PyAny>,
    mut f: impl FnMut(&[u8]) -> Result<R, Error>,
) -> PyResult<R> {
    let stride = d.byte_len();
    if value.is_exact_instance_of::<PyInt>() {
        let word = if stride <= 8 {
            value.extract::<u64>().ok().map(u128::from)
        } else if stride <= 16 || fits_u128(value) {
            value.extract::<u128>().ok()
        } else {
            None
        };
        let done = match word {
            Some(n) if stride <= 16 => (stride == 16 || n >> (8 * stride) == 0)
                .then(|| f(&n.to_be_bytes()[16 - stride..]).ok())
                .flatten(),
            Some(n) => {
                let mut wide = [0; 128];
                wide[stride - 16..stride].copy_from_slice(&n.to_be_bytes());
                f(&wide[..stride]).ok()
            }
            // Big-endian is the default byte order from Python 3.11.
            None if stride > 16 => value
                .call_method1(pyo3::intern!(value.py(), "to_bytes"), (stride,))
                .ok()
                .and_then(|k| f(k.cast::<PyBytes>().ok()?.as_bytes()).ok()),
            None => None,
        };
        if let Some(result) = done {
            return Ok(result);
        }
    }
    f(&key(d, value)?).map_err(error)
}

/// Chunks this large are copied and checked without the GIL. Releasing it
/// for smaller ones can cost more than the work.
const DETACH: usize = 1 << 18;

/// Largest buffer reserved before the first key is read.
const RESERVE: usize = 1 << 26;

/// Plain ints of one size in a row before the next is taken to match.
const SETTLED: i32 = 32;

/// Packs one batch of integer keys as fixed-width big-endian bytes.
///
/// A plain int is accepted here without asking the domain about each key.
/// It is a key exactly when it is below the length, so one that fits
/// sixteen bytes is compared with the largest such key. Everything else,
/// and every refusal, goes to `with_key`, which reports the error.
struct Packer<'py> {
    limit: usize,
    d: Domain,
    stride: usize,
    /// The largest key, or the largest sixteen-byte value when that is
    /// smaller. `None` when the domain is empty.
    last: Option<u128>,
    /// The key length as the argument of `int.to_bytes`.
    size: Bound<'py, PyInt>,
    /// Plain ints seen in a row that fit sixteen bytes, or minus those
    /// that did not, up to `SETTLED` either way. Only wider domains count.
    run: i32,
    /// The last plain int converted by `int.to_bytes` and where its key
    /// starts in `out`.
    anchor: Option<Bound<'py, PyAny>>,
    at: usize,
    /// Ints converted that way in a row that matched the one before above
    /// the low sixteen bytes, up to `SETTLED`. Negative after a wrong guess.
    near: i32,
    out: Vec<u8>,
}

impl<'py> Packer<'py> {
    fn new(py: Python<'py>, d: Domain) -> Self {
        let length = number(&d.length());
        let Ok(size) = d.byte_len().into_pyobject(py);
        Self {
            d,
            limit: usize::MAX,
            stride: d.byte_len(),
            last: (length.bits() != 0).then(|| u128::try_from(length - 1u8).unwrap_or(u128::MAX)),
            size,
            run: 0,
            anchor: None,
            at: 0,
            near: 0,
            out: Vec::new(),
        }
    }

    /// A refused reservation only loses the head start.
    fn expect(&mut self, keys: usize) {
        let bytes = keys
            .saturating_mul(self.stride)
            .min(RESERVE)
            .min(self.limit);
        let _ = self.out.try_reserve_exact(bytes);
    }

    fn push(&mut self, item: &Bound<'py, PyAny>) -> PyResult<()> {
        if self.limit - self.out.len() < self.stride {
            return Err(ImportRefused::new_err("batch exceeds max_batch_bytes"));
        }
        self.out
            .try_reserve(self.stride)
            .map_err(|_| error(Error::Capacity))?;
        if item.is_exact_instance_of::<PyInt>() && self.plain(item) {
            return Ok(());
        }
        let (d, out) = (self.d, &mut self.out);
        with_key(d, item, |k| {
            d.address(k)?;
            out.extend_from_slice(k);
            Ok(())
        })
    }

    /// Write a plain int that is a key. `false` leaves the buffer as it was.
    fn plain(&mut self, item: &Bound<'py, PyAny>) -> bool {
        let (stride, out) = (self.stride, &mut self.out);
        let Some(last) = self.last else {
            return false;
        };
        if stride <= 8 {
            return match item.extract::<u64>() {
                Ok(n) if u128::from(n) <= last => {
                    match stride {
                        4 => out.extend_from_slice(&(n as u32).to_be_bytes()),
                        8 => out.extend_from_slice(&n.to_be_bytes()),
                        _ => out.extend_from_slice(&n.to_be_bytes()[8 - stride..]),
                    }
                    true
                }
                _ => false,
            };
        }
        // A settled run skips the comparison: small ints are read at once
        // and wide ones are not asked whether they are small.
        if stride <= 16 || self.run >= SETTLED || (self.run > -SETTLED && fits_u128(item)) {
            match item.extract::<u128>() {
                Ok(n) => {
                    if stride > 16 {
                        self.run = (self.run.max(0) + 1).min(SETTLED);
                    }
                    if n > last {
                        return false;
                    }
                    out.resize(out.len() + stride.saturating_sub(16), 0);
                    out.extend_from_slice(&n.to_be_bytes()[16usize.saturating_sub(stride)..]);
                    return true;
                }
                // Only a settled run of small ints reaches here with a
                // wide one. Otherwise the int is negative or no key.
                Err(_) if stride <= 16 || self.run < SETTLED => return false,
                Err(_) => {}
            }
        }
        // A neighbour of the last int converted the long way differs from
        // it only in the low sixteen bytes, so one exclusive-or gives the
        // difference and the rest is copied from that key.
        if self.near >= 2
            && let Some(anchor) = &self.anchor
        {
            let low = item.bitxor(anchor).and_then(|x| x.extract::<u128>());
            if let Ok(low) = low {
                let start = out.len();
                out.extend_from_within(self.at..self.at + stride);
                let k = &mut out[start..];
                for (byte, x) in k[stride - 16..].iter_mut().zip(low.to_be_bytes()) {
                    *byte ^= x;
                }
                if self.d.address(k).is_err() {
                    out.truncate(start);
                    return false;
                }
                self.near = (self.near + 1).min(SETTLED);
                self.run = (self.run.min(0) - 1).max(-SETTLED);
                return true;
            }
            // A wrong guess is paid for by a long run of right ones.
            self.near = -SETTLED;
        }
        // Big-endian is the default byte order from Python 3.11.
        let name = pyo3::intern!(item.py(), "to_bytes");
        let Ok(bytes) = item.call_method1(name, (&self.size,)) else {
            return false;
        };
        let Ok(bytes) = bytes.cast::<PyBytes>() else {
            return false;
        };
        let k = bytes.as_bytes();
        if self.d.address(k).is_err() {
            return false;
        }
        let start = out.len();
        out.extend_from_slice(k);
        let high = stride - 16;
        // A small int converted the long way starts a run of its own.
        self.run = if k[..high] == [0; 128][..high] {
            1
        } else {
            (self.run.min(0) - 1).max(-SETTLED)
        };
        self.near = if self.anchor.is_some() && out[self.at..self.at + high] == k[..high] {
            (self.near + 1).min(SETTLED)
        } else {
            self.near.min(0)
        };
        self.anchor = Some(item.clone());
        self.at = start;
        true
    }
}

/// Text or one encoded buffer, whose items are never keys or chunks.
fn is_buffer(value: &Bound<'_, PyAny>) -> bool {
    value.is_instance_of::<PyBytes>()
        || value.is_instance_of::<PyByteArray>()
        || value.is_instance_of::<PyMemoryView>()
        || value.is_instance_of::<PyString>()
}

/// Validate integer keys in input order and pack them as fixed-width
/// big-endian bytes. The first bad key raises what `key in set` would.
/// Text and encoded buffers are refused, naming the method that reads them.
fn pack(d: Domain, keys: &Bound<'_, PyAny>, encoded: &str) -> PyResult<Vec<u8>> {
    pack_limited(d, keys, encoded, usize::MAX)
}

fn pack_limited(
    d: Domain,
    keys: &Bound<'_, PyAny>,
    encoded: &str,
    limit: usize,
) -> PyResult<Vec<u8>> {
    if is_buffer(keys) {
        return Err(PyTypeError::new_err(format!(
            "expected integer keys. Use {encoded} for encoded input"
        )));
    }
    let py = keys.py();
    let mut packer = Packer::new(py, d);
    packer.limit = limit;
    // Only a built-in list or tuple has a size that is free to read and
    // true. No other `__len__` is called. Past the cap the buffer grows as
    // keys arrive. Both are read in place, in the order `iter` gives.
    if let Ok(list) = keys.cast_exact::<PyList>() {
        packer.expect(list.len());
        let mut done = 0;
        // A key's `__index__` may edit the list. The borrowed iterator
        // stops at the length it started with and at any shorter one.
        // Python's also reads items appended meanwhile, so ask again.
        while done < list.len() {
            for item in list.iter().skip(done) {
                if done % 4096 == 4095 {
                    py.check_signals()?;
                }
                done += 1;
                packer.push(&item)?;
            }
        }
    } else if let Ok(tuple) = keys.cast_exact::<PyTuple>() {
        packer.expect(tuple.len());
        for (i, item) in tuple.iter_borrowed().enumerate() {
            if i % 4096 == 4095 {
                py.check_signals()?;
            }
            packer.push(&item)?;
        }
    } else {
        for (i, item) in keys.try_iter()?.enumerate() {
            if i % 4096 == 4095 {
                py.check_signals()?;
            }
            packer.push(&item?)?;
        }
    }
    Ok(packer.out)
}

const LAYOUTS: &[(&str, Layout)] = &[
    ("packed", Layout::Packed),
    ("projected", Layout::Projected),
    ("masked_list", Layout::MaskedList),
    ("dense", Layout::Dense),
    ("masked_exceptions", Layout::MaskedExceptions),
    ("dense_exceptions", Layout::DenseExceptions),
    ("regional", Layout::Regional),
];

fn empty() -> Py<PyAny> {
    Python::attach(|py| PyTuple::empty(py).into_any().unbind())
}

enum Storage {
    Finite(AdaptiveSet),
    General(Set),
}

/// Immutable exact integers in [0, length), with 1 to 1024 address bits.
/// Ordinary input is sorted and deduplicated. Use from_sorted_bytes for strict import.
/// Keys support __index__ except bool. Out-of-domain membership raises ValueError.
/// max_bytes bounds sorted input and layout buffers during import, excluding
/// collection and sorting. Use search to widen the search or layout to force
/// a representation. Finite algebra stores full-width result keys. Prefer
/// intersection_count for counts. Symbolic algebra can hit diagram limits.
#[pyclass(name = "Set", module = "sultanset", frozen)]
struct PySet(Storage);

type Offers = std::collections::BTreeMap<&'static str, (Option<usize>, String)>;

impl PySet {
    fn rule(py: Python<'_>, d: Domain, rule: Rule) -> PyResult<Self> {
        py.detach(move || Set::rule(d, rule))
            .map(|s| Self(Storage::General(s)))
            .map_err(error)
    }

    fn import_sorted(
        py: Python<'_>,
        data: &Bound<'_, PyBytes>,
        width: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
        max_bytes: Option<&Bound<'_, PyAny>>,
        layout: Option<&str>,
        search: Option<&str>,
    ) -> PyResult<(Self, core_set::adaptive::Selection)> {
        let d = domain(width, length)?;
        let options = policy::parse(max_bytes, layout, search)?;
        let max_bytes = options.max_bytes;
        let input = data.as_bytes();
        py.detach(move || {
            if input.len() > max_bytes {
                d.validate_sorted_bytes(input).map_err(error)?;
                return Err(ImportRefused::new_err(format!(
                    "{} input bytes exceed max_bytes={max_bytes}",
                    input.len()
                )));
            }
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(input.len())
                .map_err(|_| error(Error::Capacity))?;
            bytes.extend_from_slice(input);
            policy::import(d, bytes, options)
        })
    }

    fn sorted_buffer(&self, n: usize) -> Result<Vec<u8>, Error> {
        match &self.0 {
            Storage::Finite(s) => s.to_sorted_bytes(n),
            Storage::General(s) => {
                let count = s
                    .cardinality()
                    .try_usize()
                    .map_err(|_| Error::OutputLimit)?;
                if count > n {
                    return Err(Error::OutputLimit);
                }
                let mut out = Vec::new();
                out.try_reserve_exact(
                    count
                        .checked_mul(self.domain().byte_len())
                        .ok_or(Error::Capacity)?,
                )
                .map_err(|_| Error::Capacity)?;
                for key in s.members(self.domain().all())? {
                    out.extend_from_slice(&key);
                }
                Ok(out)
            }
        }
    }

    fn domain(&self) -> Domain {
        match &self.0 {
            Storage::Finite(s) => s.domain(),
            Storage::General(s) => s.domain(),
        }
    }
    fn count(&self) -> &Count {
        match &self.0 {
            Storage::Finite(s) => s.cardinality(),
            Storage::General(s) => s.cardinality(),
        }
    }
    fn general(&self) -> Result<Cow<'_, Set>, Error> {
        match &self.0 {
            Storage::Finite(s) => s.to_packed(usize::MAX).map(Cow::Owned),
            Storage::General(s) => Ok(Cow::Borrowed(s)),
        }
    }
    fn algebra(
        &self,
        other: &Self,
        op: fn(&Set, &Set) -> Result<Set, Error>,
        finite: fn(&AdaptiveSet, &AdaptiveSet) -> Result<Set, Error>,
    ) -> Result<Self, Error> {
        if let (Storage::Finite(a), Storage::Finite(b)) = (&self.0, &other.0) {
            return finite(a, b).map(|s| Self(Storage::General(s)));
        }
        if self.domain() != other.domain() {
            return Err(Error::WrongDomain);
        }
        Ok(Self(Storage::General(op(
            self.general()?.as_ref(),
            other.general()?.as_ref(),
        )?)))
    }
    fn overlap(&self, other: &Self) -> Result<Count, Error> {
        match (&self.0, &other.0) {
            (Storage::Finite(a), Storage::Finite(b)) => a.intersection_count(b),
            (Storage::General(a), Storage::General(b)) => a.intersection_count(b),
            (Storage::Finite(a), Storage::General(b))
            | (Storage::General(b), Storage::Finite(a)) => a.intersection_count(b),
        }
    }
    /// Containment, or proper containment when `strict`. A domain mismatch
    /// is reported first. Sizes then settle what they can, so those answers
    /// never count an intersection or meet its limits.
    fn within(&self, py: Python<'_>, other: &Self, strict: bool) -> PyResult<bool> {
        if self.domain() != other.domain() {
            return Err(error(Error::WrongDomain));
        }
        let (mine, theirs) = (self.count(), other.count());
        if mine > theirs || (strict && mine == theirs) {
            return Ok(false);
        }
        if mine == &0u64.into() || std::ptr::eq(self, other) {
            return Ok(true);
        }
        py.detach(|| self.overlap(other))
            .map(|n| &n == mine)
            .map_err(error)
    }
    /// One answer per fixed-width key, in input order.
    fn lookups(&self, keys: &[u8]) -> Result<Vec<bool>, Error> {
        let stride = self.domain().byte_len();
        let mut answers = Vec::new();
        answers
            .try_reserve_exact(keys.len() / stride)
            .map_err(|_| Error::Capacity)?;
        match &self.0 {
            Storage::Finite(s) => {
                for k in keys.chunks_exact(stride) {
                    answers.push(s.contains_bytes(k)?);
                }
            }
            Storage::General(s) => {
                for k in keys.chunks_exact(stride) {
                    answers.push(s.contains_bytes(k)?);
                }
            }
        }
        Ok(answers)
    }
    fn page(
        &self,
        start: Count,
        stop: Count,
        limit: usize,
        strict: bool,
    ) -> PyResult<Vec<BigUint>> {
        if start > stop {
            return Err(error(Error::InvalidWindow));
        }
        let n = if strict {
            let count = match &self.0 {
                Storage::Finite(s) => {
                    number(&s.count_below(stop.clone()).map_err(error)?)
                        - number(&s.count_below(start.clone()).map_err(error)?)
                }
                Storage::General(s) => {
                    number(&s.range_count(start.clone()..stop.clone()).map_err(error)?)
                }
            };
            if count > BigUint::from(limit) {
                return Err(error(Error::OutputLimit));
            }
            usize::try_from(count).map_err(|_| error(Error::OutputLimit))?
        } else {
            self.count().try_usize().unwrap_or(usize::MAX).min(limit)
        };
        if n > MAX_LIST {
            return Err(error(Error::OutputLimit));
        }
        let mut values = Vec::new();
        values
            .try_reserve_exact(n)
            .map_err(|_| error(Error::Capacity))?;
        if n == 0 {
            return Ok(values);
        }
        let range = start..stop;
        let stream: Box<dyn Iterator<Item = Vec<u8>> + '_> = match &self.0 {
            Storage::Finite(s) => Box::new(s.members(range).map_err(error)?),
            Storage::General(s) => Box::new(s.members(range).map_err(error)?),
        };
        for (i, bytes) in stream.take(n).enumerate() {
            if i % 4096 == 4095 {
                Python::attach(|py| py.check_signals())?;
            }
            values.push(BigUint::from_bytes_be(&bytes));
        }
        Ok(values)
    }
}

#[pymethods]
impl PySet {
    #[new]
    #[pyo3(signature=(iterable=empty(), *, width, length=None, max_workers=None, max_bytes=None, layout=None, search=None), text_signature="(iterable=(), *, width, length=None, max_workers=None, max_bytes=None, layout=None, search=None)")]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        iterable: Py<PyAny>,
        width: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
        max_workers: Option<&Bound<'_, PyAny>>,
        max_bytes: Option<&Bound<'_, PyAny>>,
        layout: Option<&str>,
        search: Option<&str>,
    ) -> PyResult<Self> {
        let d = domain(width, length)?;
        let options = policy::parse(max_bytes, layout, search)?;
        let cap = worker_cap(max_workers)?;
        let keys = pack(d, iterable.bind(py), "Set.from_sorted_bytes")?;
        py.detach(move || policy::build(d, d.sort_bytes_with_max_workers(keys, cap), options))
    }

    /// Import concatenated fixed-width big-endian keys in any order.
    /// max_workers caps wide-key sorting, including the calling thread.
    #[staticmethod]
    #[pyo3(signature=(data, *, width, length=None, max_workers=None, max_bytes=None, layout=None, search=None))]
    #[allow(clippy::too_many_arguments)]
    fn from_bytes(
        py: Python<'_>,
        data: &Bound<'_, PyBytes>,
        width: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
        max_workers: Option<&Bound<'_, PyAny>>,
        max_bytes: Option<&Bound<'_, PyAny>>,
        layout: Option<&str>,
        search: Option<&str>,
    ) -> PyResult<Self> {
        let d = domain(width, length)?;
        let options = policy::parse(max_bytes, layout, search)?;
        let cap = worker_cap(max_workers)?;
        let input = data.as_bytes();
        py.detach(move || {
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(input.len())
                .map_err(|_| error(Error::Capacity))?;
            bytes.extend_from_slice(input);
            policy::build(d, d.sort_bytes_with_max_workers(bytes, cap), options)
        })
    }

    /// Import a stream of bytes objects holding concatenated fixed-width
    /// big-endian keys in any order. Chunks may be empty or split a key.
    /// count is the exact number of keys including duplicates. It reserves
    /// the whole input buffer up front, so give it when it is known.
    /// Invalid keys and excess input are refused as each chunk arrives.
    /// max_workers caps wide-key sorting, including the calling thread.
    #[staticmethod]
    #[pyo3(signature=(chunks, *, width, count=None, length=None, max_workers=None, max_bytes=None, layout=None, search=None))]
    #[allow(clippy::too_many_arguments)]
    fn from_byte_chunks(
        py: Python<'_>,
        chunks: &Bound<'_, PyAny>,
        width: &Bound<'_, PyAny>,
        count: Option<&Bound<'_, PyAny>>,
        length: Option<&Bound<'_, PyAny>>,
        max_workers: Option<&Bound<'_, PyAny>>,
        max_bytes: Option<&Bound<'_, PyAny>>,
        layout: Option<&str>,
        search: Option<&str>,
    ) -> PyResult<Self> {
        let d = domain(width, length)?;
        let options = policy::parse(max_bytes, layout, search)?;
        let cap = worker_cap(max_workers)?;
        let count = count.map(|v| size(v, "count")).transpose()?;
        if is_buffer(chunks) {
            return Err(PyTypeError::new_err(
                "expected an iterable of bytes. Use Set.from_bytes for one bytes object",
            ));
        }
        let mut keys = match count {
            Some(n) => KeyBuffer::with_count(d, n).map_err(error)?,
            None => KeyBuffer::new(d),
        };
        for chunk in chunks.try_iter()? {
            let chunk = chunk?;
            let Ok(chunk) = chunk.cast::<PyBytes>() else {
                return Err(PyTypeError::new_err(format!(
                    "chunks must be bytes, not {}",
                    chunk.get_type().name()?
                )));
            };
            // Immutable, and kept alive by `chunk` while detached.
            let bytes = chunk.as_bytes();
            if bytes.len() < DETACH {
                keys.push(bytes)
            } else {
                py.detach(|| keys.push(bytes))
            }
            .map_err(error)?;
            py.check_signals()?;
        }
        py.detach(move || policy::build(d, keys.finish_with_max_workers(cap), options))
    }

    /// Create and sync a new experimental SSNP file. Defaults limit both
    /// the frame and expanded keys to 64 MiB. A write failure may leave a
    /// partial file. This does not sync the directory or replace a store.
    #[pyo3(signature=(path, *, max_bytes=None, max_key_bytes=None))]
    fn save(
        &self,
        py: Python<'_>,
        path: std::path::PathBuf,
        max_bytes: Option<&Bound<'_, PyAny>>,
        max_key_bytes: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let limits = snapshots::limits(max_bytes, max_key_bytes)?;
        py.detach(move || snapshots::save(self, &path, limits))
    }

    /// Read a finite SSNP file into an indexed, read-only snapshot.
    /// The encoded data stays in memory. No full member list is built.
    /// Use load for rules and complements.
    #[staticmethod]
    #[pyo3(signature=(path, *, max_bytes=None, max_index_bytes=None))]
    fn open(
        py: Python<'_>,
        path: std::path::PathBuf,
        max_bytes: Option<&Bound<'_, PyAny>>,
        max_index_bytes: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<snapshot_view::SnapshotView> {
        let limits = snapshot_view::limits(max_bytes, max_index_bytes)?;
        py.detach(move || snapshot_view::open(&path, limits))
    }

    /// Restore one SSNP file. Finite inventories return packed, regardless
    /// of the original layout. Frame and expanded keys each default to 64 MiB.
    #[staticmethod]
    #[pyo3(signature=(path, *, max_bytes=None, max_key_bytes=None))]
    fn load(
        py: Python<'_>,
        path: std::path::PathBuf,
        max_bytes: Option<&Bound<'_, PyAny>>,
        max_key_bytes: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let limits = snapshots::limits(max_bytes, max_key_bytes)?;
        py.detach(move || snapshots::load(&path, limits))
    }

    /// Import one portable Roaring bitmap with explicit wire and expansion limits.
    #[staticmethod]
    #[pyo3(signature=(data, *, width, max_members, max_bytes))]
    fn from_roaring(
        py: Python<'_>,
        data: &Bound<'_, PyBytes>,
        width: &Bound<'_, PyAny>,
        max_members: &Bound<'_, PyAny>,
        max_bytes: &Bound<'_, PyAny>,
    ) -> PyResult<Self> {
        let decode = match domain(width, None)?.width() {
            32 => roaring::decode32,
            64 => roaring::decode64,
            _ => return Err(wire_error(roaring::Error::WrongDomain)),
        };
        let members = upper_bound(max_members, "max_members")?;
        let bytes = upper_bound(max_bytes, "max_bytes")?;
        let data = data.as_bytes();
        let set = py
            .detach(|| decode(data, members, bytes))
            .map_err(wire_error)?;
        Ok(Self(Storage::Finite(set)))
    }

    /// Export full-domain unsigned 32- or 64-bit members, including bounded algebra results.
    #[pyo3(signature=(*, max_members, max_bytes))]
    fn to_roaring<'py>(
        &self,
        py: Python<'py>,
        max_members: &Bound<'_, PyAny>,
        max_bytes: &Bound<'_, PyAny>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let members = upper_bound(max_members, "max_members")?;
        let bytes = upper_bound(max_bytes, "max_bytes")?;
        let d = self.domain();
        let encode = match d.width() {
            32 => roaring::encode32,
            64 => roaring::encode64,
            _ => return Err(wire_error(roaring::Error::WrongDomain)),
        };
        let wire = py.detach(|| {
            let expanded;
            let inventory = match &self.0 {
                Storage::Finite(set) => set,
                Storage::General(_) => {
                    roaring::check_export(d, self.count(), members, bytes).map_err(wire_error)?;
                    let sorted = self.sorted_buffer(members).map_err(error)?;
                    let options = Options {
                        force: Some(Layout::Packed),
                        ..Default::default()
                    };
                    expanded = AdaptiveSet::from_sorted_bytes(d, sorted, options).map_err(error)?;
                    &expanded
                }
            };
            encode(inventory, members, bytes).map_err(wire_error)
        })?;
        PyBytes::new_with(py, wire.len(), |out| {
            out.copy_from_slice(&wire);
            Ok(())
        })
    }

    /// Import immutable, strictly ascending fixed-width big-endian bytes.
    /// max_bytes covers the Rust import buffers. The Python input stays yours.
    #[staticmethod]
    #[pyo3(signature=(data, *, width, length=None, max_bytes=None, layout=None, search=None))]
    fn from_sorted_bytes(
        py: Python<'_>,
        data: &Bound<'_, PyBytes>,
        width: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
        max_bytes: Option<&Bound<'_, PyAny>>,
        layout: Option<&str>,
        search: Option<&str>,
    ) -> PyResult<Self> {
        Self::import_sorted(py, data, width, length, max_bytes, layout, search).map(|(set, _)| set)
    }

    /// Strict sorted import plus a mapping from each layout to
    /// (logical buffer bytes or None, decision). Costs exclude temporary storage.
    #[staticmethod]
    #[pyo3(signature=(data, *, width, length=None, max_bytes=None, layout=None, search=None))]
    fn from_sorted_bytes_explained(
        py: Python<'_>,
        data: &Bound<'_, PyBytes>,
        width: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
        max_bytes: Option<&Bound<'_, PyAny>>,
        layout: Option<&str>,
        search: Option<&str>,
    ) -> PyResult<(Self, Offers)> {
        let (set, report) =
            Self::import_sorted(py, data, width, length, max_bytes, layout, search)?;
        let offers = report
            .offers()
            .iter()
            .map(|offer| {
                let name = LAYOUTS
                    .iter()
                    .find(|(_, layout)| *layout == offer.layout)
                    .map_or("other", |x| x.0);
                (name, (offer.bytes, format!("{:?}", offer.decision)))
            })
            .collect();
        Ok((set, offers))
    }

    /// The integers with an odd number of set bits, represented symbolically.
    #[staticmethod]
    #[pyo3(signature=(*,width,length=None))]
    fn odd_parity(
        py: Python<'_>,
        width: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        Self::rule(py, domain(width, length)?, Rule::OddParity)
    }
    /// Every integer in the declared universe, without listing its members.
    #[staticmethod]
    #[pyo3(signature=(*,width,length=None))]
    fn full(
        py: Python<'_>,
        width: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        Self::rule(py, domain(width, length)?, Rule::Full)
    }
    /// Members whose high and low halves match. Requires an even width.
    #[staticmethod]
    #[pyo3(signature=(*,width,length=None))]
    fn equal_halves(
        py: Python<'_>,
        width: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        Self::rule(py, domain(width, length)?, Rule::EqualHalves)
    }
    /// Members with the specified bit set. Index zero is the most
    /// significant live bit, consistent with Rust Rule::Bit.
    #[staticmethod]
    #[pyo3(signature=(index, *,width,length=None))]
    fn bit(
        py: Python<'_>,
        index: &Bound<'_, PyAny>,
        width: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let d = domain(width, length)?;
        let bit = size(index, "index")?;
        if bit >= d.width() {
            return Err(PyValueError::new_err(
                "bit index must be below width (zero is the most significant bit)",
            ));
        }
        Self::rule(py, d, Rule::Bit(bit))
    }

    /// Zero-extend the same integers into a wider or longer domain and
    /// select storage again. No implicit expansion of rules or complements.
    #[pyo3(signature=(width, *, length=None, max_bytes=None))]
    fn widen(
        &self,
        py: Python<'_>,
        width: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
        max_bytes: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let target = domain(width, length)?;
        let budget = max_bytes
            .map(|v| size(v, "max_bytes"))
            .transpose()?
            .unwrap_or(usize::MAX);
        let source = self.domain();
        if target.width() < source.width() || target.length() < source.length() {
            return Err(PyValueError::new_err(
                "widen cannot reduce domain width or length",
            ));
        }
        py.detach(|| match &self.0 {
            Storage::Finite(s) => s.widen(target, budget),
            Storage::General(s) => s.widen(target, budget),
        })
        .map(|s| Self(Storage::Finite(s)))
        .map_err(|e| match e {
            Error::ExpectedPacked => PyValueError::new_err(
                "widen needs a finite inventory. Rules and complements cannot expand implicitly",
            ),
            Error::Capacity => {
                ImportRefused::new_err(format!("cannot widen within max_bytes={budget}"))
            }
            _ => error(e),
        })
    }

    /// Return a finite inventory tuned for space or repeated membership.
    /// max_bytes includes the original buffers, conversion keys and result.
    /// A tight budget can keep the current layout. A plain loaded or algebra
    /// result needs room for a packed copy. Symbolic inputs are refused.
    #[pyo3(signature=(*, for_="space", max_bytes=None))]
    fn optimize(
        &self,
        py: Python<'_>,
        for_: &str,
        max_bytes: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        use core_set::adaptive::Goal;
        let goal = match for_ {
            "space" => Goal::Space,
            "membership" => Goal::Membership,
            _ => {
                return Err(PyValueError::new_err(
                    "for_ must be 'space' or 'membership'",
                ));
            }
        };
        let budget = max_bytes
            .map(|v| size(v, "max_bytes"))
            .transpose()?
            .unwrap_or(usize::MAX);
        py.detach(|| match &self.0 {
            Storage::Finite(s) => s.optimize(goal,budget),
            Storage::General(s) => s.optimize(goal,budget),
        }).map(|s|Self(Storage::Finite(s))).map_err(|e| match e {
            Error::ExpectedPacked => PyValueError::new_err("optimize requires a finite inventory or packed list. Rules and complements cannot be expanded implicitly"),
            Error::Capacity => ImportRefused::new_err(format!("cannot optimize within max_bytes={budget} including live input and any required copy")),
            _ => error(e)
        })
    }

    /// Describe current storage without enumerating keys or repeating selection.
    /// packed_bytes is the theoretical full-width list size. retained_bytes
    /// covers adaptive buffers only. Neither is a file size or process RSS.
    fn explain<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
        let report = pyo3::types::PyDict::new(py);
        let strategy = match &self.0 {
            Storage::Finite(s) => s.layout().description(),
            Storage::General(s) if s.packed_keys().is_ok() => Layout::Packed.description(),
            Storage::General(_) => {
                "General set with a rule, complement or diagram and possible edits."
            }
        };
        let n = self.cardinality();
        report.set_item("width", self.width())?;
        report.set_item("length", self.length())?;
        report.set_item("layout", self.layout())?;
        report.set_item("strategy", strategy)?;
        report.set_item("packed_bytes", &n * self.domain().byte_len())?;
        report.set_item("cardinality", n)?;
        report.set_item("retained_bytes", self.retained_bytes())?;
        Ok(report)
    }
    #[getter]
    fn width(&self) -> usize {
        self.domain().width()
    }
    #[getter]
    fn length(&self) -> BigUint {
        number(&self.domain().length())
    }
    #[getter]
    fn layout(&self) -> &'static str {
        match &self.0 {
            Storage::Finite(s) => LAYOUTS
                .iter()
                .find(|x| x.1 == s.layout())
                .map_or("other", |x| x.0),
            Storage::General(s) if s.packed_keys().is_ok() => "packed",
            _ => "general",
        }
    }
    /// Exact population, even when len(self) overflows.
    fn cardinality(&self) -> BigUint {
        number(self.count())
    }
    fn __bool__(&self) -> bool {
        self.count() != &0u64.into()
    }
    fn __len__(&self) -> PyResult<usize> {
        let n = self.count().try_usize().unwrap_or(usize::MAX);
        if n > isize::MAX as usize {
            return Err(PyOverflowError::new_err(
                "use cardinality() for large populations",
            ));
        }
        Ok(n)
    }
    fn __contains__(&self, value: &Bound<'_, PyAny>) -> PyResult<bool> {
        with_key(self.domain(), value, |k| match &self.0 {
            Storage::Finite(s) => s.contains_bytes(k),
            Storage::General(s) => s.contains_bytes(k),
        })
    }
    /// Check fixed-width big-endian queries in input order. Duplicates are allowed.
    fn contains_many(&self, py: Python<'_>, data: &Bound<'_, PyBytes>) -> PyResult<Vec<bool>> {
        let stride = self.domain().byte_len();
        let bytes = data.as_bytes();
        if !bytes.len().is_multiple_of(stride) {
            return Err(error(Error::WrongLength));
        }
        // An immutable bytes borrow stays live for this synchronous call.
        py.detach(|| self.lookups(bytes)).map_err(error)
    }
    /// Check integer keys in input order. Duplicates are allowed. Each key
    /// follows the rules of `key in set`. The first bad key raises and no
    /// answers are returned.
    fn contains_integers(&self, py: Python<'_>, keys: &Bound<'_, PyAny>) -> PyResult<Vec<bool>> {
        let keys = pack(self.domain(), keys, "contains_many")?;
        py.detach(|| self.lookups(&keys)).map_err(error)
    }
    /// Export the complete sorted key buffer, excluding domain metadata.
    #[pyo3(signature=(*,limit))]
    fn to_sorted_bytes<'py>(
        &self,
        py: Python<'py>,
        limit: &Bound<'_, PyAny>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let n = output_limit(limit)?;
        let bytes = py.detach(|| self.sorted_buffer(n)).map_err(error)?;
        PyBytes::new_with(py, bytes.len(), |out| {
            out.copy_from_slice(&bytes);
            Ok(())
        })
    }
    fn __repr__(&self) -> String {
        let short = |n: BigUint| {
            if n.bits() <= 64 {
                n.to_string()
            } else if n.count_ones() == 1 {
                format!("2**{}", n.bits() - 1)
            } else {
                format!("<{} bits>", n.bits())
            }
        };
        format!(
            "Set(width={}, length={}, cardinality={}, layout='{}')",
            self.width(),
            short(self.length()),
            short(self.cardinality()),
            self.layout()
        )
    }
    /// Count members strictly smaller than end. The domain length is legal.
    fn count_below(&self, end: &Bound<'_, PyAny>) -> PyResult<BigUint> {
        let n = endpoint(self.domain(), end)?;
        let count = match &self.0 {
            Storage::Finite(s) => s.rank(n),
            Storage::General(s) => s.rank(n),
        }
        .map_err(error)?;
        Ok(number(&count))
    }
    /// Exact member count in [start, stop). The universe length is a valid stop.
    fn range_count(
        &self,
        py: Python<'_>,
        start: &Bound<'_, PyAny>,
        stop: &Bound<'_, PyAny>,
    ) -> PyResult<BigUint> {
        let d = self.domain();
        let window = endpoint(d, start)?..endpoint(d, stop)?;
        let count = py
            .detach(|| match &self.0 {
                Storage::Finite(s) => s.range_count(window),
                Storage::General(s) => s.range_count(window),
            })
            .map_err(error)?;
        Ok(number(&count))
    }

    /// Return member index in ascending order or None past the end.
    fn select(&self, index: &Bound<'_, PyAny>) -> PyResult<Option<BigUint>> {
        let n = integer(index, "index")?;
        if n >= self.cardinality() {
            return Ok(None);
        }
        let i = Count::from_be_bytes(self.domain(), &n.to_bytes_be()).map_err(error)?;
        Ok(match &self.0 {
            Storage::Finite(s) => s.select(i),
            Storage::General(s) => s.select(i),
        }
        .map(|v| BigUint::from_bytes_be(&v)))
    }
    /// All keys in [start, stop), or OverflowError if more than limit.
    #[pyo3(signature=(start,stop,*,limit))]
    fn members(
        &self,
        py: Python<'_>,
        start: &Bound<'_, PyAny>,
        stop: &Bound<'_, PyAny>,
        limit: &Bound<'_, PyAny>,
    ) -> PyResult<Vec<BigUint>> {
        let (lo, hi, n) = (
            endpoint(self.domain(), start)?,
            endpoint(self.domain(), stop)?,
            output_limit(limit)?,
        );
        py.detach(|| self.page(lo, hi, n, true))
    }
    /// Return up to limit keys without expanding the rest of the set.
    fn first(&self, py: Python<'_>, limit: &Bound<'_, PyAny>) -> PyResult<Vec<BigUint>> {
        let n = output_limit(limit)?;
        py.detach(|| self.page(0.into(), self.domain().length(), n, false))
    }
    /// Count an intersection without asking for its members.
    fn intersection_count(&self, py: Python<'_>, other: &Self) -> PyResult<BigUint> {
        py.detach(|| self.overlap(other))
            .map(|c| number(&c))
            .map_err(error)
    }

    /// Count intersections in pair order. Each pair holds two zero-based
    /// indices into sets. All pairs are checked before execution.
    /// Serial by default. Set max_workers above one to allow parallelism.
    /// Batches containing general sets (including reopened snapshots)
    /// run serially without conversion.
    #[staticmethod]
    #[pyo3(signature=(sets, pairs, *, max_workers=None))]
    fn intersection_counts(
        py: Python<'_>,
        sets: &Bound<'_, PyAny>,
        pairs: &Bound<'_, PyAny>,
        max_workers: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Vec<BigUint>> {
        execution::counts(py, sets, pairs, max_workers)
    }

    fn __eq__(&self, py: Python<'_>, other: &Self) -> PyResult<bool> {
        if std::ptr::eq(self, other) {
            return Ok(true);
        }
        if self.domain() != other.domain() || self.count() != other.count() {
            return Ok(false);
        }
        py.detach(|| self.overlap(other))
            .map(|n| &n == self.count())
            .map_err(error)
    }
    /// Test disjointness without exporting either set.
    fn isdisjoint(&self, py: Python<'_>, other: &Self) -> PyResult<bool> {
        py.detach(|| self.overlap(other))
            .map(|c| c == 0.into())
            .map_err(error)
    }
    /// Check containment in the same domain. A larger set is never a subset.
    fn issubset(&self, py: Python<'_>, other: &Self) -> PyResult<bool> {
        self.within(py, other, false)
    }
    fn __le__(&self, py: Python<'_>, other: &Self) -> PyResult<bool> {
        self.within(py, other, false)
    }
    fn __lt__(&self, py: Python<'_>, other: &Self) -> PyResult<bool> {
        self.within(py, other, true)
    }
    fn __ge__(&self, py: Python<'_>, other: &Self) -> PyResult<bool> {
        other.within(py, self, false)
    }
    fn __gt__(&self, py: Python<'_>, other: &Self) -> PyResult<bool> {
        other.within(py, self, true)
    }
    #[classattr]
    const __hash__: Option<Py<PyAny>> = None;
    /// Adaptive key and layout buffer capacity, excluding object overhead.
    /// None for general algebra results and rules.
    #[getter]
    fn retained_bytes(&self) -> Option<usize> {
        match &self.0 {
            Storage::Finite(s) => Some(s.retained_bytes()),
            Storage::General(_) => None,
        }
    }
    /// Materializes an adaptive operand as full-width packed keys.
    fn __invert__(&self, py: Python<'_>) -> PyResult<Self> {
        py.detach(|| {
            let mut s = self.general()?.into_owned();
            s.invert();
            Ok(Self(Storage::General(s)))
        })
        .map_err(error)
    }
    /// Two finite imports stream into a packed result. Mixed algebra
    /// with a general set may materialize the finite input.
    fn __and__(&self, py: Python<'_>, other: &Self) -> PyResult<Self> {
        py.detach(|| self.algebra(other, Set::intersection, AdaptiveSet::intersection))
            .map_err(error)
    }
    /// Two finite imports stream into a packed result. Mixed algebra
    /// with a general set may materialize the finite input.
    fn __or__(&self, py: Python<'_>, other: &Self) -> PyResult<Self> {
        py.detach(|| self.algebra(other, Set::union, AdaptiveSet::union))
            .map_err(error)
    }
    /// Two finite imports stream into a packed result. Mixed algebra
    /// with a general set may materialize the finite input.
    fn __xor__(&self, py: Python<'_>, other: &Self) -> PyResult<Self> {
        py.detach(|| {
            self.algebra(
                other,
                Set::symmetric_difference,
                AdaptiveSet::symmetric_difference,
            )
        })
        .map_err(error)
    }
    /// Two finite imports stream into a packed result. Mixed algebra
    /// with a general set may materialize the finite input.
    fn __sub__(&self, py: Python<'_>, other: &Self) -> PyResult<Self> {
        py.detach(|| self.algebra(other, Set::difference, AdaptiveSet::difference))
            .map_err(error)
    }
    fn __iter__(slf: Py<Self>) -> PyResult<Keys> {
        if let Storage::General(s) = &slf.get().0
            && s.packed_keys().is_err()
        {
            return Err(PyTypeError::new_err(
                "use first(limit) or members(start, stop, limit=...) for general sets",
            ));
        }
        Ok(Keys {
            owner: slf,
            buffer: Vec::new().into_iter(),
            next: Some(0.into()),
        })
    }
}

/// Bounded pages avoid a self-referential Rust borrow across Python calls.
#[pyclass(module = "sultanset")]
struct Keys {
    owner: Py<PySet>,
    buffer: std::vec::IntoIter<BigUint>,
    next: Option<Count>,
}

#[pymethods]
impl Keys {
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }
    fn __next__(&mut self) -> PyResult<Option<BigUint>> {
        if let Some(n) = self.buffer.next() {
            return Ok(Some(n));
        }
        let Some(start) = self.next.clone() else {
            return Ok(None);
        };
        let s = self.owner.get();
        let d = s.domain();
        let page = s.page(start, d.length(), 256, false)?;
        self.next = None;
        if page.len() == 256 {
            self.next =
                Some(Count::from_be_bytes(d, &(&page[255] + 1u8).to_bytes_be()).map_err(error)?);
        }
        self.buffer = page.into_iter();
        Ok(self.buffer.next())
    }
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("ImportRefused", m.py().get_type::<ImportRefused>())?;
    m.add_class::<builder::Builder>()?;
    m.add_class::<mutable::MutableSet>()?;
    m.add_class::<fixed::FixedSet>()?;
    m.add_class::<roaring_view::RoaringView>()?;
    m.add_class::<snapshot_view::SnapshotView>()?;
    m.add_class::<coverage::PySchema>()?;
    m.add_class::<coverage::PyRequirement>()?;
    m.add_class::<coverage::PyCoverage>()?;
    m.add_class::<PySet>()
}

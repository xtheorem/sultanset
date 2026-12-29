//! A checked portable Roaring payload queried where it lies.
//!
//! The view holds a strong reference to the caller's `bytes` object. The
//! payload is checked once, in the constructor. Later calls read the same
//! buffer without copying or checking it again.
use super::*;
use core_set::roaring::{OwnedView32, OwnedView64, StableBytes};
use pyo3::pybacked::PyBackedBytes;

/// The retained `bytes` object. CPython never changes or moves its buffer,
/// and only exact `bytes` storage is accepted, so every borrow is the same.
struct Held(PyBackedBytes);

impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl StableBytes for Held {}

enum Inner {
    Narrow(OwnedView32<Held>),
    Wide(OwnedView64<Held>),
}
use Inner::*;

/// Read-only queries over one portable Roaring bitmap, without importing it.
#[pyclass(name = "RoaringView", module = "sultanset", frozen)]
pub(super) struct RoaringView(Inner);

fn word(key: &[u8]) -> u64 {
    key.iter().fold(0, |n, &b| n << 8 | u64::from(b))
}

#[pymethods]
impl RoaringView {
    /// Check `data` once and keep it. `width` is 32 or 64.
    #[new]
    #[pyo3(signature=(data, *, width, max_members, max_bytes))]
    fn new(
        py: Python<'_>,
        data: &Bound<'_, PyBytes>,
        width: &Bound<'_, PyAny>,
        max_members: &Bound<'_, PyAny>,
        max_bytes: &Bound<'_, PyAny>,
    ) -> PyResult<Self> {
        let width = domain(width, None)?.width();
        if width != 32 && width != 64 {
            return Err(wire_error(roaring::Error::WrongDomain));
        }
        let members = u64::try_from(integer(max_members, "max_members")?).unwrap_or(u64::MAX);
        let bytes = upper_bound(max_bytes, "max_bytes")?;
        if data.as_bytes().len() > bytes {
            return Err(PyOverflowError::new_err(format!(
                "{} portable bytes exceed max_bytes={bytes}",
                data.as_bytes().len()
            )));
        }
        // `data` outlives this call, so a refused buffer released while
        // detached cannot be the last reference.
        let held = Held(PyBackedBytes::from(data.clone()));
        py.detach(move || {
            if width == 32 {
                OwnedView32::new(held, members, bytes).map(Narrow)
            } else {
                OwnedView64::new(held, members, bytes).map(Wide)
            }
        })
        .map(Self)
        .map_err(|e| match e {
            roaring::Error::Limit => PyOverflowError::new_err(format!("portable member count exceeds max_members={members}")),
            roaring::Error::InvalidData => PyValueError::new_err(format!(
                "invalid portable Roaring data for width={width}. Check the producer's width and format"
            )),
            _ => wire_error(e),
        })
    }

    /// Key width in bits: 32 or 64.
    #[getter]
    fn width(&self) -> u32 {
        match &self.0 {
            Narrow(_) => 32,
            Wide(_) => 64,
        }
    }

    /// Length of the retained payload in bytes.
    #[getter]
    fn nbytes(&self) -> usize {
        match &self.0 {
            Narrow(view) => view.as_bytes().len(),
            Wide(view) => view.as_bytes().len(),
        }
    }

    /// Exact number of members, computed by the constructor.
    fn cardinality(&self) -> u64 {
        match &self.0 {
            Narrow(view) => view.cardinality(),
            Wide(view) => view.cardinality(),
        }
    }

    fn __bool__(&self) -> bool {
        self.cardinality() != 0
    }

    fn __len__(&self) -> PyResult<usize> {
        let n = self.cardinality();
        if n > isize::MAX as u64 {
            return Err(PyOverflowError::new_err(
                "use cardinality() for large populations",
            ));
        }
        Ok(n as usize)
    }

    #[classattr]
    const __hash__: Option<Py<PyAny>> = None;

    fn __eq__(&self, py: Python<'_>, other: &Bound<'_, Self>) -> PyResult<bool> {
        if std::ptr::eq(self, other.get()) {
            return Ok(true);
        }
        if self.width() != other.get().width() || self.cardinality() != other.get().cardinality() {
            return Ok(false);
        }
        Ok(self.intersection_count(py, other)? == self.cardinality())
    }

    /// Test one key. Keys follow `Set`: bool is refused, `__index__` is
    /// honoured and a key outside the width raises ValueError.
    fn __contains__(&self, key: &Bound<'_, PyAny>) -> PyResult<bool> {
        let d = Domain::new(self.width() as usize).map_err(error)?;
        with_key(d, key, |k| {
            Ok(match &self.0 {
                Narrow(view) => view.contains(word(k) as u32),
                Wide(view) => view.contains(word(k)),
            })
        })
    }

    /// Count common members of two views of one width from their payloads.
    fn intersection_count(&self, py: Python<'_>, other: &Bound<'_, Self>) -> PyResult<u64> {
        match (&self.0, &other.get().0) {
            (Narrow(a), Narrow(b)) => Ok(py.detach(|| a.intersection_count(b))),
            (Wide(a), Wide(b)) => Ok(py.detach(|| a.intersection_count(b))),
            _ => Err(PyValueError::new_err("views have different widths")),
        }
    }

    fn __repr__(&self) -> String {
        format!(
            "RoaringView(width={}, cardinality={}, nbytes={})",
            self.width(),
            self.cardinality(),
            self.nbytes()
        )
    }
}

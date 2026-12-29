//! Fixed membership capacity. CPython conversions may allocate.
use super::*;

#[pyclass(name = "FixedSet", module = "sultanset")]
/// Fixed member capacity. The default packed layout keeps keys sorted.
/// The indexed layout keeps keys in place and sorts four-byte slot numbers.
/// The regional layout groups slot numbers into bounded sorted blocks.
/// Each layout has one global capacity and stays fixed until dropped.
/// Inserting a new member at capacity raises OverflowError. Python may allocate.
pub(super) struct FixedSet(LayoutChoice);

enum LayoutChoice {
    Packed(core_set::FixedSet),
    Indexed(core_set::IndexedFixedSet),
    Regional(core_set::RegionalFixedSet),
}

enum Layout {
    Packed,
    Indexed,
    Regional,
}

impl Layout {
    fn parse(layout: &str, capacity: usize) -> PyResult<Self> {
        match layout {
            "packed" => Ok(Self::Packed),
            "indexed" | "regional" if capacity > u32::MAX as usize => {
                Err(PyOverflowError::new_err("slot count exceeds 2**32 - 1"))
            }
            "indexed" => Ok(Self::Indexed),
            "regional" => Ok(Self::Regional),
            _ => Err(PyValueError::new_err(
                "layout must be 'packed', 'indexed' or 'regional'",
            )),
        }
    }
}

// All layouts have the same point API. Keep Python integer conversion,
// validation, exception handling and output limits common to both.
macro_rules! dispatch {
    ($this:expr, $method:ident($($arg:expr),*)) => {
        match $this {
            LayoutChoice::Packed(s) => s.$method($($arg),*),
            LayoutChoice::Indexed(s) => s.$method($($arg),*),
            LayoutChoice::Regional(s) => s.$method($($arg),*),
        }
    };
}

#[pymethods]
impl FixedSet {
    #[new]
    #[pyo3(signature=(iterable=None, *, width, capacity, length=None, layout="packed"))]
    fn new(
        iterable: Option<&Bound<'_, PyAny>>,
        width: &Bound<'_, PyAny>,
        capacity: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
        layout: &str,
    ) -> PyResult<Self> {
        let d = domain(width, length)?;
        let capacity = size(capacity, "capacity")?;
        let mut result = Self(match Layout::parse(layout, capacity)? {
            Layout::Packed => {
                LayoutChoice::Packed(core_set::FixedSet::new(d, capacity).map_err(error)?)
            }
            Layout::Indexed => {
                LayoutChoice::Indexed(core_set::IndexedFixedSet::new(d, capacity).map_err(error)?)
            }
            Layout::Regional => {
                LayoutChoice::Regional(core_set::RegionalFixedSet::new(d, capacity).map_err(error)?)
            }
        });
        if let Some(items) = iterable {
            if is_buffer(items) {
                return Err(PyTypeError::new_err("expected integer keys"));
            }
            if let Ok(stock) = items.cast::<PySet>()
                && stock.get().domain() != d
            {
                return Err(error(Error::WrongDomain));
            }
            for item in items.try_iter()? {
                result.add(&item?)?;
            }
        }
        Ok(result)
    }

    /// Key and index buffer bytes for a proposed layout, without reserving them.
    /// Excludes object headers, allocator overhead and any copies made for export.
    #[staticmethod]
    #[pyo3(signature=(*, width, capacity, layout="packed"))]
    fn required_bytes(
        width: &Bound<'_, PyAny>,
        capacity: &Bound<'_, PyAny>,
        layout: &str,
    ) -> PyResult<usize> {
        let stride = domain(width, None)?.byte_len();
        let capacity = size(capacity, "capacity")?;
        let overflow = || PyOverflowError::new_err("buffer size exceeds platform limit");
        let words = match Layout::parse(layout, capacity)? {
            Layout::Packed => 0,
            Layout::Indexed => capacity,
            Layout::Regional => {
                core_set::RegionalFixedSet::workspace_words(capacity).map_err(|_| overflow())?
            }
        };
        let bytes = |n: usize, unit| {
            n.checked_mul(unit)
                .filter(|&v| v <= isize::MAX as usize)
                .ok_or_else(overflow)
        };
        Ok(bytes(capacity, stride)? + bytes(words, size_of::<u32>())?)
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
        match self.0 {
            LayoutChoice::Packed(_) => "packed",
            LayoutChoice::Indexed(_) => "indexed",
            LayoutChoice::Regional(_) => "regional",
        }
    }

    /// Maximum number of distinct members.
    #[getter]
    fn capacity(&self) -> usize {
        dispatch!(&self.0, capacity())
    }

    fn cardinality(&self) -> usize {
        dispatch!(&self.0, len())
    }

    fn __len__(&self) -> usize {
        self.cardinality()
    }

    fn __contains__(&self, key: &Bound<'_, PyAny>) -> PyResult<bool> {
        with_key(self.domain(), key, |bytes| {
            dispatch!(&self.0, contains_bytes(bytes))
        })
    }

    fn add(&mut self, key: &Bound<'_, PyAny>) -> PyResult<()> {
        self.edit(key, true)
    }

    fn discard(&mut self, key: &Bound<'_, PyAny>) -> PyResult<()> {
        self.edit(key, false)
    }

    /// Remove every key and reuse the same storage. Does not wipe the bytes.
    fn clear(&mut self) {
        dispatch!(&mut self.0, clear());
    }

    /// Copy the ordered big-endian keys without domain metadata.
    #[pyo3(signature=(*,limit))]
    fn to_sorted_bytes<'py>(
        &self,
        py: Python<'py>,
        limit: &Bound<'_, PyAny>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let size = self.output_size(Some(limit))?;
        PyBytes::new_with(py, size, |out| self.write_sorted(out).map_err(error))
    }

    /// Allocate an independent packed Set with at most limit members.
    #[pyo3(signature=(*, limit=None))]
    fn freeze(&self, py: Python<'_>, limit: Option<&Bound<'_, PyAny>>) -> PyResult<PySet> {
        let size = self.output_size(limit)?;
        py.detach(|| {
            fn gather<'a>(bytes: &mut Vec<u8>, keys: impl Iterator<Item = &'a [u8]>) {
                for key in keys {
                    bytes.extend_from_slice(key);
                }
            }
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(size).map_err(|_| Error::Capacity)?;
            match &self.0 {
                LayoutChoice::Packed(s) => bytes.extend_from_slice(s.as_bytes()),
                LayoutChoice::Indexed(s) => gather(&mut bytes, s.keys()),
                LayoutChoice::Regional(s) => gather(&mut bytes, s.keys()),
            }
            Set::from_sorted_bytes(self.domain(), bytes)
        })
        .map(|s| PySet(Storage::General(s)))
        .map_err(error)
    }
}

impl FixedSet {
    fn domain(&self) -> Domain {
        dispatch!(&self.0, domain())
    }

    fn output_size(&self, limit: Option<&Bound<'_, PyAny>>) -> PyResult<usize> {
        let n = self.cardinality();
        if n > limit.map(output_limit).transpose()?.unwrap_or(usize::MAX) {
            return Err(error(Error::OutputLimit));
        }
        Ok(n * self.domain().byte_len())
    }

    fn write_sorted(&self, out: &mut [u8]) -> Result<(), Error> {
        dispatch!(&self.0, write_sorted(out)).map(|_| ())
    }

    fn edit(&mut self, value: &Bound<'_, PyAny>, present: bool) -> PyResult<()> {
        // with_key may retry a failed conversion. Return the edit result
        // inside Ok so even a rejected insertion executes only once.
        with_key(self.domain(), value, |bytes| {
            Ok(dispatch!(&mut self.0, assign(bytes, present)))
        })?
        .map(|_| ())
        .map_err(|e| match e {
            Error::Capacity => PyOverflowError::new_err("FixedSet is full"),
            _ => error(e),
        })
    }
}

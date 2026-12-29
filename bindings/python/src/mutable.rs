//! Editable finite integers. Conversion is separate from taking an immutable copy.
use super::*;

#[pyclass(name = "MutableSet", module = "sultanset")]
/// Editable finite inventory. Local reoptimization is manual by default.
/// Use one caller at a time. Reads during an edit can raise RuntimeError.
/// Experimental optimization="auto" permits bounded conversions on edits.
/// max_conversion_bytes caps replacement buffers per call, not total memory.
/// max_batch_bytes limits encoded input per update before deduplication.
/// auto_compact_bytes opts into separately budgeted list shrinking on deletion.
pub(super) struct MutableSet {
    inner: core_set::MutableSet,
    auto: bool,
    budget: usize,
    batch_limit: usize,
    auto_compact_bytes: usize,
}

#[pymethods]
impl MutableSet {
    #[new]
    #[pyo3(signature=(iterable=None, *, width, length=None, optimization="manual", max_conversion_bytes=None, max_batch_bytes=None, auto_compact_bytes=None))]
    fn new(
        iterable: Option<&Bound<'_, PyAny>>,
        width: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
        optimization: &str,
        max_conversion_bytes: Option<&Bound<'_, PyAny>>,
        max_batch_bytes: Option<&Bound<'_, PyAny>>,
        auto_compact_bytes: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let d = domain(width, length)?;
        let budget = max_conversion_bytes
            .map(|v| size(v, "max_conversion_bytes"))
            .transpose()?
            .unwrap_or(usize::MAX);
        let batch_limit = max_batch_bytes
            .map(|v| size(v, "max_batch_bytes"))
            .transpose()?
            .unwrap_or(usize::MAX);
        let auto_compact_bytes = auto_compact_bytes
            .map(|v| size(v, "auto_compact_bytes"))
            .transpose()?
            .unwrap_or(0);
        let stock = core_set::MutableSet::new(d).with_auto_compaction(auto_compact_bytes);
        let inner = match optimization {
            "manual" => stock,
            "auto" => stock.with_auto(budget),
            _ => {
                return Err(PyValueError::new_err(
                    "optimization must be 'manual' or 'auto'",
                ));
            }
        };
        let mut result = Self {
            inner,
            auto: optimization == "auto",
            budget,
            batch_limit,
            auto_compact_bytes,
        };
        if let Some(items) = iterable {
            result.update(items)?;
        }
        Ok(result)
    }

    #[getter]
    fn width(&self) -> usize {
        self.inner.domain().width()
    }

    #[getter]
    fn length(&self) -> BigUint {
        number(&self.inner.domain().length())
    }

    fn cardinality(&self) -> usize {
        self.inner.len()
    }

    fn __len__(&self) -> usize {
        self.inner.len()
    }

    fn __contains__(&self, key: &Bound<'_, PyAny>) -> PyResult<bool> {
        with_key(self.inner.domain(), key, |bytes| {
            self.inner.contains_bytes(bytes)
        })
    }

    fn add(&mut self, key: &Bound<'_, PyAny>) -> PyResult<()> {
        self.edit(key, true)
    }

    fn discard(&mut self, key: &Bound<'_, PyAny>) -> PyResult<()> {
        self.edit(key, false)
    }

    /// Validate the iterable before applying any additions.
    fn update(&mut self, iterable: &Bound<'_, PyAny>) -> PyResult<()> {
        self.batch(iterable, true)
    }

    /// Validate the iterable before removing any members.
    fn difference_update(&mut self, iterable: &Bound<'_, PyAny>) -> PyResult<()> {
        self.batch(iterable, false)
    }

    /// Reclaim spare list capacity without changing layouts. Return bytes
    /// released from retained buffers. max_bytes limits replacement buffers.
    #[pyo3(signature=(*, max_bytes=None))]
    fn compact(&mut self, py: Python<'_>, max_bytes: Option<&Bound<'_, PyAny>>) -> PyResult<usize> {
        let budget = max_bytes
            .map(|v| size(v, "max_bytes"))
            .transpose()?
            .unwrap_or(self.budget);
        py.detach(|| self.inner.compact(budget)).map_err(error)
    }

    /// Reconsider local layouts in place. Return the number of regions converted.
    /// An explicit max_bytes overrides the per-call conversion limit.
    #[pyo3(signature=(*, max_bytes=None))]
    fn optimize(
        &mut self,
        py: Python<'_>,
        max_bytes: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<usize> {
        let budget = max_bytes
            .map(|v| size(v, "max_bytes"))
            .transpose()?
            .unwrap_or(self.budget);
        py.detach(|| self.inner.optimize(budget)).map_err(error)
    }

    /// Copy ordered big-endian keys directly into one Python bytes object.
    #[pyo3(signature=(*,limit))]
    fn to_sorted_bytes<'py>(
        &self,
        py: Python<'py>,
        limit: &Bound<'_, PyAny>,
    ) -> PyResult<Bound<'py, PyBytes>> {
        if self.inner.len() > output_limit(limit)? {
            return Err(error(Error::OutputLimit));
        }
        let size = self
            .inner
            .len()
            .checked_mul(self.inner.domain().byte_len())
            .filter(|&size| size <= isize::MAX as usize)
            .ok_or_else(|| error(Error::OutputLimit))?;
        PyBytes::new_with(py, size, |dst| {
            self.inner.write_sorted(dst).map(|_| ()).map_err(error)
        })
    }

    /// Copy this version into an independent immutable packed Set.
    /// limit bounds the number of output members. No layout search runs here.
    #[pyo3(signature=(*, limit=None))]
    fn freeze(&self, py: Python<'_>, limit: Option<&Bound<'_, PyAny>>) -> PyResult<PySet> {
        let limit = limit.map(output_limit).transpose()?.unwrap_or(usize::MAX);
        py.detach(|| self.inner.to_packed(limit))
            .map(|s| PySet(Storage::General(s)))
            .map_err(error)
    }

    /// Report layout counts and conversion activity without changing the set.
    fn explain<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
        let report = pyo3::types::PyDict::new(py);
        let stats = self.inner.stats();
        report.set_item("width", self.width())?;
        report.set_item("length", self.length())?;
        report.set_item("cardinality", self.cardinality())?;
        report.set_item("optimization", if self.auto { "auto" } else { "manual" })?;
        report.set_item("regions", stats.regions)?;
        report.set_item("dense_regions", stats.dense_regions)?;
        report.set_item("conversions", stats.conversions)?;
        report.set_item("conversion_bytes", stats.conversion_bytes)?;
        report.set_item("auto_compact_bytes", self.auto_compact_bytes)?;
        report.set_item("compactions", stats.compactions)?;
        report.set_item("compaction_bytes", stats.compaction_bytes)?;
        report.set_item("retained_bytes", stats.retained_bytes)?;
        Ok(report)
    }
}

impl MutableSet {
    fn edit(&mut self, value: &Bound<'_, PyAny>, present: bool) -> PyResult<()> {
        // A mutating operation must never be retried by with_key's fallback.
        let bytes = key(self.inner.domain(), value)?;
        self.inner
            .assign(&bytes, present)
            .map(|_| ())
            .map_err(error)
    }

    fn batch(&mut self, iterable: &Bound<'_, PyAny>, present: bool) -> PyResult<()> {
        let d = self.inner.domain();
        let bytes = if let Ok(input) = iterable.cast::<PySet>() {
            let stock = input.get();
            if stock.domain() != d {
                return Err(error(Error::WrongDomain));
            }
            if matches!(&stock.0, Storage::General(s) if s.packed_keys().is_err()) {
                return Err(PyValueError::new_err(
                    "use an explicitly bounded sequence for symbolic input",
                ));
            }
            // Keep full-width keys on the Rust side for a restored or widened inventory.
            let limit = self.batch_limit / d.byte_len();
            iterable
                .py()
                .detach(|| stock.sorted_buffer(limit))
                .map_err(|e| match e {
                    Error::OutputLimit => ImportRefused::new_err("batch exceeds max_batch_bytes"),
                    _ => error(e),
                })?
        } else {
            pack_limited(d, iterable, "Set.from_bytes", self.batch_limit)?
        };
        iterable
            .py()
            .detach(|| self.inner.assign_batch(&bytes, present))
            .map(|_| ())
            .map_err(error)
    }
}

use super::*;

/// Atomic batches of integers. finish() returns an immutable Set and resets
/// this builder. Consecutive edits of one kind share a single sort and merge.
/// Alternating update and difference_update forces a merge at each change.
/// Use one caller at a time. Overlapping calls can raise RuntimeError.
/// max_batch_bytes caps encoded input per call before deduplication.
/// max_workers above one permits bounded parallel wide-key sorting.
#[pyclass(name = "Builder", module = "sultanset")]
pub(super) struct Builder {
    current: Set,
    pending: Vec<u8>,
    adding: bool,
    limit: usize,
    workers: std::num::NonZeroUsize,
}

#[pymethods]
impl Builder {
    #[new]
    #[pyo3(signature=(*,width,length=None,max_batch_bytes=None,max_workers=None))]
    fn new(
        width: &Bound<'_, PyAny>,
        length: Option<&Bound<'_, PyAny>>,
        max_batch_bytes: Option<&Bound<'_, PyAny>>,
        max_workers: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let d = domain(width, length)?;
        let limit = max_batch_bytes
            .map(|v| size(v, "max_batch_bytes"))
            .transpose()?
            .unwrap_or(usize::MAX);
        Ok(Self {
            pending: Vec::new(),
            adding: true,
            current: Set::from_sorted_bytes(d, Vec::new()).map_err(error)?,
            limit,
            workers: max_workers
                .map(|v| worker_cap(Some(v)))
                .transpose()?
                .unwrap_or(std::num::NonZeroUsize::MIN),
        })
    }

    /// Add all keys in this iterable. An invalid item rejects the entire batch.
    fn update(&mut self, iterable: &Bound<'_, PyAny>) -> PyResult<()> {
        self.apply(iterable, true)
    }

    /// Remove all keys in this iterable, ignoring absent keys.
    fn difference_update(&mut self, iterable: &Bound<'_, PyAny>) -> PyResult<()> {
        self.apply(iterable, false)
    }

    /// Transfer the accumulated inventory and begin a new empty one.
    fn finish(&mut self, py: Python<'_>) -> PyResult<PySet> {
        py.detach(|| self.flush()).map_err(error)?;
        let empty = Set::from_sorted_bytes(self.current.domain(), Vec::new()).map_err(error)?;
        Ok(PySet(Storage::General(std::mem::replace(
            &mut self.current,
            empty,
        ))))
    }
}

impl Builder {
    fn apply(&mut self, iterable: &Bound<'_, PyAny>, present: bool) -> PyResult<()> {
        let d = self.current.domain();
        let bytes = pack_limited(d, iterable, "Set.from_bytes", self.limit)?;
        if bytes.is_empty() {
            return Ok(());
        }
        if self.adding != present {
            iterable.py().detach(|| self.flush()).map_err(error)?;
        }
        self.adding = present;
        if self.pending.is_empty() {
            self.pending = bytes;
        } else {
            self.pending
                .try_reserve(bytes.len())
                .map_err(|_| error(Error::Capacity))?;
            self.pending.extend_from_slice(&bytes);
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Error> {
        if self.pending.is_empty() {
            return Ok(());
        }
        // Preserve every accepted batch if sorting or the merge fails.
        let mut work = Vec::new();
        work.try_reserve_exact(self.pending.len())
            .map_err(|_| Error::Capacity)?;
        work.extend_from_slice(&self.pending);
        self.current
            .assign_batch_with_max_workers(work, self.adding, usize::MAX, self.workers)?;
        self.pending = Vec::new();
        Ok(())
    }
}

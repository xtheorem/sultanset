//! Read-only queries on one retained SSNP file, without restoring its keys.
use super::*;
use core_set::snapshot::{IndexLimits, InventoryIndex, LoadError, SnapshotError};
use std::{
    path::Path,
    sync::{Arc, PoisonError, RwLock},
};

type Index = InventoryIndex<'static>;

/// A finite SSNP file held in its encoded form for repeated queries. Create
/// one with `Set.open`. Closing it releases the bytes, after which every
/// query raises ValueError. It holds no open file.
#[pyclass(frozen, module = "sultanset")]
pub(super) struct SnapshotView(RwLock<Option<Arc<Index>>>);

pub(super) fn limits(
    bytes: Option<&Bound<'_, PyAny>>,
    index: Option<&Bound<'_, PyAny>>,
) -> PyResult<IndexLimits> {
    let mut limits = IndexLimits::default();
    if let Some(b) = bytes {
        limits.max_bytes = size(b, "max_bytes")?;
    }
    if let Some(i) = index {
        limits.max_index_bytes = size(i, "max_index_bytes")?;
    }
    Ok(limits)
}

pub(super) fn open(path: &Path, limits: IndexLimits) -> PyResult<SnapshotView> {
    let index = Index::open(path, limits).map_err(|e| match e {
        LoadError::Io(e) => e.into(),
        LoadError::Snapshot(e @ SnapshotError::Limit) => PyOverflowError::new_err(e.to_string()),
        LoadError::Snapshot(SnapshotError::Invalid) => PyValueError::new_err(
            "invalid snapshot or not a plain list of keys. Set.load also reads rules and complements",
        ),
        e => PyValueError::new_err(e.to_string()),
    })?;
    Ok(SnapshotView(RwLock::new(Some(Arc::new(index)))))
}

impl SnapshotView {
    // A clone keeps the bytes alive if another thread closes the view while
    // a query runs. No Python code runs under the lock.
    fn get(&self) -> PyResult<Arc<Index>> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| PyValueError::new_err("snapshot view is closed"))
    }
}

fn lookups(index: &Index, keys: &[u8]) -> Result<Vec<bool>, Error> {
    let stride = index.domain().byte_len();
    let mut answers = Vec::new();
    answers
        .try_reserve_exact(keys.len() / stride)
        .map_err(|_| Error::Capacity)?;
    for k in keys.chunks_exact(stride) {
        answers.push(index.contains_bytes(k)?);
    }
    Ok(answers)
}

#[pymethods]
impl SnapshotView {
    #[getter]
    fn width(&self) -> PyResult<usize> {
        Ok(self.get()?.domain().width())
    }
    #[getter]
    fn length(&self) -> PyResult<BigUint> {
        Ok(number(&self.get()?.domain().length()))
    }
    /// Size of the retained file contents.
    #[getter]
    fn encoded_bytes(&self) -> PyResult<usize> {
        Ok(self.get()?.encoded_bytes())
    }
    /// Lookup index held besides the file contents, at most max_index_bytes.
    #[getter]
    fn index_bytes(&self) -> PyResult<usize> {
        Ok(self.get()?.index_bytes())
    }
    #[getter]
    fn closed(&self) -> bool {
        self.get().is_err()
    }
    fn cardinality(&self) -> PyResult<usize> {
        Ok(self.get()?.len())
    }
    fn __len__(&self) -> PyResult<usize> {
        self.cardinality()
    }
    fn __contains__(&self, value: &Bound<'_, PyAny>) -> PyResult<bool> {
        let index = self.get()?;
        with_key(index.domain(), value, |k| index.contains_bytes(k))
    }
    /// Check fixed-width big-endian queries in input order. Duplicates are allowed.
    fn contains_many(&self, py: Python<'_>, data: &Bound<'_, PyBytes>) -> PyResult<Vec<bool>> {
        let index = self.get()?;
        let bytes = data.as_bytes();
        if !bytes.len().is_multiple_of(index.domain().byte_len()) {
            return Err(error(Error::WrongLength));
        }
        py.detach(|| lookups(&index, bytes)).map_err(error)
    }
    /// Check integer keys in input order. Each follows the rules of `in`.
    fn contains_integers(&self, py: Python<'_>, keys: &Bound<'_, PyAny>) -> PyResult<Vec<bool>> {
        let index = self.get()?;
        let keys = pack(index.domain(), keys, "contains_many")?;
        py.detach(|| lookups(&index, &keys)).map_err(error)
    }
    /// Count members strictly smaller than end. The domain length is legal.
    fn count_below(&self, end: &Bound<'_, PyAny>) -> PyResult<BigUint> {
        let index = self.get()?;
        let end = endpoint(index.domain(), end)?;
        index.count_below(end).map(|n| number(&n)).map_err(error)
    }
    /// Exact member count in [start, stop). The domain length is a valid stop.
    fn range_count(&self, start: &Bound<'_, PyAny>, stop: &Bound<'_, PyAny>) -> PyResult<BigUint> {
        let index = self.get()?;
        let d = index.domain();
        let window = endpoint(d, start)?..endpoint(d, stop)?;
        index.range_count(window).map(|n| number(&n)).map_err(error)
    }
    /// Return member index in ascending order or None past the end.
    fn select(&self, index: &Bound<'_, PyAny>) -> PyResult<Option<BigUint>> {
        let view = self.get()?;
        Ok(u64::try_from(integer(index, "index")?)
            .ok()
            .and_then(|i| view.select(i))
            .map(|k| BigUint::from_bytes_be(&k)))
    }
    /// Release the encoded bytes and index. Closing twice is harmless.
    fn close(&self) {
        let old = self
            .0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(old);
    }
    fn __enter__(slf: Py<Self>) -> PyResult<Py<Self>> {
        slf.get().get()?;
        Ok(slf)
    }
    #[pyo3(signature=(*_args))]
    fn __exit__(&self, _args: &Bound<'_, PyTuple>) {
        self.close();
    }
    fn __repr__(&self) -> String {
        match self.get() {
            Ok(i) => format!(
                "SnapshotView(width={}, cardinality={}, encoded_bytes={}, index_bytes={})",
                i.domain().width(),
                i.len(),
                i.encoded_bytes(),
                i.index_bytes()
            ),
            Err(_) => "SnapshotView(closed)".into(),
        }
    }
}

//! One Python call per batch. Keep strong references while the GIL is released.
use super::*;
use core_set::execution::{BatchOptions, Error as BatchError, Workers, batch_intersection_counts};
use pyo3::exceptions::{PyIndexError, PyRuntimeError};

pub(super) fn counts(
    py: Python<'_>,
    sets: &Bound<'_, PyAny>,
    pairs: &Bound<'_, PyAny>,
    max_workers: Option<&Bound<'_, PyAny>>,
) -> PyResult<Vec<BigUint>> {
    let workers = match max_workers.map(|n| size(n, "max_workers")).transpose()? {
        None | Some(1) => Workers::Fixed(1),
        Some(0) => return Err(PyValueError::new_err("max_workers must be positive")),
        Some(n) => Workers::AutoMax(n),
    };
    let mut inputs = Vec::new();
    for item in sets.try_iter()? {
        inputs.push(item?.extract::<Py<PySet>>()?);
    }
    let mut jobs = Vec::new();
    for (i, item) in pairs.try_iter()?.enumerate() {
        if i % 4096 == 4095 {
            py.check_signals()?;
        }
        let (a, b) = item?.extract::<(Bound<'_, PyAny>, Bound<'_, PyAny>)>()?;
        let (l, r) = (size(&a, "left index")?, size(&b, "right index")?);
        if l >= inputs.len() || r >= inputs.len() {
            return Err(PyIndexError::new_err(format!(
                "pair {i} has an invalid set index"
            )));
        }
        if inputs[l].get().domain() != inputs[r].get().domain() {
            return Err(PyValueError::new_err(format!(
                "pair {i} compares different domains"
            )));
        }
        jobs.push((l, r));
    }
    py.detach(|| {
        let stocks: Option<Vec<_>> = inputs
            .iter()
            .map(|s| match &s.get().0 {
                Storage::Finite(set) => Some(set.clone()),
                Storage::General(_) => None,
            })
            .collect();
        if let Some(stocks) = stocks {
            let options = BatchOptions::default().with_workers(workers);
            let out = batch_intersection_counts(&stocks, &jobs, options).map_err(|e| match e {
                BatchError::Core(cause) => error(cause),
                BatchError::WorkerPanicked | BatchError::WorkerSpawnFailed => {
                    PyRuntimeError::new_err(e.to_string())
                }
                _ => PyValueError::new_err(e.to_string()),
            })?;
            Ok(out.counts.iter().map(number).collect())
        } else {
            jobs.iter()
                .map(|&(l, r)| {
                    if l == r {
                        return Ok(number(inputs[l].get().count()));
                    }
                    inputs[l]
                        .get()
                        .overlap(inputs[r].get())
                        .map(|n| number(&n))
                        .map_err(error)
                })
                .collect()
        }
    })
}

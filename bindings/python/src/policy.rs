//! One parser and one refusal policy for strict and ordinary imports.
use super::*;
use core_set::adaptive::Selection;

pub(super) fn parse(
    max_bytes: Option<&Bound<'_, PyAny>>,
    layout: Option<&str>,
    search: Option<&str>,
) -> PyResult<Options> {
    let max_bytes = max_bytes
        .map(|v| size(v, "max_bytes"))
        .transpose()?
        .unwrap_or(usize::MAX);
    let force = layout
        .map(|name| {
            LAYOUTS
                .iter()
                .find(|(k, _)| *k == name)
                .map(|x| x.1)
                .ok_or_else(|| {
                    PyValueError::new_err(format!(
                        "unknown layout {name:?}. Choose {}",
                        LAYOUTS.iter().map(|x| x.0).collect::<Vec<_>>().join(", ")
                    ))
                })
        })
        .transpose()?;
    let search = match search {
        None => Search::default(),
        Some("packed") => Search::Packed,
        Some("span") => Search::Span,
        Some("masks") => Search::Masks,
        Some("exceptions") => Search::Exceptions,
        Some("regions") => Search::Regions,
        Some(name) => {
            return Err(PyValueError::new_err(format!(
                "unknown search {name:?}. Choose packed, span, masks, exceptions or regions"
            )));
        }
    };
    Ok(Options {
        max_bytes,
        force,
        search,
    })
}

pub(super) fn import(d: Domain, bytes: Vec<u8>, options: Options) -> PyResult<(PySet, Selection)> {
    AdaptiveSet::try_import(d, bytes, options)
        .map(|(s, details)| (PySet(Storage::Finite(s)), details))
        .map_err(|failure| match failure.decision {
            Some(Decision::AllocationFailed) => PyMemoryError::new_err(failure.to_string()),
            Some(_) => ImportRefused::new_err(failure.to_string()),
            None if failure.error == Error::Capacity
                && failure.input.capacity() > options.max_bytes =>
            {
                ImportRefused::new_err(format!(
                    "{} sorted input bytes exceed max_bytes={}",
                    failure.input.capacity(),
                    options.max_bytes
                ))
            }
            None => error(failure.error),
        })
}

pub(super) fn build(
    d: Domain,
    sorted: Result<Vec<u8>, Error>,
    options: Options,
) -> PyResult<PySet> {
    import(d, sorted.map_err(error)?, options).map(|(s, _)| s)
}

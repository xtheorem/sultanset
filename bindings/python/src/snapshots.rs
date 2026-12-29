//! File I/O for one bounded experimental SSNP frame.
use super::*;
use core_set::snapshot::{self, Limits, SnapshotError};
use std::path::Path;

fn codec_error(e: SnapshotError) -> PyErr {
    match e {
        SnapshotError::Limit => PyOverflowError::new_err(e.to_string()),
        _ => PyValueError::new_err(e.to_string()),
    }
}

pub(super) fn limits(
    bytes: Option<&Bound<'_, PyAny>>,
    keys: Option<&Bound<'_, PyAny>>,
) -> PyResult<Limits> {
    let mut limits = Limits::default();
    if let Some(b) = bytes {
        limits.max_bytes = size(b, "max_bytes")?;
    }
    if let Some(k) = keys {
        limits.max_key_bytes = size(k, "max_key_bytes")?;
    }
    Ok(limits)
}

pub(super) fn save(set: &PySet, path: &Path, limits: Limits) -> PyResult<()> {
    match &set.0 {
        Storage::Finite(s) => snapshot::save_adaptive_new(s, path, limits),
        Storage::General(s) => snapshot::save_new(s, path, limits),
    }
    .map_err(|e| match e {
        snapshot::SaveError::Snapshot(e) => codec_error(e),
        snapshot::SaveError::Io(e) => e.into(),
    })
}

// The core rejects anything but a regular file before opening it, then
// decodes with a bounded input buffer instead of holding the whole frame.
pub(super) fn load(path: &Path, limits: Limits) -> PyResult<PySet> {
    snapshot::load(path, limits)
        .map(|s| PySet(Storage::General(s)))
        .map_err(|e| match e {
            snapshot::LoadError::Snapshot(e) => codec_error(e),
            snapshot::LoadError::Io(e) => e.into(),
            e => PyValueError::new_err(e.to_string()),
        })
}

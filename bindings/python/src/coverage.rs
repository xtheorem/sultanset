//! Typed coverage rules over the same inventories as `Set`.
use super::{PySet, Storage, domain, error, integer, number, output_limit, with_key};
use core_set::coverage::{Case, Coverage, Error, Field, Requirement, Schema, Value};
use num_bigint::BigUint;
use pyo3::{
    exceptions::{PyMemoryError, PyTypeError, PyValueError},
    prelude::*,
    types::{
        PyBool, PyDict, PyFrozenSet, PyInt, PyList, PyMapping, PyRange, PySet as PyMutableSet,
        PyString, PyTuple, PyType,
    },
};

fn failed(e: Error) -> PyErr {
    match e {
        Error::Set(e) => error(e),
        Error::WrongType(_) => PyTypeError::new_err(e.to_string()),
        Error::RuleTooLarge | Error::TooManyRanges => PyMemoryError::new_err(e.to_string()),
        _ => PyValueError::new_err(e.to_string()),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Uint,
    Flag,
    Choice,
}

/// One bool, int or str. A bool is never read as an integer.
enum Scalar {
    Uint(u128),
    Flag(bool),
    Choice(String),
}

impl Scalar {
    fn read(kind: Kind, name: &str, value: &Bound<'_, PyAny>) -> PyResult<Self> {
        if let Ok(b) = value.cast::<PyBool>() {
            return Ok(Self::Flag(b.is_true()));
        }
        if let Ok(s) = value.cast::<PyString>() {
            return Ok(Self::Choice(s.extract()?));
        }
        if kind != Kind::Uint {
            return Err(failed(Error::WrongType(name.into())));
        }
        let n = integer(value, name)?;
        u128::try_from(n)
            .map(Self::Uint)
            .map_err(|_| failed(Error::OutOfRange(name.into())))
    }

    fn value(&self) -> Value<'_> {
        match self {
            Self::Uint(n) => Value::Uint(*n),
            Self::Flag(b) => Value::Flag(*b),
            Self::Choice(s) => Value::Choice(s),
        }
    }
}

/// Named fields packed into one integer, the first most significant.
/// A field is a bit width, bool, or a list of labels.
#[pyclass(name = "Schema", module = "sultanset", frozen)]
pub struct PySchema {
    schema: Schema,
    kinds: Vec<Kind>,
}

impl PySchema {
    fn kind(&self, name: &str) -> PyResult<Kind> {
        self.schema
            .fields()
            .iter()
            .position(|f| f.name() == name)
            .map(|i| self.kinds[i])
            .ok_or_else(|| failed(Error::UnknownField(name.into())))
    }

    /// Mapping entries in order, with string names.
    fn entries<'py>(row: &Bound<'py, PyAny>) -> PyResult<Vec<(String, Bound<'py, PyAny>)>> {
        let map = row
            .cast::<PyMapping>()
            .map_err(|_| PyTypeError::new_err("expected a mapping of field names to values"))?;
        map.items()?.iter().map(|item| item.extract()).collect()
    }

    fn case(&self, row: &Bound<'_, PyAny>) -> PyResult<Case> {
        let mut case = Case::new();
        for (name, value) in Self::entries(row)? {
            let kind = self.kind(&name)?;
            let wrong = || failed(Error::WrongType(name.clone()));
            if value.is_instance_of::<PyRange>() {
                if kind != Kind::Uint {
                    return Err(wrong());
                }
                case = span(case, &name, &value)?;
                continue;
            }
            let many = value.is_instance_of::<PyList>()
                || value.is_instance_of::<PyTuple>()
                || value.is_instance_of::<PyMutableSet>()
                || value.is_instance_of::<PyFrozenSet>();
            let scalars = if many {
                value
                    .try_iter()?
                    .map(|v| Scalar::read(kind, &name, &v?))
                    .collect::<PyResult<Vec<_>>>()?
            } else {
                vec![Scalar::read(kind, &name, &value)?]
            };
            let (mut numbers, mut labels, mut flags) = (Vec::new(), Vec::new(), [false; 2]);
            for scalar in scalars {
                match (kind, scalar) {
                    (Kind::Uint, Scalar::Uint(n)) => numbers.push(n),
                    (Kind::Choice, Scalar::Choice(s)) => labels.push(s),
                    (Kind::Flag, Scalar::Flag(b)) => flags[usize::from(b)] = true,
                    _ => return Err(wrong()),
                }
            }
            case = match kind {
                Kind::Uint => case.uints(name, numbers),
                Kind::Choice => case.choices(name, labels),
                Kind::Flag => match flags {
                    [true, true] => case,
                    // Neither value is allowed, so nothing matches.
                    [false, false] => case.flag(name.clone(), false).flag(name, true),
                    [_, yes] => case.flag(name, yes),
                },
            };
        }
        Ok(case)
    }

    fn cases(&self, rows: &Bound<'_, PyAny>) -> PyResult<Vec<Case>> {
        let mut out = Vec::new();
        for row in rows.try_iter()? {
            if out.len() >= (1 << 20) / self.kinds.len() {
                return Err(failed(Error::RuleTooLarge));
            }
            out.try_reserve(1)
                .map_err(|_| PyMemoryError::new_err("case allocation failed"))?;
            out.push(self.case(&row?)?);
        }
        Ok(out)
    }
}

fn span(case: Case, name: &str, value: &Bound<'_, PyAny>) -> PyResult<Case> {
    if !value.getattr("step")?.eq(1)? {
        return Err(PyValueError::new_err(format!(
            "range for field {name:?} needs step 1. Give a list of values instead"
        )));
    }
    let (start, stop) = (value.getattr("start")?, value.getattr("stop")?);
    let lo = integer(&start, name)?;
    let end = integer(&stop, name)?;
    if lo >= end {
        return Ok(case.range(name, 0..0));
    }
    let hi = end - 1u8;
    match (u128::try_from(lo), u128::try_from(hi)) {
        (Ok(lo), Ok(hi)) => Ok(case.range(name, lo..=hi)),
        _ => Err(failed(Error::OutOfRange(name.into()))),
    }
}

#[pymethods]
impl PySchema {
    #[new]
    #[pyo3(signature=(fields, *, length=None))]
    fn new(fields: &Bound<'_, PyAny>, length: Option<&Bound<'_, PyAny>>) -> PyResult<Self> {
        let (mut out, mut kinds) = (Vec::new(), Vec::new());
        for (name, spec) in Self::entries(fields)? {
            let (kind, field) = if spec.is(PyType::new::<PyBool>(spec.py())) {
                (Kind::Flag, Field::flag(name))
            } else if spec.is_instance_of::<PyInt>() && !spec.is_instance_of::<PyBool>() {
                let width = usize::try_from(integer(&spec, &name)?).unwrap_or(usize::MAX);
                (Kind::Uint, Field::uint(name, width))
            } else if spec.is_instance_of::<PyList>() || spec.is_instance_of::<PyTuple>() {
                (
                    Kind::Choice,
                    Field::choice(name, spec.extract::<Vec<String>>()?),
                )
            } else {
                return Err(PyTypeError::new_err(format!(
                    "field {name:?} must be a bit width, bool or a list of labels"
                )));
            };
            out.push(field);
            kinds.push(kind);
        }
        let mut schema = Schema::new(out).map_err(failed)?;
        if length.is_some() {
            let width = schema.domain().width().into_pyobject(fields.py())?;
            let d = domain(&width, length)?;
            schema = schema.with_len(d.length()).map_err(failed)?;
        }
        Ok(Self { schema, kinds })
    }
    /// Total key bits. Build matching inventories with Set(..., width=schema.width).
    #[getter]
    fn width(&self) -> usize {
        self.schema.domain().width()
    }
    #[getter]
    fn length(&self) -> BigUint {
        number(&self.schema.domain().length())
    }
    /// Encode a mapping that gives every field one value.
    fn key(&self, row: &Bound<'_, PyAny>) -> PyResult<BigUint> {
        let fields = self.schema.fields();
        let mut values: Vec<Option<Scalar>> = fields.iter().map(|_| None).collect();
        for (name, value) in Self::entries(row)? {
            let i = fields
                .iter()
                .position(|f| f.name() == name)
                .ok_or_else(|| failed(Error::UnknownField(name.clone())))?;
            if values[i].is_some() {
                return Err(failed(Error::Duplicate(name)));
            }
            values[i] = Some(Scalar::read(self.kinds[i], &name, &value)?);
        }
        let values = values
            .iter()
            .map(|v| v.as_ref().map(Scalar::value))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| failed(Error::WrongRow))?;
        let key = self.schema.key(&values).map_err(failed)?;
        Ok(BigUint::from_bytes_be(&key))
    }
    /// Decode an integer key into a dict in field order.
    fn row<'py>(&self, py: Python<'py>, key: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
        let key = super::key(self.schema.domain(), key)?;
        let out = PyDict::new(py);
        for (name, value) in self.schema.row(&key).map_err(failed)? {
            match value {
                Value::Uint(n) => out.set_item(name, n)?,
                Value::Flag(b) => out.set_item(name, b)?,
                Value::Choice(s) => out.set_item(name, s)?,
            }
        }
        Ok(out)
    }
    /// Require rows matching any case and no excluded case. Each case maps
    /// field names to a value, a list of values or a range. Fields left out
    /// accept every valid value, so {} requires every valid row.
    #[pyo3(signature=(*cases, exclude=None))]
    fn require(
        &self,
        py: Python<'_>,
        cases: &Bound<'_, PyTuple>,
        exclude: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<PyRequirement> {
        let cases = self.cases(cases.as_any())?;
        if exclude.is_some_and(|e| e.is_instance_of::<PyMapping>()) {
            return Err(PyTypeError::new_err(
                "exclude expects an iterable of mappings, for example [{}]",
            ));
        }
        let excluded = exclude.map_or(Ok(Vec::new()), |rows| self.cases(rows))?;
        py.detach(|| self.schema.require_except(cases, excluded))
            .map(PyRequirement)
            .map_err(failed)
    }
    fn __repr__(&self) -> String {
        let names: Vec<_> = self.schema.fields().iter().map(Field::name).collect();
        format!("Schema(width={}, fields={names:?})", self.width())
    }
}

/// An exact rule over the rows of a Schema.
#[pyclass(name = "Requirement", module = "sultanset", frozen)]
pub struct PyRequirement(Requirement);

impl PyRequirement {
    fn list(&self, stock: &PySet, limit: usize, all: bool) -> Result<Vec<BigUint>, Error> {
        let rows = match (&stock.0, all) {
            (Storage::Finite(s), true) => self.0.missing(s, limit),
            (Storage::Finite(s), false) => self.0.first_missing(s, limit),
            (Storage::General(s), true) => self.0.missing(s, limit),
            (Storage::General(s), false) => self.0.first_missing(s, limit),
        }?;
        let mut result = Vec::new();
        result
            .try_reserve_exact(rows.len())
            .map_err(|_| Error::Set(core_set::Error::Capacity))?;
        result.extend(rows.into_iter().map(|k| BigUint::from_bytes_be(&k)));
        Ok(result)
    }
}

#[pymethods]
impl PyRequirement {
    /// Exact number of required rows.
    fn cardinality(&self) -> BigUint {
        number(self.0.cardinality())
    }
    fn __contains__(&self, value: &Bound<'_, PyAny>) -> PyResult<bool> {
        with_key(self.0.schema().domain(), value, |k| {
            self.0.contains_bytes(k).map_err(|e| match e {
                Error::Set(e) => e,
                _ => core_set::Error::OutOfDomain,
            })
        })
    }
    /// Count required, covered, missing and extra rows of an inventory.
    fn coverage(&self, py: Python<'_>, stock: &PySet) -> PyResult<PyCoverage> {
        py.detach(|| match &stock.0 {
            Storage::Finite(s) => self.0.coverage(s),
            Storage::General(s) => self.0.coverage(s),
        })
        .map(PyCoverage)
        .map_err(failed)
    }
    /// Up to limit missing keys in ascending order, without a full count.
    fn first_missing(
        &self,
        py: Python<'_>,
        stock: &PySet,
        limit: &Bound<'_, PyAny>,
    ) -> PyResult<Vec<BigUint>> {
        let n = output_limit(limit)?;
        let result = py.detach(|| self.list(stock, n, false)).map_err(failed)?;
        py.check_signals()?;
        Ok(result)
    }
    /// Every missing key, or OverflowError if more than limit.
    #[pyo3(signature=(stock, *, limit))]
    fn missing(
        &self,
        py: Python<'_>,
        stock: &PySet,
        limit: &Bound<'_, PyAny>,
    ) -> PyResult<Vec<BigUint>> {
        let n = output_limit(limit)?;
        let result = py.detach(|| self.list(stock, n, true)).map_err(failed)?;
        py.check_signals()?;
        Ok(result)
    }
}

/// Exact counts from Requirement.coverage.
#[pyclass(name = "Coverage", module = "sultanset", frozen)]
pub struct PyCoverage(Coverage);

#[pymethods]
impl PyCoverage {
    fn __eq__(&self, other: &Self) -> bool {
        self.0 == other.0
    }

    #[getter]
    fn required(&self) -> BigUint {
        number(&self.0.required)
    }
    #[getter]
    fn covered(&self) -> BigUint {
        number(&self.0.covered)
    }
    #[getter]
    fn missing(&self) -> BigUint {
        number(&self.0.missing)
    }
    #[getter]
    fn extra(&self) -> BigUint {
        number(&self.0.extra)
    }
    fn __repr__(&self) -> String {
        let c = &self.0;
        format!(
            "Coverage(required={}, covered={}, missing={}, extra={})",
            c.required, c.covered, c.missing, c.extra
        )
    }
}

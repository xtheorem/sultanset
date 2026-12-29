//! Which required test combinations has a log missed? Paired with
//! `bindings/python/coverage_example.py`, which prints the same lines.
use sultanset::{
    AdaptiveSet, Error as SetError,
    coverage::{Case, Error, Field, Schema, Value},
};

fn main() -> Result<(), Error> {
    let schema = Schema::new([
        Field::choice("os", ["linux", "mac", "windows"]),
        Field::flag("ipv6"),
        Field::uint("retries", 4),
        Field::uint("seed", 64),
    ])?;
    // Linux needs every seed. Others need 1,000 seeds at up to three
    // retries. Nobody runs IPv6 on Windows.
    let need = schema.require_except(
        [
            Case::new().choice("os", "linux"),
            Case::new().range("retries", 0..=3).range("seed", 0..1000),
        ],
        [Case::new().choice("os", "windows").flag("ipv6", true)],
    )?;

    // The log: Linux seeds 0..500 on IPv4 without retries, one on a Mac.
    let mut log = Vec::new();
    for seed in 0..500 {
        log.push(schema.key(&[
            "linux".into(),
            false.into(),
            Value::Uint(0),
            Value::Uint(seed),
        ])?);
    }
    log.push(schema.key(&["mac".into(), true.into(), Value::Uint(9), Value::Uint(7)])?);
    let stock = AdaptiveSet::from_keys(schema.domain(), log)?;

    let report = need.coverage(&stock)?;
    println!("required {}", report.required);
    println!("covered {}", report.covered);
    println!("missing {}", report.missing);
    println!("extra {}", report.extra);

    // Asking for everything is refused before it fills memory. Ask for a few.
    let refused = need.missing(&stock, 100).unwrap_err();
    assert_eq!(refused, Error::Set(SetError::OutputLimit));
    let gaps = need.first_missing(&stock, 100)?;
    println!("listed {}", gaps.len());
    for (name, value) in schema.row(&gaps[0])? {
        match value {
            Value::Uint(n) => println!("{name} {n}"),
            Value::Flag(b) => println!("{name} {b}"),
            Value::Choice(s) => println!("{name} {s}"),
        }
    }
    Ok(())
}

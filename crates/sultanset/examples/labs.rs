//! Two labs with identical one- and two-switch counts. See bindings/python/labs.py.
use sultanset::AdaptiveSet;
use sultanset::coverage::{Case, Field, Schema};

fn test_key(i: u16, flip: u8) -> [u8; 128] {
    let mut key = [0; 128];
    for b in 0..12 {
        key[127 - 10 * b] = ((i >> b) & 1) as u8;
    }
    let label = i.min(4095 - i);
    if label < 12 {
        key[127] |= ([0, 3, 5, 6][usize::from(label / 3)] ^ flip) << 1;
    }
    key
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let words = (0..7).map(|i| Field::uint(format!("word{i}"), 128));
    let schema = Schema::new(words.chain([
        Field::uint("upper", 124),
        Field::uint("switches", 3),
        Field::flag("last"),
    ]))?;
    let rule = schema.require([Case::new().uint("switches", 7)])?;
    for (flip, lab) in [(0, 'A'), (1, 'B')] {
        let keys: Vec<_> = (0..4096).map(|i| test_key(i, flip)).collect();
        let log = AdaptiveSet::from_keys(schema.domain(), &keys)?;
        let report = rule.coverage(&log)?;
        let first = rule.first_missing(&log, 1)?;
        let mut expected = [0; 128];
        expected[127] = 14;
        assert_eq!(first, [expected.to_vec()]);
        assert_eq!(report.covered, (6 * u64::from(flip)).into());
        println!(
            "Lab {lab}  covered {}  first missing {}  buffer bytes {}",
            report.covered,
            first[0][127],
            log.retained_bytes()
        );
    }
    Ok(())
}

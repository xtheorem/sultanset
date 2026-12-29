use sultanset::{AdaptiveSet, Domain, Error, Rule, Set};

fn main() -> Result<(), Error> {
    let domain = Domain::new(1024)?;
    let mut keys = Vec::new();
    for flags in 0u16..4096 {
        let mut key = [0u8; 128];
        for bit in 0..12 {
            key[127 - 10 * bit] = ((flags >> bit) & 1) as u8;
        }
        keys.push(key);
    }
    let mut outlier = [0u8; 128];
    outlier[2] = 1; // bit 1000, counting from the low end
    keys.push(outlier);

    let seen = AdaptiveSet::from_keys(domain, &keys)?;
    let valid = Set::rule(domain, Rule::OddParity)?;
    assert_eq!(seen.intersection_count(&valid)?, 2049.into());
    assert!(seen.iter().eq(keys));
    println!("{:?}, {} bytes", seen.layout(), seen.retained_bytes());
    Ok(())
}

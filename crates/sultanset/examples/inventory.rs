//! Count and stream rejected stock without enumerating the allowed set.
use sultanset::{Domain, Error, Rule, Set};

fn number(key: Vec<u8>) -> u64 {
    u64::from_be_bytes(key.try_into().expect("64-bit stock"))
}

fn main() -> Result<(), Error> {
    let domain = Domain::with_len(64, 1000)?;
    let stock = Set::from_u64(domain, &[9, 7, 8, 9, 999])?;
    let odd = Set::rule(domain, Rule::Bit(63))?;
    let keys = stock.members(domain.all())?.map(number).collect::<Vec<_>>();
    println!("Stock {keys:?}");
    for run in stock.runs(domain.all())? {
        println!("Run [{}, {})", run.start, run.end);
    }
    let filter = stock.filter_by(&odd)?;
    let counts = filter.counts();
    println!(
        "Rejected {:?}",
        filter.rejected().map(number).collect::<Vec<_>>()
    );
    println!(
        "{} allowed, {} stocked, {} absent",
        odd.cardinality(),
        counts.overlap,
        counts.allowed_absent
    );
    assert_eq!(
        Set::from_u64(domain, &[1000]).err(),
        Some(Error::OutOfDomain)
    );

    let wide = Domain::new(1024)?;
    let mut high = [0u8; 128];
    high[0] = 128;
    let stock = Set::packed(wide, &[high, [0; 128], [255; 128], high])?;
    let allowed = Set::rule(wide, Rule::EqualHalves)?;
    let filter = stock.filter_by(&allowed)?;
    assert!(filter.rejected().eq([high.to_vec()]));
    let counts = filter.counts();
    println!(
        "1024-bit stock has {} rejected, {} allowed but absent",
        counts.rejected, counts.allowed_absent
    );
    Ok(())
}

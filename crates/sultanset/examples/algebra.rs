//! Change an inventory rule, then query a result too large to list.
use sultanset::{Domain, Error, Rule, Set};

fn main() -> Result<(), Error> {
    let d = Domain::with_len(64, 1000)?;
    let stock = Set::from_u64(d, &[9, 7, 8, 9, 999])?;
    let mut allowed = Set::rule(d, Rule::Bit(63))?;
    allowed.assign_u64(8, true)?;
    allowed.assign_u64(9, false)?;

    let rejected = stock.difference(&allowed)?;
    let accepted = stock.intersection(&allowed)?;
    assert!(rejected.members(d.all())?.eq([9u64.to_be_bytes()]));
    assert_eq!(
        accepted.union(&rejected)?.cardinality(),
        stock.cardinality()
    );
    println!(
        "{} accepted, {} rejected",
        accepted.cardinality(),
        rejected.cardinality()
    );
    println!("{} accepted below 10", accepted.rank(10)?);
    println!(
        "{} allowed but absent",
        allowed.difference(&stock)?.cardinality()
    );

    let wide = Domain::new(1024)?;
    let equal = Set::rule(wide, Rule::EqualHalves)?;
    let high = Set::rule(wide, Rule::Bit(0))?;
    let mut both = equal.intersection(&high)?;
    let first = both.select(0).expect("nonempty intersection");
    assert_eq!(first[0], 128);
    assert_eq!(&first[..64], &first[64..]);
    println!(
        "{} equal-halves keys have the top bit set",
        both.cardinality()
    );
    assert!(both.remove(&first)?);
    assert!(!both.remove(&first)?);
    assert!(both.insert(&first)?);
    assert_eq!(both.select(0), Some(first));
    assert_eq!(both.to_packed(1000).err(), Some(Error::OutputLimit));
    Ok(())
}

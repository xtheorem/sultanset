use std::collections::BTreeSet;
use sultanset::{AdaptiveSet, Domain, Error};

#[test]
fn every_stride_matches_a_tree() -> Result<(), Error> {
    for width in 1..=1024 {
        let d = Domain::new(width)?;
        let stride = d.byte_len();
        let keys = (0..75)
            .map(|i| {
                let mut k: Vec<_> = (0..stride)
                    .map(|j| ((i % 39 * 67 + j * 31) ^ j) as u8)
                    .collect();
                k[0] &= 255 >> (stride * 8 - width);
                k
            })
            .collect::<Vec<_>>();
        let distinct: BTreeSet<_> = keys.iter().cloned().collect();
        let expected: Vec<_> = distinct.iter().flatten().copied().collect();
        assert_eq!(d.sort_bytes(keys.concat())?, expected);
        assert_eq!(d.sort_bytes(expected.clone())?, expected);
        assert_eq!(d.sorted_keys(keys.iter().filter(|_| true))?, expected);
        assert!(d.validate_sorted_bytes(&expected).is_ok());
        assert_eq!(
            d.validate_sorted_bytes(&keys.concat()),
            Err(Error::UnsortedKeys)
        );
        assert!(AdaptiveSet::from_keys(d, &keys)?.iter().eq(distinct));
        assert_eq!(d.sort_bytes(Vec::new())?, Vec::<u8>::new());
    }
    Ok(())
}

#[test]
fn reject_partial_and_out_of_domain_keys() -> Result<(), Error> {
    let d = Domain::with_len(9, 257)?;
    assert_eq!(d.sort_bytes(vec![0]), Err(Error::WrongLength));
    assert_eq!(d.validate_sorted_bytes(&[0]), Err(Error::WrongLength));
    assert_eq!(d.sort_bytes(vec![1, 1, 0, 0]), Err(Error::OutOfDomain));
    assert_eq!(d.sort_bytes(vec![2, 0]), Err(Error::NonzeroPadding));
    assert_eq!(d.sort_bytes(vec![1, 0, 0, 0, 1, 0])?, [0, 0, 1, 0]);
    Ok(())
}

#[test]
fn page_to_domain_end() -> Result<(), Error> {
    use sultanset::{Rule, Set};
    let d = Domain::with_len(128, 10)?;
    let a = AdaptiveSet::from_u64(d, [7, 2, 7])?;
    let s = Set::from_u64(d, &[2, 7])?;
    assert!(a.members_from(7)?.eq(s.members_from(7)?));
    assert_eq!(a.members_from(7)?.count(), 1);
    assert_eq!(s.members_from(10)?.count(), 0);
    assert!(matches!(a.members_from(11), Err(Error::InvalidWindow)));
    let full = Domain::new(1024)?;
    let parity = Set::rule(full, Rule::OddParity)?;
    assert_eq!(parity.members_from(4)?.next(), parity.select(2));
    Ok(())
}

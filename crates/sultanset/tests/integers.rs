use sultanset::{Domain, Error, Rule, Set};

#[test]
fn edited_bit_overlap_checks_sparse_dense_and_inverted_cases() {
    for width in [9, 64, 1024] {
        let d = Domain::with_len(width, 257).unwrap();
        let keys: Vec<u64> = (0..257).filter(|i| i % 3 != 0).collect();
        let stock = Set::from_sorted_u64(d, &keys).unwrap();
        let mut rule = Set::rule(d, Rule::Bit(width - 1)).unwrap();
        for e in 0..=257 {
            if e != 0 {
                let x = e - 1;
                rule.assign_u64(x, x % 2 == 0).unwrap();
            }
            let expected = keys.iter().filter(|&&x| (x % 2 == 1) ^ (x < e)).count();
            assert_eq!(
                stock.intersection_count(&rule).unwrap().try_usize(),
                Ok(expected)
            );
            assert_eq!(
                rule.complement()
                    .intersection_count(&stock)
                    .unwrap()
                    .try_usize(),
                Ok(keys.len() - expected)
            );
            assert_eq!(
                stock.filter_by(&rule).unwrap().rejected_count().try_usize(),
                Ok(keys.len() - expected)
            );
        }
    }
}

#[test]
fn checked_sorted_import_and_bounded_export() {
    for width in [1, 7, 8, 9, 63, 64, 65, 256, 1024] {
        let d = Domain::new(width).unwrap();
        let max = if width >= 64 {
            u64::MAX
        } else {
            (1u64 << width) - 1
        };
        let mut s = Set::from_sorted_u64(d, &[0, max]).unwrap();
        assert_eq!(s.to_u64_vec(2).unwrap(), [0, max]);
        assert_eq!(s.to_u64_vec(1), Err(Error::OutputLimit));
        assert!(s.assign_u64(max, false).unwrap());
        assert_eq!(s.to_u64_vec(1).unwrap(), [0]);
        if width < 64 {
            assert_eq!(s.assign_u64(max + 1, true), Err(Error::OutOfDomain));
        }
        assert_eq!(
            Set::from_sorted_u64(d, &[0, max, max]).err(),
            Some(Error::UnsortedKeys)
        );
        assert_eq!(
            Set::from_sorted_u64(d, &[0, max, 0]).err(),
            Some(Error::UnsortedKeys)
        );
    }
    let d = Domain::with_len(64, 10).unwrap();
    assert_eq!(
        Set::from_sorted_u64(d, &[1, 4, 10]).err(),
        Some(Error::OutOfDomain)
    );
    let mut s = Set::rule(d, Rule::Bit(63)).unwrap();
    assert_eq!(s.assign_u64(10, true), Err(Error::OutOfDomain));
    s.assign_u64(6, true).unwrap();
    assert_eq!(s.to_u64_vec(6).unwrap(), [1, 3, 5, 6, 7, 9]);
    let wide = Domain::new(1024).unwrap();
    let big = Set::packed(wide, &[[0; 128], [255; 128]]).unwrap();
    assert_eq!(big.to_u64_vec(2), Err(Error::KeyOverflow));
    assert_eq!(
        big.complement().to_u64_vec(usize::MAX),
        Err(Error::OutputLimit)
    );
}

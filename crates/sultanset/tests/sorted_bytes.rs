use sultanset::{Domain, Error, Set};

#[test]
fn exhaustive_short_sequences_in_clipped_domains() {
    // Validate every sequence of up to four keys, including duplicates,
    // disorder, invalid padding and the upper endpoint of the domain.
    for length in 0..=4 {
        let d = Domain::with_len(2, length).unwrap();
        for n in 0..=4 {
            for mut code in 0..5usize.pow(n) {
                let bytes: Vec<_> = (0..n)
                    .map(|_| {
                        let value = (code % 5) as u8;
                        code /= 5;
                        value
                    })
                    .collect();
                let expected = bytes.iter().all(|&x| u64::from(x) < length)
                    && bytes.windows(2).all(|x| x[0] < x[1]);
                let result = Set::from_sorted_bytes(d, bytes.clone());
                assert_eq!(result.is_ok(), expected);
                if let Ok(s) = result {
                    assert_eq!(s.domain(), d);
                    assert_eq!(
                        s.to_u64_vec(4).unwrap(),
                        bytes.iter().copied().map(u64::from).collect::<Vec<_>>()
                    );
                }
            }
        }
    }
}

#[test]
fn all_widths_and_malformed_tails() {
    for w in 1..=1024 {
        let d = Domain::new(w).unwrap();
        let stride = d.byte_len();
        let zero = vec![0; stride];
        let mut max = vec![255; stride];
        max[0] >>= 8 * stride - w;
        let mut data = zero.clone();
        data.extend_from_slice(&max);
        let set = Set::from_sorted_bytes(d, data.clone()).unwrap();
        assert_eq!(set.cardinality(), &2.into());
        assert_eq!(set.select(0), Some(zero.clone()));
        assert_eq!(set.select(1), Some(max.clone()));
        for tail in [&zero, &max] {
            let mut bad = data.clone();
            bad.extend_from_slice(tail);
            assert_eq!(
                Set::from_sorted_bytes(d, bad).err(),
                Some(Error::UnsortedKeys)
            );
        }
        if stride > 1 {
            let mut bad = data.clone();
            bad.pop();
            assert_eq!(
                Set::from_sorted_bytes(d, bad).err(),
                Some(Error::WrongLength)
            );
        }
        if w % 8 != 0 {
            data[stride] |= 128;
            assert_eq!(
                Set::from_sorted_bytes(d, data).err(),
                Some(Error::NonzeroPadding)
            );
        }
        let short = Domain::with_len(w, 1).unwrap();
        assert_eq!(
            Set::from_sorted_bytes(short, [zero, max].concat()).err(),
            Some(Error::OutOfDomain)
        );
    }
}

#[test]
fn long_common_prefix_boundary_and_independent_edits() {
    let d = Domain::with_len(1024, 65536).unwrap();
    let keys: Vec<_> = (0u16..=u16::MAX)
        .step_by(3)
        .map(|i| {
            let mut key = [0; 128];
            key[126..].copy_from_slice(&i.to_be_bytes());
            key
        })
        .collect();
    let mut s = Set::from_sorted_bytes(d, keys.concat()).unwrap();
    let reference = Set::packed(d, &keys).unwrap();
    assert_eq!(
        s.intersection_count(&reference).unwrap(),
        *reference.cardinality()
    );
    s.assign_u64(255, false).unwrap();
    assert_eq!(
        s.intersection_count(&reference).unwrap().try_usize(),
        Ok(keys.len() - 1)
    );
    assert_eq!(reference.select(85), Some(keys[85].to_vec()));
    let mut bad = keys.concat();
    bad.extend_from_slice(keys.last().unwrap());
    assert_eq!(
        Set::from_sorted_bytes(d, bad).err(),
        Some(Error::UnsortedKeys)
    );
}

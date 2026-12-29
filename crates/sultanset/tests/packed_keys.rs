use sultanset::{Domain, Error, Set};

#[test]
fn borrowed_members_follow_edits_and_preserve_key_width() {
    for w in 1..=1024 {
        let d = Domain::new(w).unwrap();
        let zero = vec![0; d.byte_len()];
        let mut high = vec![255; d.byte_len()];
        high[0] >>= 8 * d.byte_len() - w;
        let mut s = Set::packed(d, &[&high, &zero, &high]).unwrap();
        assert_eq!(s.packed_keys().unwrap().len(), 2);
        assert!(
            s.packed_keys()
                .unwrap()
                .eq([zero.as_slice(), high.as_slice()])
        );
        s.remove(&zero).unwrap();
        assert!(s.packed_keys().unwrap().eq([high.as_slice()]));
        s.invert();
        assert!(matches!(s.packed_keys(), Err(Error::ExpectedPacked)));
        s.invert();
        s.remove(&high).unwrap();
        assert_eq!(s.packed_keys().unwrap().len(), 0);
    }
}

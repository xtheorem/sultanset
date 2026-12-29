use sultanset::{Domain, Error, Set};

#[test]
fn consume_arrays_and_commit_whole_batches() {
    let d = Domain::with_len(9, 400).unwrap();
    let mut s = Set::from_arrays(d, vec![[1, 0], [0, 1], [1, 0]]).unwrap();
    assert_eq!(s.to_u64_vec(2).unwrap(), [1, 256]);
    assert!(matches!(
        Set::from_arrays(d, vec![[0]]),
        Err(Error::WrongLength)
    ));
    assert!(matches!(
        Set::from_arrays(d, vec![[2, 0]]),
        Err(Error::NonzeroPadding)
    ));
    assert_eq!(
        s.assign_batch(vec![0, 1, 1, 144], false, 4),
        Err(Error::OutOfDomain)
    );
    assert_eq!(
        s.assign_batch(vec![0, 1, 1, 0], false, 3),
        Err(Error::Capacity)
    );
    assert_eq!(s.to_u64_vec(2).unwrap(), [1, 256]);
    s.assign_batch(vec![0, 1, 0, 1], false, 4).unwrap();
    s.assign_batch(vec![1, 0, 0, 2], true, 4).unwrap();
    assert_eq!(s.to_u64_vec(2).unwrap(), [2, 256]);
    let d = Domain::new(1024).unwrap();
    let repeated = vec![[42; 128]; 10000];
    assert_eq!(Set::packed(d, &repeated).unwrap().cardinality(), &1.into());
    assert_eq!(
        Set::from_arrays(d, repeated).unwrap().cardinality(),
        &1.into()
    );
}

#[test]
fn validate_before_batch_changes() {
    let d = Domain::new(16).unwrap();
    let mut empty = Set::from_u64(d, &[]).unwrap();
    assert_eq!(
        empty.assign_batch(vec![1], false, 1),
        Err(Error::WrongLength)
    );
    empty.assign_batch(vec![0, 1], false, 2).unwrap();
    for mut s in [
        empty.complement(),
        Set::rule(d, sultanset::Rule::OddParity).unwrap(),
    ] {
        s.assign_batch(vec![0, 1, 0, 2], false, 4).unwrap();
        s.assign_batch(vec![0, 3], true, 2).unwrap();
        assert!(!s.contains_u64(1).unwrap() && !s.contains_u64(2).unwrap());
        assert!(s.contains_u64(3).unwrap());
    }
    let d = Domain::with_len(1024, 256).unwrap();
    let mut keys = vec![[0; 128]; 4];
    for (key, x) in keys.iter_mut().zip([255, 1, 2, 1]) {
        key[127] = x;
    }
    assert_eq!(
        Set::packed(d, &keys).unwrap().to_u64_vec(3).unwrap(),
        [1, 2, 255]
    );
    keys[3][0] = 1;
    assert!(matches!(Set::packed(d, &keys), Err(Error::OutOfDomain)));
}

#[cfg(feature = "snapshots")]
mod frames {
    use super::*;
    use sultanset::{
        AdaptiveSet, Rule,
        snapshot::{self, InventoryView, Limits},
    };
    #[test]
    fn adaptive_matches_restored_inventory() {
        let l = Limits::default();
        for width in [1, 7, 8, 9, 24, 64, 256, 1024] {
            let d = Domain::new(width).unwrap();
            let n = if width < 8 { 1 << width } else { 256 };
            for values in [vec![], vec![0], (0..n).filter(|x| x % 3 != 1).collect()] {
                let a = AdaptiveSet::from_u64(d, values.iter().copied()).unwrap();
                let frame = snapshot::encode_adaptive(&a, l).unwrap();
                let plain = Set::from_u64(d, &values).unwrap();
                assert_eq!(frame, snapshot::encode(&plain, l).unwrap());
                let view = InventoryView::new(&frame, l).unwrap();
                assert_eq!(view.domain(), d);
                assert_eq!(view.len(), values.len());
                for key in 0..n {
                    let mut raw = vec![0; d.byte_len()];
                    *raw.last_mut().unwrap() = key as u8;
                    assert_eq!(view.contains_bytes(&raw).unwrap(), values.contains(&key));
                }
                for end in 0..frame.len() {
                    assert!(InventoryView::new(&frame[..end], l).is_err());
                }
            }
        }
    }

    #[test]
    fn forced_encodings_and_resealed_prefix_errors() {
        use sultanset::adaptive::{Layout, Options};
        let d = Domain::with_len(32, 200).unwrap();
        let keys = d.sorted_u64([1, 2, 3, 4]).unwrap();
        let l = Limits::default();
        for layout in [Layout::Projected, Layout::MaskedList, Layout::Dense] {
            let a = AdaptiveSet::from_sorted_bytes(
                d,
                keys.clone(),
                Options::default().with_layout(layout),
            )
            .unwrap();
            assert_eq!(a.layout(), layout);
            let frame = snapshot::encode_adaptive(&a, l).unwrap();
            assert_eq!(InventoryView::new(&frame, l).unwrap().len(), 4);
            assert!(
                snapshot::encode_adaptive(
                    &a,
                    Limits {
                        max_bytes: frame.len() - 1,
                        ..l
                    }
                )
                .is_err()
            );
            assert!(
                snapshot::encode_adaptive(
                    &a,
                    Limits {
                        max_key_bytes: 15,
                        ..l
                    }
                )
                .is_err()
            );
            // Four front-coded rows after 14 bytes of header and a clipped endpoint.
            let mut body = frame[..frame.len() - 4].to_vec();
            assert_eq!(&body[18..], &[3, 1, 3, 2, 3, 3, 3, 4]);
            body.truncate(24);
            for tail in [
                &[4, 4][..],
                &[2, 0, 4],
                &[3, 4, 5],
                &[3],
                &[3, 2],
                &[3, 3],
                &[3, 200],
            ] {
                let mut forged = body.clone();
                forged.extend_from_slice(tail);
                forged.extend(crc32fast::hash(&forged).to_be_bytes());
                assert!(InventoryView::new(&forged, l).is_err());
                assert!(snapshot::decode(&forged, l).is_err());
            }
        }
    }

    #[test]
    fn reject_non_inventory_and_forged_rows() {
        let d = Domain::with_len(8, 200).unwrap();
        let l = Limits::default();
        let plain = Set::from_u64(d, &[5, 6]).unwrap();
        for s in [plain.complement(), Set::rule(d, Rule::OddParity).unwrap()] {
            assert!(InventoryView::new(&snapshot::encode(&s, l).unwrap(), l).is_err());
        }
        let mut bytes = snapshot::encode(&plain, l).unwrap();
        assert_eq!(
            InventoryView::new(&bytes, l)
                .unwrap()
                .contains_bytes(&[200]),
            Err(Error::OutOfDomain)
        );
        let end = bytes.len() - 4;
        for value in [4, 5, 200] {
            bytes[end - 1] = value;
            let crc = crc32fast::hash(&bytes[..end]);
            bytes[end..].copy_from_slice(&crc.to_be_bytes());
            assert!(InventoryView::new(&bytes, l).is_err());
            assert!(snapshot::decode(&bytes, l).is_err());
        }
    }
}

use std::collections::BTreeSet;
use sultanset::{Domain, Error, Set};

#[test]
fn concentrated_ranges_with_outliers_and_edits() {
    for width in [16, 57, 64, 257, 1024] {
        let d = Domain::new(width).unwrap();
        let key = |v: u16| {
            let mut bytes = vec![255; d.byte_len()];
            bytes[0] >>= (8 - width % 8) % 8;
            bytes[d.byte_len() - 2..].copy_from_slice(&v.to_be_bytes());
            bytes
        };
        let a: BTreeSet<_> = (0..=u16::MAX)
            .step_by(13)
            .chain([u16::MAX])
            .map(key)
            .collect();
        let xs: Vec<_> = a.iter().collect();
        let p = Set::packed(d, &xs).unwrap();
        let mut b: BTreeSet<_> = (1024..3072)
            .chain(49152..51200)
            .chain([0, u16::MAX])
            .map(key)
            .collect();
        let mut q = Set::packed(d, &b.iter().collect::<Vec<_>>()).unwrap();
        for (value, present) in [(0, true), (0, false), (u16::MAX, false), (32773, true)] {
            if present {
                b.insert(key(value));
            } else {
                b.remove(&key(value));
            }
            q.assign(&key(value), present).unwrap();
            let expected = a.intersection(&b).count();
            assert_eq!(p.intersection_count(&q).unwrap().try_usize(), Ok(expected));
            assert_eq!(q.intersection_count(&p).unwrap().try_usize(), Ok(expected));
        }
    }
}

#[test]
fn every_width_both_orders_and_nonzero_high_bits() {
    for width in 1..=1024 {
        let d = Domain::new(width).unwrap();
        let key = |v: usize| {
            let mut bytes = vec![0; d.byte_len()];
            for bit in 0..width.min(12) {
                // Exercise padding and comparisons both before and after byte 8.
                let pos = if bit % 2 == 0 {
                    bit / 2
                } else {
                    width - 1 - bit / 2
                };
                bytes[d.byte_len() - 1 - pos / 8] |= (((v >> bit) & 1) << (pos % 8)) as u8;
            }
            bytes
        };
        let large: BTreeSet<_> = (0..1024).map(|i| key(i * 3)).collect();
        let xs: Vec<_> = large.iter().collect();
        let a = Set::packed(d, &xs).unwrap();
        for n in [0, 3, 40, 512] {
            let ys: Vec<_> = (0..n).rev().map(|i| key(4095 - i * 7)).collect();
            let b = Set::packed(d, &ys).unwrap();
            let small = ys.into_iter().collect::<BTreeSet<_>>();
            let expected = large.intersection(&small).count();
            assert_eq!(a.intersection_count(&b).unwrap().try_usize(), Ok(expected));
            assert_eq!(b.intersection_count(&a).unwrap().try_usize(), Ok(expected));
        }
    }
}

#[test]
fn clipped_edited_and_disjoint_inputs() {
    let d = Domain::with_len(64, 4097).unwrap();
    let mut a = Set::from_sorted_u64(d, &(0..4096).step_by(2).collect::<Vec<_>>()).unwrap();
    let mut b = Set::from_u64(d, &[4096, 4096]).unwrap();
    assert_eq!(a.intersection_count(&b).unwrap(), 0.into());
    a.assign_u64(4096, true).unwrap();
    b.assign_u64(0, true).unwrap();
    b.assign_u64(4095, true).unwrap();
    assert_eq!(b.intersection_count(&a).unwrap(), 2.into());
    assert_eq!(a.intersection_count(&b.complement()).unwrap(), 2047.into());
    let empty = Set::from_u64(Domain::new(64).unwrap(), &[]).unwrap();
    assert_eq!(a.intersection_count(&empty), Err(Error::WrongDomain));
}

use std::{collections::BTreeSet, num::NonZeroUsize};
use sultanset::{
    AdaptiveSet, Domain, Error, KeyBuffer, Set,
    adaptive::{Layout, Options},
};

#[test]
fn all_layout_pairs_match_ordered_set_algebra() -> Result<(), Error> {
    let d = Domain::new(1024)?;
    let make = |offset: u64| {
        let mut keys: BTreeSet<_> = (0..4096)
            .filter(|i| !(i + offset).is_multiple_of(17))
            .map(|i| (i << 32) | offset)
            .collect();
        keys.extend([(100 << 32) | (1 - offset), (303 << 32) | 2, 1 << 52]);
        keys
    };
    let (a, b) = (make(0), make(1));
    let key = |x: u64| {
        let mut k = [0x73; 128];
        k[120..].copy_from_slice(&x.to_be_bytes());
        k
    };
    let layouts = |xs: &BTreeSet<u64>| {
        let raw = xs.iter().copied().flat_map(key).collect::<Vec<_>>();
        [
            Layout::Packed,
            Layout::Projected,
            Layout::MaskedList,
            Layout::Dense,
            Layout::MaskedExceptions,
            Layout::DenseExceptions,
            Layout::Regional,
        ]
        .map(|layout| {
            AdaptiveSet::from_sorted_bytes(d, raw.clone(), Options::default().with_layout(layout))
                .unwrap()
        })
    };
    let (left, right) = (layouts(&a), layouts(&b));
    let expected =
        [&a & &b, &a | &b, &a ^ &b, &a - &b].map(|xs| xs.into_iter().map(key).collect::<Vec<_>>());
    for x in &left {
        for y in &right {
            let results = [
                x.intersection(y)?,
                x.union(y)?,
                x.symmetric_difference(y)?,
                x.difference(y)?,
            ];
            for (actual, want) in results.iter().zip(&expected) {
                assert!(
                    actual.packed_keys()?.eq(want.iter().map(|k| &k[..])),
                    "{:?} {:?}",
                    x.layout(),
                    y.layout()
                );
            }
        }
        let empty = AdaptiveSet::from_sorted(d, vec![])?;
        assert_eq!(x.intersection(&empty)?.cardinality(), &0.into());
        assert!(empty.union(x)?.packed_keys()?.eq(x.iter()));
        assert!(x.difference(&empty)?.packed_keys()?.eq(x.iter()));
        let other = AdaptiveSet::from_sorted(Domain::with_len(1024, 99)?, vec![])?;
        assert!(matches!(x.union(&other), Err(Error::WrongDomain)));
    }
    Ok(())
}

#[test]
fn wide_sort_matches_standard_order_across_worker_caps() -> Result<(), Error> {
    let d = Domain::new(1024)?;
    let mut data = vec![[0x47; 128]; 131_073];
    for (i, k) in data.iter_mut().enumerate() {
        let x = (i as u64).wrapping_mul(0x9e3779b97f4a7c15);
        k[120..].copy_from_slice(&x.to_be_bytes());
        if i % 13 == 0 {
            k[120..].fill(0);
        }
    }
    for skew in [false, true] {
        if skew {
            data[123][0] = 0xff;
        }
        let mut expected = data.clone();
        expected.sort_unstable();
        expected.dedup();
        for workers in [1, 2, usize::MAX] {
            let cap = NonZeroUsize::new(workers).unwrap();
            let mut keys = KeyBuffer::with_count(d, data.len())?;
            for part in data.as_flattened().chunks(16387) {
                keys.push(part)?;
            }
            let result = keys.finish_with_max_workers(cap)?;
            assert_eq!(result, expected.as_flattened());
        }
    }
    let mut descending = data;
    descending.sort_unstable_by(|a, b| b.cmp(a));
    let actual = d.sort_bytes(descending.as_flattened().to_vec())?;
    descending.reverse();
    descending.dedup();
    assert_eq!(actual, descending.as_flattened());
    assert_eq!(
        Domain::new(1023)?.sort_bytes(vec![255; 128]),
        Err(Error::NonzeroPadding)
    );
    assert_eq!(
        Domain::with_len(1024, 3)?.sort_bytes(vec![255; 128]),
        Err(Error::OutOfDomain)
    );
    Ok(())
}

#[cfg(feature = "snapshots")]
#[test]
fn prefix_skip_agrees_with_unspecialized_encoding() -> Result<(), Error> {
    use sultanset::snapshot;
    for prefix in [0, 1, 30, 63, 64, 119, 120, 125, 126] {
        for byte in [0, 0xac] {
            let raw = (0u16..450)
                .flat_map(|i| {
                    let mut k = [0; 128];
                    k[..prefix].fill(byte);
                    k[prefix..prefix + 2].copy_from_slice(&i.to_be_bytes());
                    k
                })
                .collect::<Vec<_>>();
            let d = Domain::new(1024)?;
            let packed = Set::from_sorted_bytes(d, raw.clone())?;
            let independent = AdaptiveSet::from_sorted_bytes(
                d,
                raw,
                Options::default().with_layout(Layout::Regional),
            )?;
            let bytes = snapshot::encode(&packed, Default::default()).unwrap();
            assert_eq!(
                bytes,
                snapshot::encode_adaptive(&independent, Default::default()).unwrap()
            );
            let actual = snapshot::decode(&bytes, Default::default()).unwrap();
            assert!(actual.packed_keys()?.eq(packed.packed_keys()?));
        }
    }
    Ok(())
}

#[test]
fn batch_edits_match_individual_edits_and_preserve_boundaries() -> Result<(), Error> {
    for width in [8, 32, 64, 65, 1024] {
        let d = Domain::new(width)?;
        let top = if width == 8 {
            255
        } else if width == 32 {
            u32::MAX as u64
        } else {
            u64::MAX
        };
        let mut actual = Set::from_u64(d, &[0, 2, 3, 7, 41, 101, top])?;
        let mut expected = actual.clone();
        for i in 0..100u64 {
            let mut batch: Vec<_> = match i % 6 {
                0 => (top - 15..=top).rev().collect(),
                1 => (0..15).rev().collect(),
                2 => vec![6, 41, 6, 40, 13],
                3 => vec![i, i],
                _ => (0..42).map(|j| (j * 37 + i * 29) % 173).collect(),
            };
            let present = i % 5 < 3;
            let mut bytes = vec![];
            for x in batch.drain(..) {
                expected.assign_u64(x, present)?;
                let n = d.byte_len();
                bytes.resize(bytes.len() + n.saturating_sub(8), 0);
                bytes.extend_from_slice(&x.to_be_bytes()[8usize.saturating_sub(n)..]);
            }
            actual.assign_batch(bytes, present, usize::MAX)?;
            assert_eq!(actual.cardinality(), expected.cardinality());
            assert!(actual.packed_keys()?.eq(expected.packed_keys()?));
        }
    }
    Ok(())
}

//! Compiled by release.py as a separate downstream crate with no dev dependencies.
use sultanset::{Domain, Order, Rule, Set, adaptive, snapshot};
use sultanset_store::{ChangeFormat, Options, Store};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    use sultanset::roaring::{decode32, decode64, encode32, encode64};
    let ids = sultanset::AdaptiveSet::from_u64(Domain::new(32)?, [7, u32::MAX as u64])?;
    let wire = encode32(&ids, 2, 256)?;
    assert!(ids.iter().eq(decode32(&wire, 2, 256)?.iter()));
    let ids = sultanset::AdaptiveSet::from_u64(Domain::new(64)?, [7, u64::MAX])?;
    let wire = encode64(&ids, 2, 256)?;
    assert!(ids.iter().eq(decode64(&wire, 2, 256)?.iter()));
    // Exercise both array and bitmap dispatch through the packaged API.
    for (p, q) in [(101, 103), (5, 7)] {
        let left: Vec<u32> = (0..65536).filter(|i| i % p < 2).collect();
        let right: Vec<u32> = (0..65536).filter(|i| i % q < 3).collect();
        let a = sultanset::Prepared32::from_sorted(&left)?;
        let b = sultanset::Prepared32::from_sorted(&right)?;
        let expected = left
            .iter()
            .filter(|v| right.binary_search(v).is_ok())
            .count();
        assert_eq!(a.intersection_count(&b), expected);
    }
    let d = Domain::new(1024)?;
    let ids = sultanset::AdaptiveSet::from_u64(d, [7, 2, 7])?;
    assert_eq!(ids.count_below(7)?, 1.into());
    assert_eq!(ids.rank_bytes(&ids.select(1).unwrap())?, 1.into());
    assert_eq!(ids.members_from(7)?.count(), 1);
    let rule = Set::rule(d, Rule::OddParity)?;
    assert_eq!(rule.intersection_count(&ids)?, 2.into());
    assert_eq!(ids.intersection_count(&ids)?, 2.into());
    let mut allowed = Set::rule(d, Rule::EqualHalves)?;
    assert!(allowed.assign_u64(1, true)?);
    let snapshot = snapshot::encode(&allowed, Default::default())?;
    let restored = snapshot::decode(&snapshot, Default::default())?;
    assert_eq!(allowed.cardinality(), restored.cardinality());
    assert!(restored.contains_bytes(&[0xff; 128])?);

    let inventory: Vec<_> = (0u16..2048)
        .map(|i| {
            let mut key = [0; 128];
            key[126..].copy_from_slice(&i.to_be_bytes());
            key
        })
        .collect();
    let (compact, receipt) = adaptive::AdaptiveSet::from_sorted_bytes_explained(
        d,
        inventory.concat(),
        adaptive::Options::default(),
    )?;
    assert!(compact.retained_bytes() < inventory.len() * 128);
    assert_eq!(compact.intersection_count(&restored)?, 2.into());
    assert!(compact.contains_bytes(&inventory[1000])?);
    assert_eq!(receipt.gap_bytes(), Some(0));
    let retry = adaptive::AdaptiveSet::try_import(
        d,
        inventory.concat(),
        adaptive::Options {
            max_bytes: 1,
            ..Default::default()
        },
    )
    .unwrap_err();
    let (again, _) = adaptive::AdaptiveSet::try_import(d, retry.input, Default::default())?;
    assert_eq!(again.overlap(&compact)?, 2048.into());
    assert!(compact.members(7..11)?.eq(inventory[7..11].iter().cloned()));
    let packed = compact.to_packed(2048)?;
    let unpacked = snapshot::decode(
        &snapshot::encode(&packed, Default::default())?,
        Default::default(),
    )?;
    assert_eq!(compact.intersection_count(&unpacked)?, 2048.into());
    assert!(compact.iter().eq(inventory));

    // The order is part of a combined diagram's meaning on disk.
    let small = Domain::with_len(5, 29)?;
    let order = Order::Custom(&[3, 0, 4, 1, 2]);
    let high = Set::symbolic(small, Rule::Bit(0), order)?;
    let low = Set::symbolic(small, Rule::Bit(4), order)?;
    let both = high.intersection(&low)?;
    let data = snapshot::encode(&both, Default::default())?;
    let copy = snapshot::decode(&data, Default::default())?;
    assert_eq!(copy.to_u64_vec(6)?, [17, 19, 21, 23, 25, 27]);
    assert_eq!(copy.rank(23)?, 3.into());
    assert_eq!(copy.select(3), Some(vec![23]));

    let options = Options::default();
    assert!(Store::create("other.db-WAL", d, options).is_err());
    assert!(!std::path::Path::new("other.db-WAL").exists());
    let mut a = Store::create("a.db", d, options)?;
    let mut b = Store::create("b.db", d, options)?;
    a.assign(&[0; 128], true)?;
    b.assign(&[0xff; 128], true)?;
    let mut data = Vec::new();
    let (format, summary) = a.write_smallest_changes(&mut b, &mut data, 406)?;
    assert_eq!(format, ChangeFormat::Sdc5);
    assert_eq!(summary.symmetric_difference_count(), 2.into());
    assert_eq!(data.len(), 406);
    let generation = b.sync()?;
    drop(b);
    let mut reopened = Store::open_checked("b.db", options, generation)?;
    let explicit = reopened.to_packed(1)?;
    assert_eq!(explicit.intersection_count(&restored)?, 1.into());
    // Of the two store keys, only zero belongs to the inventory. The all-ones key belongs to
    // the equal-halves rule, but falls outside our finite list.
    assert_eq!(compact.intersection_count(&explicit)?, 0.into());
    assert_eq!(compact.intersection_count(&a.to_packed(1)?)?, 1.into());

    // An outlier lives outside the dense core. Carry it through a snapshot,
    // two store prefixes, a refused batch and a rollback on close.
    let mut bytes = compact.to_sorted_bytes(2048)?;
    bytes.extend([255; 128]);
    let (dirty, _) = adaptive::AdaptiveSet::try_import(d, bytes, Default::default())?;
    assert_eq!(dirty.layout(), adaptive::Layout::DenseExceptions);
    assert_eq!(dirty.overlap(&compact)?, 2048.into());
    let saved = snapshot::encode(&dirty.to_packed(2049)?, Default::default())?;
    let copy = snapshot::decode(&saved, Default::default())?;
    let edits: Vec<_> = copy.packed_keys()?.map(|key| (key, true)).collect();
    let mut disk = Store::create("dense.db", d, options)?;
    assert_eq!(disk.assign_batch(&edits)?, 2049);
    assert!(
        disk.assign_batch(&[(&[0; 128], false), (&[], true)])
            .is_err()
    );
    let generation = disk.sync()?;
    disk.assign(&[0; 128], false)?;
    disk.assign(&[255; 128], false)?;
    drop(disk);
    let mut disk = Store::open_checked("dense.db", options, generation)?;
    assert!(disk.to_packed(2048).is_err());
    let recovered = disk.to_packed(2049)?;
    assert!(recovered.packed_keys()?.eq(copy.packed_keys()?));
    Ok(())
}

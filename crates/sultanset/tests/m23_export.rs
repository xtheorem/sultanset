//! One ordered export contract across all three editable inventories.
use sultanset::{Domain, Error, FixedSet, IndexedFixedSet, MutableSet};

// Cross the 8-bit slot boundary with keys differing only in their low bytes.
// Emptying by removal leaves a nontrivial free permutation for the next pass.
#[test]
fn wide_slots_survive_complete_drains_and_refills() -> Result<(), Error> {
    let key = |n: u16| {
        let mut bytes = [0xff; 128];
        bytes[126..].copy_from_slice(&n.to_be_bytes());
        bytes
    };
    let mut ids = IndexedFixedSet::new(Domain::new(1024)?, 257)?;
    let mut out = vec![0; 257 * 128];
    for start in [0, 1000, 65279] {
        let keys = (0..257).map(|i| key(start + i));
        for id in keys.clone().rev() {
            assert!(ids.insert(&id)?);
        }
        assert_eq!(ids.write_sorted(&mut out)?, out.len());
        assert!(out.as_chunks::<128>().0.iter().copied().eq(keys));
        for i in 0..257 {
            assert!(ids.remove(&key(start + ((i * 17) % 257)))?);
        }
        assert!(ids.is_empty());
    }
    Ok(())
}

#[test]
fn sorted_output_obeys_the_same_byte_limit() -> Result<(), Error> {
    for (width, length) in [
        (1, 0),
        (7, 93),
        (8, 256),
        (13, 5001),
        (17, 87234),
        (1024, 100000),
    ] {
        let d = Domain::with_len(width, length)?;
        let keys = d.sorted_u64((0..length).filter(|&n| n < 6000 || n % 997 == 0))?;
        let n = keys.len() / d.byte_len();
        let mut packed = FixedSet::new(d, n)?;
        let mut indexed = IndexedFixedSet::new(d, n)?;
        let mut live = MutableSet::new(d);
        for key in keys.chunks_exact(d.byte_len()) {
            packed.insert(key)?;
            indexed.insert(key)?;
            live.insert(key)?;
        }
        live.optimize(usize::MAX)?;
        let check = |write: &dyn Fn(&mut [u8]) -> Result<usize, Error>| {
            let mut out = vec![0x5a; keys.len() + 1];
            if !keys.is_empty() {
                assert_eq!(write(&mut out[..keys.len() - 1]), Err(Error::OutputLimit));
                assert!(out.iter().all(|&b| b == 0x5a));
            }
            assert_eq!(write(&mut out), Ok(keys.len()));
            assert_eq!(&out[..keys.len()], keys);
            assert_eq!(out[keys.len()], 0x5a);
        };
        check(&|buf| packed.write_sorted(buf));
        check(&|buf| indexed.write_sorted(buf));
        check(&|buf| live.write_sorted(buf));
    }
    Ok(())
}

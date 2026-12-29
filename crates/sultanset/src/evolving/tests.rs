//! Compare the incremental counters with a recount of the actual buffers.
use super::*;

fn audit(set: &MutableSet) {
    let regions: Vec<_> = set.regions.iter().collect();
    assert_eq!(set.stats.regions, regions.len());
    assert_eq!(
        set.stats.dense_regions,
        regions.iter().filter(|(_, r)| r.is_dense()).count()
    );
    assert_eq!(
        set.stats.retained_bytes,
        regions
            .iter()
            .map(|(p, r)| entry_bytes(p) + r.buffer_bytes())
            .sum()
    );
    assert_eq!(set.len, regions.iter().map(|(_, r)| r.len()).sum());
    for (_, region) in regions {
        let mut visited = Vec::new();
        region.for_each(|offset| visited.push(offset));
        assert!(visited.is_sorted_by(|a, b| a < b));
        assert_eq!(visited.len(), region.len());
        assert!(!visited.is_empty(), "empty regions leave the directory");
        assert!(region.buffer_bytes() >= region.len().div_ceil(8));
    }
}

#[test]
fn counters_match_a_recount_after_every_edit() -> Result<(), Error> {
    for (width, span) in [(5, 32), (9, 512), (20, 3000), (1024, 700)] {
        for (convert, compact) in [(0, 0), (0, 512), (100, 0), (usize::MAX, usize::MAX)] {
            let domain = Domain::new(width)?;
            let mut set = MutableSet::new(domain)
                .with_auto(convert)
                .with_auto_compaction(compact);
            audit(&set);
            let mut state = 0x9e37_79b9_7f4a_7c15u64;
            for step in 0..6000u64 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                // Straddle a window boundary when the domain has one.
                let base = if width > 16 { 65_536 - span / 2 } else { 0 };
                let value = base + state % span;
                // Alternate between mostly filling and mostly draining.
                let present = (state >> 40) % 10 < if step / 1500 % 2 == 0 { 9 } else { 1 };
                let key = domain.sorted_u64([value])?;
                set.assign(&key, present)?;
                if step % 977 == 0 {
                    set.optimize(state as usize % 10_000)?;
                }
                audit(&set);
            }
            for value in 0..70_000u64.min(1 << width.min(17)) {
                set.remove(&domain.sorted_u64([value])?)?;
            }
            audit(&set);
            assert_eq!(set.stats.retained_bytes, 0);
            assert_eq!(set.stats.dense_regions, 0);
        }
    }
    Ok(())
}

#[test]
fn an_empty_or_tiny_domain_has_a_small_bitmap() -> Result<(), Error> {
    for (width, length, words) in [
        (1, 0, 0),
        (1024, 0, 0),
        (1, 1, 1),
        (64, 65, 2),
        (64, 65_536, 1024),
        (64, 65_537, 1024),
    ] {
        let domain = Domain::with_len(width, length)?;
        assert_eq!(MutableSet::new(domain).words, words);
    }
    Ok(())
}

#[test]
fn a_clone_recounts_its_buffers_and_empties_to_zero() -> Result<(), Error> {
    let domain = Domain::new(32)?;
    let mut set = MutableSet::new(domain);
    // Growth leaves spare room in the first list. The second is a bitmap.
    set.assign_batch(&domain.sorted_u64(65_536..71_536)?, true)?;
    assert_eq!(set.optimize(usize::MAX)?, 1);
    let sparse = domain.sorted_u64(0..1025)?;
    set.assign_batch(&sparse, true)?;
    let copy = set.clone();
    audit(&copy);
    assert!(copy.stats.retained_bytes < set.stats.retained_bytes);
    assert_eq!(copy.stats.conversions, 1);

    for mut set in [copy, set] {
        for value in (0..1025).chain(65_536..71_536) {
            assert!(set.remove(&domain.sorted_u64([value])?)?);
        }
        audit(&set);
        assert_eq!(set.stats.regions, 0);
        assert_eq!(set.stats.dense_regions, 0);
        assert_eq!(set.stats.retained_bytes, 0);
    }
    Ok(())
}

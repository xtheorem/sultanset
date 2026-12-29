use super::super::SAMPLE;
use super::*;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn flat(keys: &mut Vec<Vec<u8>>) -> Vec<u8> {
    keys.sort_unstable();
    keys.dedup();
    keys.concat()
}

struct Trial {
    observed: Mask,
    rare: Rare,
    old: Option<Mask>,
    new: Option<Proposal>,
    complete: bool,
}

/// Repeat the exact steps of `refine` on a list small enough to be its own
/// sample.
fn trial(raw: &[u8], stride: usize) -> Option<Trial> {
    let keys = raw.chunks_exact(stride);
    let n = keys.len();
    assert!((3..=SAMPLE).contains(&n));
    let observed = Mask::observe(keys.clone(), stride);
    let rare = observed.rare(&keys, n.div_ceil(4))?;
    let groups = rare.groups(keys.clone(), n, usize::BITS as usize);
    let old = observed.cheapest(&rare, &groups, n, stride, |lost| {
        (lost <= n / 2).then_some(lost)
    });
    let (new, complete) = search(&observed, old, &rare, &groups, keys.clone(), stride);
    // The step after this one may improve the result again.
    let shipped = observed.rarely(&rare, n.div_ceil(4), keys, stride);
    assert_eq!(format!("{shipped:?}"), format!("{new:?}"));
    Some(Trial {
        observed,
        rare,
        old,
        new,
        complete,
    })
}

fn bytes(mask: &Mask, n: usize, stride: usize, dense: bool) -> usize {
    mask.bytes(n, stride, dense).unwrap_or(usize::MAX)
}

/// The cheaper offer of a proposal.
fn least(proposal: Option<Proposal>, n: usize, stride: usize) -> usize {
    proposal.map_or(usize::MAX, |p| {
        bytes(p.mask(false), n, stride, false).min(bytes(p.mask(true), n, stride, true))
    })
}

/// Price every subset of the rare bits by reading every key.
fn exhaustive(raw: &[u8], stride: usize, observed: &Mask, rare: &Rare) -> usize {
    let n = raw.len() / stride;
    let positions: Vec<_> = (0..64 * WORDS)
        .filter(|i| rare.bits[i / 64] >> (i % 64) & 1 == 1)
        .collect();
    assert!(positions.len() <= 12);
    let mut best = raw.len().min(observed.cost(n, stride).unwrap());
    for subset in 0..1u32 << positions.len() {
        let mut bits = [0; WORDS];
        for (j, i) in positions.iter().enumerate() {
            bits[i / 64] |= u64::from(subset >> j & 1) << (i % 64);
        }
        let mut mask = *observed;
        mask.fix(&bits, &rare.usual);
        mask.exceptions = raw.chunks_exact(stride).filter(|k| !mask.covers(k)).count();
        if mask.exceptions <= n / 2 {
            best = best.min(mask.cost(n, stride).unwrap());
        }
    }
    best
}

#[test]
fn unions_match_every_subset_of_rare_bits() {
    let mut random = Random(0x16);
    let (mut trials, mut improved, mut overlapping) = (0, 0, 0);
    for round in 0..1500 {
        let stride = [8, 17, 32, 128][round % 4];
        let n = 24 + random.below(100);
        // Free low bits spread out, then rare columns with random supports.
        let base: Vec<u8> = (0..stride).map(|_| random.next() as u8).collect();
        let columns = 1 + random.below(8);
        let supports: Vec<(usize, usize, usize)> = (0..columns)
            .map(|_| {
                let bit = 16 + random.below(8 * stride - 16);
                (bit, random.below(n), 1 + random.below(n / 5))
            })
            .collect();
        let mut keys: Vec<Vec<u8>> = (0..n)
            .map(|i| {
                let mut key = base.clone();
                key[stride - 1] = i as u8;
                for &(bit, start, len) in &supports {
                    if (start..start + len).contains(&i) {
                        key[stride - 1 - bit / 8] ^= 1 << (bit % 8);
                    }
                }
                key
            })
            .collect();
        let raw = flat(&mut keys);
        let Some(Trial {
            observed,
            rare,
            old,
            new,
            complete,
        }) = trial(&raw, stride)
        else {
            continue;
        };
        assert!(complete);
        let expected = exhaustive(&raw, stride, &observed, &rare);
        let chosen = least(new, keys.len(), stride);
        let baseline = raw.len().min(observed.cost(keys.len(), stride).unwrap());
        assert_eq!(chosen.min(baseline), expected);
        trials += 1;
        let before = old.map_or(usize::MAX, |m| m.cost(keys.len(), stride).unwrap());
        improved += usize::from(chosen < before.min(baseline));
        overlapping += usize::from(columns > 2);
        for dense in [false, true] {
            let Some(mask) = new.map(|p| *p.mask(dense)) else {
                continue;
            };
            let lost = raw.chunks_exact(stride).filter(|k| !mask.covers(k)).count();
            assert_eq!(mask.exceptions, lost);
            if let Some(old) = old {
                let n = keys.len();
                assert!(bytes(&mask, n, stride, dense) <= bytes(&old, n, stride, dense));
            }
        }
    }
    assert!(
        trials > 1000 && improved > 80 && overlapping > 500,
        "{trials} {improved} {overlapping}"
    );
}

#[test]
fn limits_keep_the_previous_proposal() {
    // Every key has its own pattern of deviations, so the table fills up.
    let stride = 128;
    let mut random = Random(7);
    let mut keys: Vec<Vec<u8>> = (0..4096u32)
        .map(|i| {
            let mut key = vec![0; stride];
            key[126..].copy_from_slice(&(i as u16).to_be_bytes());
            for _ in 0..3 {
                key[random.below(100)] |= 1 << random.below(8);
            }
            key
        })
        .collect();
    let raw = flat(&mut keys);
    let list = raw.chunks_exact(stride);
    let observed = Mask::observe(list.clone(), stride);
    let rare = observed.rare(&list, 32).unwrap();
    let groups = rare.groups(list.clone(), 4096, 64);
    assert!(patterns(&rare, &rare.bits, list.clone()).is_none());
    let old = observed.cheapest(&rare, &groups, 4096, stride, Some);
    let (new, complete) = search(&observed, old, &rare, &groups, list, stride);
    assert!(!complete);
    let (new, old) = (new.unwrap(), old.unwrap());
    for dense in [false, true] {
        assert_eq!(format!("{:?}", new.mask(dense)), format!("{old:?}"));
    }
}

#[test]
fn an_unfinished_search_stays_exact_and_no_worse() {
    // Forty disjoint pairs of keys, each marked on its own bit. Their unions
    // outnumber the work limit.
    let stride = 128;
    let mut keys: Vec<Vec<u8>> = (0..4096usize)
        .map(|i| {
            let mut key = vec![0; stride];
            key[126..].copy_from_slice(&(i as u16).to_be_bytes());
            if i < 80 {
                key[2 * (i / 2)] = 1;
            }
            key
        })
        .collect();
    let raw = flat(&mut keys);
    let list = raw.chunks_exact(stride);
    let observed = Mask::observe(list.clone(), stride);
    let rare = observed.rare(&list, 32).unwrap();
    let groups = rare.groups(list.clone(), 4096, 64);
    let old = observed.cheapest(&rare, &groups, 4096, stride, |n| (n <= 2048).then_some(n));
    let (new, complete) = search(&observed, None, &rare, &groups, list.clone(), stride);
    assert!(!complete);
    assert!(least(new, 4096, stride) <= old.unwrap().cost(4096, stride).unwrap());
    for dense in [false, true] {
        let mask = *new.unwrap().mask(dense);
        let lost = list.clone().filter(|k| !mask.covers(k)).count();
        assert_eq!(mask.exceptions, lost);
    }
}

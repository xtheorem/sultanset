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

fn flat(mut keys: Vec<Vec<u8>>) -> Vec<u8> {
    keys.sort_unstable();
    keys.dedup();
    keys.concat()
}

fn bytes(mask: &Mask, n: usize, stride: usize, dense: bool) -> usize {
    mask.bytes(n, stride, dense).unwrap_or(usize::MAX)
}

/// The known miss of the rare-bit search: 6,000 keys under one 48-bit
/// prefix and 4,000 under another that differs in 20 bits.
#[test]
fn two_prefixes_split_sixty_to_forty() {
    let rng = &mut Random(17);
    let first = rng.next() >> 16;
    let mut second = first;
    while (first ^ second).count_ones() < 20 {
        second ^= 1 << rng.below(48);
    }
    let mut keys = Vec::new();
    for (prefix, n) in [(first, 6000), (second, 4000)] {
        let mut low: Vec<u64> = (0..1 << 16).collect();
        for i in 0..n {
            let j = i + rng.below(low.len() - i);
            low.swap(i, j);
            keys.push((prefix << 16 | low[i]).to_be_bytes().to_vec());
        }
    }
    let raw = flat(keys);
    let stride = first.to_be_bytes().len();
    let keys = raw.chunks_exact(stride);
    let observed = Mask::observe(keys.clone(), 8);
    assert_eq!(observed.variables(), 36);
    assert!(observed.rare(&keys, 32).is_none());
    let found = observed.refine(keys, 8).unwrap();
    for dense in [false, true] {
        let mask = found.mask(dense);
        assert_eq!((mask.variables(), mask.exceptions()), (16, 4000));
        assert_eq!(mask.template()[0], first << 16);
    }
    assert_eq!(bytes(found.mask(false), 10_000, 8, false), 44_072);
    assert_eq!(bytes(found.mask(true), 10_000, 8, true), 40_264);
}

/// Up to three prefixes in random shares over random low bits, with noise.
/// Every count is exact, no offer grows, and a planted split is priced.
#[test]
fn counts_are_exact_and_no_offer_grows() {
    let rng = &mut Random(1704);
    let (mut proposals, mut firsts, mut improved, mut planted) = (0, 0, 0, 0);
    for case in 0..3000 {
        let stride = 1 + rng.below(if case % 4 == 0 { 128 } else { 12 });
        let width = 8 * stride;
        let free = 1 + rng.below(width.min(14));
        let groups = 1 + rng.below(3);
        let target = 3 + rng.below(if case % 3 == 0 { 700 } else { 120 });
        let prefixes: Vec<Vec<u8>> = (0..groups)
            .map(|_| (0..stride).map(|_| rng.next() as u8).collect())
            .collect();
        // Later prefixes differ from the first in a few bits above the free ones.
        let share = 2 + rng.below(4);
        let mut keys = Vec::new();
        let mut disturbed = false;
        for _ in 0..target {
            let g = if rng.below(share + 1) < share {
                0
            } else {
                rng.below(groups)
            };
            let mut key = prefixes[0].clone();
            if g > 0 {
                for t in 0..2 + 3 * g {
                    let bit = free + (g * 31 + t * 7) % (width - free).max(1);
                    if bit < width {
                        key[stride - 1 - bit / 8] ^= 1 << (bit % 8);
                    }
                }
            }
            for bit in 0..free {
                if rng.next() & 1 == 1 {
                    key[stride - 1 - bit / 8] ^= 1 << (bit % 8);
                }
            }
            if rng.below(40) == 0 {
                let bit = rng.below(width);
                key[stride - 1 - bit / 8] ^= 1 << (bit % 8);
                disturbed |= bit >= free;
            }
            keys.push(key);
        }
        let raw = flat(keys);
        let keys = raw.chunks_exact(stride);
        let n = keys.len();
        if n < 3 {
            continue;
        }
        let observed = Mask::observe(keys.clone(), stride);
        let few = n.min(SAMPLE).div_ceil(4);
        let rare = observed.rare(&keys, few);
        let old = rare
            .as_ref()
            .and_then(|rare| observed.rarely(rare, few, keys.clone(), stride));
        let new = observed.refine(keys.clone(), stride);
        let Some(new) = new else {
            assert!(old.is_none());
            continue;
        };
        proposals += 1;
        // The rare-bit groups need only beat the observed mask. A first
        // proposal from this step or the unions must also beat packed keys.
        let exact = bytes(&observed, n, stride, false).min(bytes(&observed, n, stride, true));
        let bar = if old.is_some() {
            exact
        } else {
            exact.min(n * stride)
        };
        for dense in [false, true] {
            let mask = new.mask(dense);
            let lost = keys.clone().filter(|key| !mask.covers(key)).count();
            assert_eq!(mask.exceptions(), lost, "case {case}");
            assert!((1..=n / 2).contains(&lost), "case {case}");
            for i in 0..WORDS {
                assert_eq!(mask.varying()[i] & !observed.varying()[i], 0);
                assert_eq!(mask.template()[i] & mask.varying()[i], 0);
            }
            let price = bytes(mask, n, stride, dense);
            // Neither mask would be cheaper in the other's layout.
            assert!(
                price <= bytes(new.mask(!dense), n, stride, dense),
                "case {case}"
            );
            if let Some(old) = &old {
                let before = bytes(old.mask(dense), n, stride, dense);
                assert!(price <= before, "case {case}");
                improved += usize::from(price < before);
            }
        }
        let least =
            bytes(new.mask(false), n, stride, false).min(bytes(new.mask(true), n, stride, true));
        assert!(least < bar, "case {case}");
        firsts += usize::from(old.is_none());
        // Fixing every bit outside the free ones at the first prefix. With
        // two prefixes and no stray flips, the bits that tell them apart are
        // one class, and it is large enough to keep if this mask pays.
        let mut plain = observed;
        let mut high = [0; WORDS];
        for bit in free..width {
            high[bit / 64] |= 1 << (bit % 64);
        }
        let usual = words(&prefixes[0]);
        plain.fix(&high, &usual);
        plain.exceptions = keys.clone().filter(|key| !plain.covers(key)).count();
        // A free bit that happens to be rare here is fixed with the others.
        let clean = rare
            .as_ref()
            .is_none_or(|rare| (0..WORDS).all(|i| rare.bits[i] & !high[i] == 0));
        if 2 * plain.exceptions < n
            && (24..=SAMPLE).contains(&n)
            && clean
            && groups == 2
            && !disturbed
        {
            let hand = bytes(&plain, n, stride, false).min(bytes(&plain, n, stride, true));
            // A mask that loses to packed keys is not looked for.
            if hand < exact.min(n * stride) {
                planted += 1;
                assert!(least <= hand, "case {case}: {least} above planted {hand}");
            }
        }
    }
    // The generator must reach each branch.
    assert!(
        proposals > 300 && firsts > 10 && improved > 30 && planted > 30,
        "{proposals} {firsts} {improved} {planted}"
    );
}

/// Unrelated keys keep no class and add no proposal.
#[test]
fn unrelated_keys_propose_nothing() {
    let rng = &mut Random(5);
    for stride in [2, 8, 128] {
        let keys = (0..600)
            .map(|_| (0..stride).map(|_| rng.next() as u8).collect())
            .collect();
        let raw = flat(keys);
        let keys = raw.chunks_exact(stride);
        let observed = Mask::observe(keys.clone(), stride);
        assert!(observed.refine(keys, stride).is_none());
    }
}

#[test]
fn transposing_moves_each_bit() {
    let rng = &mut Random(3);
    for size in [16, 32, 64] {
        let rows: Vec<u64> = (0..size).map(|_| rng.next()).collect();
        let mut turned = rows.clone();
        transpose(&mut turned);
        for (row, word) in rows.iter().enumerate() {
            for column in 0..64 {
                let (block, within) = (column / size * size, column % size);
                let moved = turned[within] >> (block + row) & 1;
                assert_eq!(moved, word >> column & 1);
            }
        }
    }
}

/// Lists with planted groups of bits at random positions. Classes must be the
/// sets of bits that agree or disagree on every sampled key.
#[test]
fn classes_match_a_comparison_of_every_pair_of_bits() {
    let rng = &mut Random(1801);
    let (mut single, mut double, mut second) = (0, 0, 0);
    for case in 0..400 {
        let stride = [8, 17, 32, 128][case % 4];
        let width = 8 * stride;
        let n = 3 + rng.below([20, 120, 400][case % 3]);
        let groups: Vec<Vec<usize>> = (0..rng.below(20))
            .map(|_| (0..2 + rng.below(12)).map(|_| rng.below(width)).collect())
            .collect();
        let keys = (0..n)
            .map(|_| {
                let mut key: Vec<u8> = (0..stride).map(|_| rng.next() as u8).collect();
                for bits in &groups {
                    let on = u8::from(rng.below(5) < 2);
                    for &bit in bits {
                        let byte = stride - 1 - bit / 8;
                        key[byte] = key[byte] & !(1 << (bit % 8)) | on << (bit % 8);
                    }
                }
                key
            })
            .collect();
        let raw = flat(keys);
        let keys = raw.chunks_exact(stride);
        let open = *Mask::observe(keys.clone(), stride).varying();
        let least = 2 + rng.below(4) as u32;
        let rows: Vec<Words> = sample(&keys).map(words).collect();
        let column = |bit: usize| -> Vec<bool> {
            let at = |row: &Words| row[bit / 64] >> (bit % 64) & 1 == 1;
            rows.iter().map(|row| at(row) != at(&rows[0])).collect()
        };
        let mut expected = std::collections::BTreeMap::<Vec<bool>, Words>::new();
        for bit in (0..width).filter(|bit| open[bit / 64] >> (bit % 64) & 1 == 1) {
            expected.entry(column(bit)).or_default()[bit / 64] |= 1 << (bit % 64);
        }
        expected.retain(|_, bits| size(bits) >= least);
        let [lead, gains] = classes(&open, &keys, stride, least);
        for class in lead.iter().chain(&gains) {
            assert!(expected.values().any(|bits| *bits == class.bits));
            let odd =
                |row: &Words| (0..WORDS).any(|i| (row[i] ^ class.usual[i]) & class.bits[i] != 0);
            let flips = (0..rows.len()).fold(0, |all, t| all | u128::from(odd(&rows[t])) << t);
            assert_eq!(class.flips, flips);
            assert!(2 * flips.count_ones() as usize <= rows.len());
        }
        if expected.len() <= CLASSES {
            assert_eq!((lead.len(), gains.len()), (expected.len(), 0));
            single += usize::from(!lead.is_empty());
        } else {
            assert!(lead.len() <= CLASSES && [0, CLASSES].contains(&gains.len()));
            double += 1;
            second += usize::from(!gains.is_empty());
        }
    }
    assert!(
        single > 50 && double > 50 && second > 20,
        "{single} {double} {second}"
    );
}

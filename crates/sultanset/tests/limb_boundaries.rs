//! Independent wide arithmetic for a diagram with long skipped intervals.
use num_bigint::BigUint;
use sultanset::{Count, Domain, Order, Rule, Set};

fn count(d: Domain, n: &BigUint) -> Count {
    Count::from_be_bytes(d, &n.to_bytes_be()).unwrap()
}

fn key(d: Domain, n: &BigUint) -> Vec<u8> {
    let raw = n.to_bytes_be();
    let mut bytes = vec![0; d.byte_len()];
    bytes[d.byte_len() - raw.len()..].copy_from_slice(&raw);
    bytes
}

#[test]
fn across_words_with_skips_edits_and_clipping() {
    for w in [
        63, 64, 65, 127, 128, 129, 255, 256, 257, 511, 512, 513, 1023, 1024,
    ] {
        let full = Domain::new(w).unwrap();
        let half = BigUint::from(1u8) << (w - 1);
        let end = (&half << 1usize) - 3u8;
        let d = Domain::with_len(w, count(full, &end)).unwrap();
        let reverse: Vec<_> = (0..w).rev().collect();
        for order in [Order::Natural, Order::Custom(&reverse)] {
            // Initially odd below half and full above it. Flip the last
            // two lower keys and the first upper key.
            let bit = |i| Set::symbolic(d, Rule::Bit(i), order).unwrap();
            let mut s = bit(0).union(&bit(w - 1)).unwrap();
            for x in [&half - 2u8, &half - 1u8, half.clone()] {
                s.toggle(&key(d, &x)).unwrap();
            }
            for inverted in [false, true] {
                if inverted {
                    s.invert();
                }
                let below = |x: &BigUint| {
                    let mut n = x.min(&half) >> 1usize;
                    if x > &(&half - 2u8) {
                        n += 1u8;
                    }
                    if x >= &half {
                        n -= 1u8;
                    }
                    if x > &half {
                        n += x - &half - 1u8;
                    }
                    if inverted { x - n } else { n }
                };
                let points = [
                    BigUint::ZERO,
                    1u8.into(),
                    &half - 3u8,
                    &half - 2u8,
                    &half - 1u8,
                    half.clone(),
                    &half + 1u8,
                    &end - 1u8,
                    end.clone(),
                ];
                for x in &points {
                    let rank = count(d, &below(x));
                    assert_eq!(s.rank(count(d, x)), Ok(rank.clone()), "w={w} x={x}");
                    if x < &end && below(&(x + 1u8)) > below(x) {
                        assert_eq!(s.select(rank), Some(key(d, x)), "w={w} x={x}");
                    }
                }
                for pair in points.windows(2) {
                    let range = count(d, &pair[0])..count(d, &pair[1]);
                    let size = below(&pair[1]) - below(&pair[0]);
                    assert_eq!(s.range_count(range), Ok(count(d, &size)));
                }
                assert_eq!(s.select(count(d, &below(&end))), None);
            }
        }
    }
}

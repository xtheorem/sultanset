use super::collect::collect;
use super::overlap::{Method, choose, count};
use Method::*;

fn check_all(a: &[u8], b: &[u8], stride: usize, expected: usize) {
    let mut reference = None;
    for method in [Merge, Scan, Gallop, Binary] {
        assert_eq!(
            count(a, b, stride, method),
            expected,
            "{stride}, {method:?}"
        );
        let mut out = Vec::new();
        collect(a, b, stride, method, &mut out).unwrap();
        assert_eq!(out.len(), expected * stride, "{stride}, {method:?}");
        if let Some(prev) = &reference {
            assert_eq!(&out, prev, "{stride}, {method:?}");
        } else {
            reference = Some(out);
        }
    }
}

#[test]
fn all_methods_on_every_pair_of_eight_element_masks() {
    for stride in [1, 8, 128] {
        let lists: Vec<Vec<u8>> = (0..256)
            .map(|mask| {
                let mut bytes = vec![];
                for bit in 0..8 {
                    if mask & (1 << bit) != 0 {
                        // Fixed high bytes and differences at the last byte.
                        bytes.extend(std::iter::repeat_n(255, stride - 1));
                        bytes.push(bit * 35);
                    }
                }
                bytes
            })
            .collect();
        for (i, a) in lists.iter().enumerate() {
            for (j, b) in lists.iter().enumerate() {
                check_all(a, b, stride, (i & j).count_ones() as usize);
            }
        }
    }
}

#[test]
fn probes_near_exponential_boundaries_retain_successors() {
    let encode = |keys: &[u64]| {
        keys.iter()
            .flat_map(|k| k.to_be_bytes())
            .collect::<Vec<_>>()
    };
    for p in 1..=15 {
        let k = 1u64 << p;
        let long = encode(&(0..=k + 1).map(|x| x * 2).collect::<Vec<_>>());
        // Two misses separated by hits, then a miss beyond the largest key.
        let short = encode(&[2 * k - 3, 2 * k - 2, 2 * k - 1, 2 * k, 2 * k + 2, u64::MAX]);
        check_all(&short, &long, 8, 3);
        check_all(&long, &short, 8, 3);
    }
}

#[test]
fn ratio_boundaries_do_not_need_cross_products() {
    assert_eq!(choose(0, 0, 8), Merge);
    assert_eq!(choose(0, usize::MAX, 8), Merge);
    assert_eq!(choose(3, 11, 8), Merge);
    assert_eq!(choose(3, 12, 8), Gallop);
    assert_eq!(choose(3, 47, 128), Scan);
    assert_eq!(choose(3, 48, 128), Gallop);
    for stride in [8, 128] {
        assert_eq!(choose(3, 767, stride), Gallop);
        assert_eq!(choose(3, 768, stride), Binary);
        assert_eq!(choose(1, usize::MAX, stride), Binary);
    }
}

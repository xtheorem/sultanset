//! Regional overlap through the public API against a sorted-list model.
//! Both sides are forced regional, then one side takes its default layout.
use std::collections::BTreeSet;
use sultanset::{
    AdaptiveSet, Domain,
    adaptive::{Layout, Options},
};

fn import(d: Domain, keys: &BTreeSet<u64>, force: Option<Layout>) -> AdaptiveSet {
    let raw: Vec<u8> = keys.iter().flat_map(|k| k.to_be_bytes()).collect();
    let options = Options {
        force,
        ..Options::default()
    };
    AdaptiveSet::from_sorted_bytes(d, raw, options).unwrap()
}

fn check(a: &BTreeSet<u64>, b: &BTreeSet<u64>) {
    let d = Domain::new(64).unwrap();
    let expected = Ok((a.intersection(b).count() as u64).into());
    let (x, y) = (
        import(d, a, Some(Layout::Regional)),
        import(d, b, Some(Layout::Regional)),
    );
    assert_eq!(x.layout(), Layout::Regional);
    assert_eq!(x.overlap(&y), expected);
    assert_eq!(y.overlap(&x), expected);
    assert_eq!(x.overlap(&x), Ok((a.len() as u64).into()));
    assert_eq!(x.overlap(&import(d, b, None)), expected);
    assert_eq!(import(d, a, None).overlap(&y), expected);
}

#[test]
fn strides_holes_and_lists() {
    let mut state = 0x1234_5678_9abc_def1u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let stride = |base: u64, step: u64, n: u64| (0..n).map(move |i| base + i * step);
    let empty = BTreeSet::new();
    let a: BTreeSet<_> = stride(7, 12345, 50_000).collect();
    let b: BTreeSet<_> = stride(7, 12345, 50_000).filter(|x| x % 11 != 3).collect();
    let c: BTreeSet<_> = stride(7 + 12345 * 40_000, 5 * 12345, 9000).collect();
    let e: BTreeSet<_> = stride(8, 12345, 50_000).filter(|x| x % 13 != 3).collect();
    let f: BTreeSet<_> = stride(1 << 63, 3, 70_000)
        .chain(stride(1 << 40, 1, 30_000).filter(|x| x % 7 != 0))
        .chain((0..3000).map(|_| next()))
        .collect();
    let g: BTreeSet<_> = stride((1 << 63) + 30, 2, 90_000)
        .chain(stride((1 << 40) + 77, 5, 9000))
        .chain(f.iter().copied().step_by(17))
        .chain([0, u64::MAX])
        .collect();
    let sets = [&empty, &a, &b, &c, &e, &f, &g];
    for x in sets {
        for y in sets {
            check(x, y);
        }
    }
}

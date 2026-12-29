//! Differential checks of `Prepared32` against sorted vectors and bit planes.
//!
//! Universe: every `u32`, 0 through 4,294,967,295. Membership: the explicit
//! values given to a constructor, with repeats removed. The model is a
//! sorted, deduplicated `Vec<u32>`, or 1,024 words holding one bit per low
//! half inside a single high half. Expected answers come from a two-pointer
//! merge, a binary search or a bit count. No library call computes an
//! expected value, and no check depends on which container holds a chunk.
//!
//! Operations: both constructors, `len`, `is_empty`, `contains`,
//! `intersection_count` in both operand orders and against the set itself,
//! `retained_bytes`, and `AdaptiveSet::prepare32` from each layout the
//! importer accepts, with its refusal of clipped and other-width domains.
//! Nothing is timed. Byte checks are bounds on the reported heap capacity
//! only: at most 12 payload bytes per member plus 80 per occupied high
//! half. Verified progressions retain no payload. Other inputs need at
//! least one bit per member. Exclude the index object and allocator.
//!
//! The cases cross 0, 63/64, 127/128, 255/256, 4,095/4,096, 65,535/65,536
//! and `u32::MAX` as values, as member counts in one high half, as bitmap
//! word spans and as numbers of occupied high halves. The complete universe
//! of 2^32 members is not built. Seeds are fixed and a failure names its
//! case. Run it optimized:
//!
//! ```sh
//! cargo test --release --test prepared32 -- --nocapture
//! ```
use sultanset::{
    Domain, Error, Prepared32,
    adaptive::{AdaptiveSet, Layout, Options},
};

const CHUNK: u32 = 1 << 16;

#[test]
fn progression_phases_gcd_and_boundaries() {
    let mut progressions = Vec::new();
    for first in 0..16 {
        for step in 1..=24 {
            let values: Vec<_> = (first..=95).step_by(step).collect();
            progressions.push(case(format!("first {first}, step {step}"), &values));
        }
    }
    for step in [
        1,
        2,
        3,
        63,
        64,
        65,
        65535,
        65536,
        1_000_000_007,
        u32::MAX / 2,
    ] {
        for last in [2 * step, u32::MAX] {
            let values = [last - step * 2, last - step, last];
            progressions.push(case(format!("last {last}, step {step}"), &values));
        }
    }
    check_all_pairs(&progressions);
}

#[test]
fn progression_meets_punctures_and_trimmed_windows() {
    for base in [0, CHUNK - 300, u32::MAX - 8191] {
        let dense = case(
            "trimmed",
            &(17..8160)
                .filter(|n| n % 13 != 7)
                .map(|n| base + n)
                .collect::<Vec<_>>(),
        );
        for step in 1..=130 {
            for offset in [0, 1, 41, 63, 64, 69, 257] {
                let mut values: Vec<_> = (offset..=8191).step_by(step).map(|n| base + n).collect();
                let regular = case(
                    format!("base {base}, offset {offset}, step {step}"),
                    &values,
                );
                check_pair(&regular, &dense);
                values.remove(values.len() / 2);
                let hole = case("one missing", &values);
                check_pair(&regular, &hole);
                assert!(hole.set.retained_bytes() > 0);
            }
        }
    }
}

#[test]
fn complete_and_punctured_cubes_with_scattered_bits() {
    // Removing an interior key preserves the endpoints but can invalidate
    // a completeness certificate.
    let mut cases = Vec::new();
    for mask in [0x8000_0045u32, 0x8001_0041, 0x0001_0045, 0x8001_0045] {
        for fill in [0, !mask, 0x40 & !mask] {
            let mut keys = Vec::new();
            let mut part = mask;
            loop {
                keys.push(part | fill);
                if part == 0 {
                    break;
                }
                part = (part - 1) & mask;
            }
            keys.reverse();
            cases.push((Prepared32::from_sorted(&keys).unwrap(), keys.clone()));
            keys.remove(1);
            cases.push((Prepared32::from_sorted(&keys).unwrap(), keys));
        }
    }
    for (left, x) in &cases {
        for (right, y) in &cases {
            assert_eq!(
                left.intersection_count(right),
                x.iter().filter(|v| y.contains(v)).count()
            );
        }
    }
}
const PAYLOAD_BYTES_PER_MEMBER: usize = 12;
const DIRECTORY_BYTES_PER_HIGH: usize = 80;
const EDGES: [u32; 12] = [
    0,
    63,
    64,
    127,
    128,
    255,
    256,
    4095,
    4096,
    65535,
    65536,
    u32::MAX,
];
const SIZES: [u32; 20] = [
    1, 2, 3, 63, 64, 65, 127, 128, 129, 255, 256, 257, 4095, 4096, 4097, 8191, 8192, 8193, 65535,
    65536,
];

struct Case {
    name: String,
    keys: Vec<u32>,
    set: Prepared32,
}

struct Rng(u64);

impl Rng {
    fn word(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u32) -> u32 {
        (((self.word() >> 32) * u64::from(n)) >> 32) as u32
    }

    fn shuffle(&mut self, values: &mut [u32]) {
        for i in (1..values.len()).rev() {
            values.swap(i, self.below(i as u32 + 1) as usize);
        }
    }
}

fn sorted_model(values: &[u32]) -> Vec<u32> {
    let mut keys = values.to_vec();
    keys.sort_unstable();
    keys.dedup();
    keys
}

fn occupied_chunks(keys: &[u32]) -> usize {
    let mut count = 0;
    let mut last = None;
    for &key in keys {
        if last != Some(key >> 16) {
            count += 1;
            last = Some(key >> 16);
        }
    }
    count
}

fn byte_ceiling(keys: &[u32]) -> usize {
    PAYLOAD_BYTES_PER_MEMBER * keys.len() + DIRECTORY_BYTES_PER_HIGH * occupied_chunks(keys)
}

/// Checks everything one set can answer alone, then keeps it with its model.
fn inspect(name: String, keys: Vec<u32>, set: Prepared32) -> Case {
    assert_eq!(set.len(), keys.len(), "{name}: len");
    assert_eq!(set.is_empty(), keys.is_empty(), "{name}: is_empty");
    assert_eq!(
        set.intersection_count(&set),
        keys.len(),
        "{name}: count against itself"
    );
    let bytes = set.retained_bytes();
    assert!(
        bytes <= byte_ceiling(&keys),
        "{name}: retains {bytes} bytes for {} members in {} high halves, ceiling {}",
        keys.len(),
        occupied_chunks(&keys),
        byte_ceiling(&keys)
    );
    if keys.len() >= 3 && keys.windows(2).all(|w| w[1] - w[0] == keys[1] - keys[0]) {
        assert_eq!(bytes, 0, "{name}: progression payload");
    } else {
        assert!(
            bytes >= keys.len().div_ceil(8),
            "{name}: reports {bytes} retained bytes for {} members, below one bit each",
            keys.len()
        );
    }
    Case { name, keys, set }
}

fn case(name: impl Into<String>, values: &[u32]) -> Case {
    let name = name.into();
    let keys = sorted_model(values);
    let Ok(set) = Prepared32::from_sorted(&keys) else {
        panic!(
            "{name}: from_sorted refused {} ascending distinct values",
            keys.len()
        );
    };
    inspect(name, keys, set)
}

fn unordered_case(name: impl Into<String>, values: &[u32]) -> Case {
    let name = name.into();
    let Ok(set) = Prepared32::new(values) else {
        panic!("{name}: new refused {} values", values.len());
    };
    inspect(name, sorted_model(values), set)
}

fn overlap(a: &[u32], b: &[u32]) -> usize {
    let (mut i, mut j, mut count) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                count += 1;
                i += 1;
                j += 1;
            }
        }
    }
    count
}

fn check_count(a: &Case, b: &Case, want: usize) {
    assert_eq!(
        a.set.intersection_count(&b.set),
        want,
        "[{}] against [{}]",
        a.name,
        b.name
    );
    assert_eq!(
        b.set.intersection_count(&a.set),
        want,
        "[{}] against [{}], operands swapped",
        b.name,
        a.name
    );
}

fn check_pair(a: &Case, b: &Case) {
    check_count(a, b, overlap(&a.keys, &b.keys));
}

fn check_all_pairs(cases: &[Case]) -> usize {
    let mut pairs = 0;
    for (i, a) in cases.iter().enumerate() {
        for b in &cases[i..] {
            check_pair(a, b);
            pairs += 1;
        }
    }
    pairs
}

fn check_probe(case: &Case, value: u32) {
    assert_eq!(
        case.set.contains(value),
        case.keys.binary_search(&value).is_ok(),
        "{}: contains({value:#010x})",
        case.name
    );
}

/// Probes members, their neighbors, the same low half in other high halves
/// and every named edge. Large sets are sampled apart from both ends.
fn check_members(case: &Case) {
    let len = case.keys.len();
    let step = (len / 20_000).max(1);
    for (i, &key) in case.keys.iter().enumerate() {
        if i % step != 0 && i >= 300 && i + 300 < len {
            continue;
        }
        for probe in [
            key,
            key.wrapping_sub(1),
            key.wrapping_add(1),
            key ^ CHUNK,
            key ^ 0x8000_0000,
            key.rotate_left(16),
            key.wrapping_add(64),
            key.wrapping_sub(64),
        ] {
            check_probe(case, probe);
        }
    }
    for value in edge_values() {
        check_probe(case, value);
    }
}

fn check_chunk(case: &Case, high: u32) {
    let mut present = vec![false; CHUNK as usize];
    for &key in &case.keys {
        if key >> 16 == high {
            present[(key & 0xFFFF) as usize] = true;
        }
    }
    for low in 0..CHUNK {
        assert_eq!(
            case.set.contains((high << 16) | low),
            present[low as usize],
            "{}: contains({:#010x})",
            case.name,
            (high << 16) | low
        );
    }
}

/// Each named edge and both neighbors, as a value, as a high half and as a
/// low half under the last high half.
fn edge_values() -> Vec<u32> {
    let mut values = Vec::new();
    for edge in EDGES {
        for value in [edge.wrapping_sub(1), edge, edge.wrapping_add(1)] {
            values.extend([value, value << 16, 0xFFFF_0000 | (value & 0xFFFF)]);
        }
    }
    sorted_model(&values)
}

fn in_chunk(high: u32, lows: impl IntoIterator<Item = u32>) -> Vec<u32> {
    lows.into_iter().map(|low| (high << 16) | low).collect()
}

#[test]
fn tiny_sets_cover_every_named_edge() {
    let values = edge_values();
    let mut cases = vec![case("empty", &[]), case("all edges", &values)];
    for width in 1..=3 {
        for window in values.windows(width) {
            cases.push(case(format!("edges {window:x?}"), window));
        }
    }
    cases.push(case("both ends", &[0, u32::MAX]));
    for case in &cases {
        check_members(case);
    }
    let pairs = check_all_pairs(&cases);
    println!(
        "edges: {} values, {} sets, {pairs} pairs",
        values.len(),
        cases.len()
    );

    let empty = &cases[0].set;
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);
    for other in &cases {
        assert_eq!(empty.intersection_count(&other.set), 0, "{}", other.name);
        assert_eq!(other.set.intersection_count(empty), 0, "{}", other.name);
    }
}

#[test]
fn from_sorted_rejects_repeats_and_descents() {
    let mut deep: Vec<u32> = (0..100_000).map(|i| i * 41_000).collect();
    deep.swap(77_776, 77_777);
    let mut repeated_run: Vec<u32> = (70_000..75_000).collect();
    repeated_run.insert(2_500, 72_500);
    let mut repeated_tail: Vec<u32> = (0..70_000).collect();
    repeated_tail.push(69_999);
    let invalid: [(&str, &[u32]); 16] = [
        ("repeated zero", &[0, 0]),
        ("one then zero", &[1, 0]),
        ("word boundary descent", &[64, 63]),
        ("repeated 65,535", &[65535, 65535]),
        ("high half descent", &[65536, 65535]),
        ("repeated 65,536", &[65536, 65536]),
        ("high descends, low ascends", &[0x0002_0000, 0x0001_0001]),
        ("same high, low descends", &[0x0002_0001, 0x0002_0000]),
        ("repeated maximum", &[u32::MAX, u32::MAX]),
        ("maximum then zero", &[u32::MAX, 0]),
        ("repeat at the start", &[7, 7, 8, 9]),
        ("repeat at the end", &[7, 8, 9, 9]),
        ("return to an earlier high half", &[5, 0x0001_0000, 6]),
        ("swap deep in a sparse list", &deep),
        ("repeat inside a dense run", &repeated_run),
        ("repeat after a full high half", &repeated_tail),
    ];
    for (name, values) in invalid {
        assert!(
            matches!(Prepared32::from_sorted(values), Err(Error::UnsortedKeys)),
            "{name}: from_sorted must return UnsortedKeys"
        );
        let from_new = unordered_case(format!("{name}, through new"), values);
        check_members(&from_new);
    }

    let valid: [(&str, &[u32]); 6] = [
        ("no values", &[]),
        ("zero", &[0]),
        ("maximum", &[u32::MAX]),
        ("both ends", &[0, u32::MAX]),
        ("high ascends, low descends", &[0x0001_0005, 0x0002_0003]),
        ("adjacent across a high half", &[65535, 65536]),
    ];
    for (name, values) in valid {
        check_members(&case(name, values));
    }
}

#[test]
fn new_matches_from_sorted_for_any_input_order() {
    let mut rng = Rng(0x5EED_0032_0000_0001);
    let models: Vec<(&str, Vec<u32>)> = vec![
        ("edges", edge_values()),
        ("first 5,000", (0..5_000).collect()),
        (
            "top of the universe",
            (u32::MAX - 70_000..=u32::MAX).collect(),
        ),
        (
            "multiples of 65,537",
            (0..65_535).map(|i| i * 65_537).collect(),
        ),
        ("multiples of 7", (0..30_000).map(|i| i * 7).collect()),
    ];
    let reference = case(
        "multiples of 3",
        &(0..400_000).map(|i| i * 3).collect::<Vec<_>>(),
    );
    for (name, keys) in &models {
        let sorted = case(*name, keys);
        let mut reversed = keys.clone();
        reversed.reverse();
        let mut shuffled = keys.clone();
        shuffled.extend_from_slice(&keys[..keys.len() / 2]);
        shuffled.extend_from_slice(&keys[keys.len() - 1..]);
        rng.shuffle(&mut shuffled);
        let inputs = [
            ("ascending", keys.clone()),
            ("descending", reversed),
            ("shuffled with repeats", shuffled),
        ];
        for (order, input) in inputs {
            let built = unordered_case(format!("{name}, {order}"), &input);
            check_count(&built, &sorted, keys.len());
            check_pair(&built, &reference);
            check_members(&built);
            assert_eq!(
                built.set.retained_bytes(),
                sorted.set.retained_bytes(),
                "{}: new and from_sorted retain different sizes for the same members",
                built.name
            );
        }
    }
    let same = unordered_case("one value two hundred times", &[0x00AB_CDEF; 200]);
    assert_eq!(same.set.len(), 1);
    check_members(&same);
}

/// Four placements of `count` low halves: a run from 0, a run ending at
/// 65,535, an even spread and a fixed permutation.
fn shapes(count: u32) -> [(&'static str, Vec<u32>); 4] {
    let spread = (0..count)
        .map(|i| (u64::from(i) * u64::from(CHUNK) / u64::from(count)) as u32)
        .collect();
    let mut mixed: Vec<u32> = (0..count)
        .map(|i| i.wrapping_mul(40_503).wrapping_add(7) & 0xFFFF)
        .collect();
    mixed.sort_unstable();
    [
        ("low run", (0..count).collect()),
        ("high run", (CHUNK - count..CHUNK).collect()),
        ("spread", spread),
        ("mixed", mixed),
    ]
}

#[test]
fn member_counts_cross_each_threshold_in_one_high_half() {
    for high in [0, 1, 0xFFFF] {
        let mut cases = Vec::new();
        for count in SIZES {
            for (shape, lows) in shapes(count) {
                let found = case(
                    format!("{count} members, {shape}, high {high:#06x}"),
                    &in_chunk(high, lows),
                );
                assert_eq!(found.set.len(), count as usize, "{}", found.name);
                check_chunk(&found, high);
                check_members(&found);
                cases.push(found);
            }
        }
        if high != 1 {
            let pairs = check_all_pairs(&cases);
            println!("high {high:#06x}: {} sets, {pairs} pairs", cases.len());
        }
    }
}

struct Plane {
    case: Case,
    words: Vec<u64>,
}

fn plane(name: String, high: u32, bits: impl IntoIterator<Item = u32>) -> Plane {
    let mut words = vec![0u64; 1024];
    for bit in bits {
        words[(bit / 64) as usize] |= 1 << (bit % 64);
    }
    let mut lows = Vec::new();
    for (index, &word) in words.iter().enumerate() {
        for bit in 0..64 {
            if word >> bit & 1 == 1 {
                lows.push(index as u32 * 64 + bit);
            }
        }
    }
    Plane {
        case: case(name, &in_chunk(high, lows)),
        words,
    }
}

#[test]
fn word_spans_meet_overlap_and_miss() {
    const HIGH: u32 = 0x8000;
    const SPANS: [u32; 28] = [
        1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 256, 257,
        511, 512, 513, 1023, 1024,
    ];
    let mut planes = Vec::new();
    for span in SPANS {
        let mut starts = vec![0, 1, 511, 1024 - span];
        starts.retain(|start| start + span <= 1024);
        starts.sort_unstable();
        starts.dedup();
        for start in starts {
            let (first, end) = (start * 64, (start + span) * 64);
            let label = |fill: &str| format!("{fill}, {span} words from word {start}");
            planes.push(plane(label("full"), HIGH, first..end));
            planes.push(plane(label("ragged"), HIGH, first + 1..end - 1));
            planes.push(plane(label("even bits"), HIGH, (first..end).step_by(2)));
            planes.push(plane(
                label("every third bit"),
                HIGH,
                (first..end).filter(|bit| bit % 3 == 0),
            ));
            let fence = [first.wrapping_sub(1), first, end - 1, end];
            planes.push(plane(
                label("fence"),
                HIGH,
                fence.into_iter().filter(|&bit| bit < CHUNK),
            ));
        }
    }
    for plane in &planes {
        check_chunk(&plane.case, HIGH);
    }
    let mut pairs = 0;
    for (i, a) in planes.iter().enumerate() {
        for b in &planes[i..] {
            let want: u32 = a
                .words
                .iter()
                .zip(&b.words)
                .map(|(x, y)| (x & y).count_ones())
                .sum();
            check_count(&a.case, &b.case, want as usize);
            pairs += 1;
        }
    }
    println!("word spans: {} sets, {pairs} pairs", planes.len());
}

#[test]
fn sparse_directories_cross_each_threshold() {
    let one = |high: u32| (high << 16) | (high.wrapping_mul(40_503) & 0xFFFF);
    let pick = |highs: &mut dyn Iterator<Item = u32>| highs.map(one).collect::<Vec<u32>>();
    let mut cases = vec![
        case("one member in every high half", &pick(&mut (0..CHUNK))),
        case("even high halves", &pick(&mut (0..CHUNK).step_by(2))),
        case("odd high halves", &pick(&mut (1..CHUNK).step_by(2))),
        case("high half 0x7fff", &[one(0x7FFF)]),
        case("high half 0x8000", &[one(0x8000)]),
        case("both ends", &[0, u32::MAX]),
        case("all of high half 0", &(0..CHUNK).collect::<Vec<_>>()),
        case(
            "all of the last high half",
            &(0xFFFF_0000..=u32::MAX).collect::<Vec<_>>(),
        ),
        case(
            "all of high halves 0 to 3",
            &(0..4 * CHUNK).collect::<Vec<_>>(),
        ),
        case(
            "all of high halves 0xff and 0x100",
            &(0x00FF_0000..0x0101_0000).collect::<Vec<_>>(),
        ),
        case(
            "three members in each of 257 high halves",
            &(0..257)
                .flat_map(|high| [one(high), one(high) ^ 1, (high << 16) | 0xFFFF])
                .collect::<Vec<_>>(),
        ),
    ];
    for count in [1, 63, 64, 65, 255, 256, 257, 4095, 4096, 4097] {
        cases.push(case(
            format!("first {count} high halves"),
            &pick(&mut (0..count)),
        ));
        cases.push(case(
            format!("last {count} high halves"),
            &pick(&mut (CHUNK - count..CHUNK)),
        ));
    }
    assert_eq!(cases[0].set.len(), 65_536);
    assert_eq!(cases[8].set.len(), 262_144);
    for case in &cases {
        check_members(case);
    }
    for high in [0, 1, 0xFF, 0x100, 0xFFFE, 0xFFFF] {
        check_chunk(&cases[0], high);
        check_chunk(&cases[9], high);
    }
    let pairs = check_all_pairs(&cases);
    println!("directories: {} sets, {pairs} pairs", cases.len());
}

#[test]
fn skewed_operands_agree_in_both_orders() {
    let multiples = |count: u32, step: u32| (0..count).map(|i| i * step).collect::<Vec<u32>>();
    let larges = [
        case("multiples of 3 below 3,000,000", &multiples(1_000_000, 3)),
        case("multiples of 37 below 7,400,000", &multiples(200_000, 37)),
        case(
            "multiples of 4,099 in the universe",
            &multiples(1_047_000, 4_099),
        ),
    ];
    let mut pairs = check_all_pairs(&larges);
    for large in &larges {
        let keys = &large.keys;
        let last = *keys.last().unwrap();
        for count in [1usize, 2, 3, 7, 8, 9, 15, 16, 17, 63, 64, 65, 255, 256, 257] {
            let at = |i: usize| keys[i * keys.len() / count];
            let small = [
                ("first members", keys[..count].to_vec()),
                ("last members", keys[keys.len() - count..].to_vec()),
                ("spread members", (0..count).map(at).collect()),
                ("spread neighbors", (0..count).map(|i| at(i) + 1).collect()),
                (
                    "members and neighbors",
                    (0..count).map(|i| at(i) + (i % 2) as u32).collect(),
                ),
                (
                    "above every member",
                    (1..=count as u32).map(|i| last + i).collect(),
                ),
                (
                    "end of the universe",
                    (0..count as u32).map(|i| u32::MAX - i).collect(),
                ),
                (
                    "first member and the end",
                    vec![keys[0], last, last + 1, u32::MAX],
                ),
            ];
            for (shape, values) in small {
                let small = case(format!("{count} {shape} of {}", large.name), &values);
                check_pair(&small, large);
                pairs += 1;
            }
        }
    }

    // One high half, with size ratios on both sides of 16, 64 and 256.
    for size in [1024u32, 4096, 16_384] {
        let stride = CHUNK / size;
        let large = case(
            format!("{size} members at stride {stride}"),
            &in_chunk(0x0100, (0..size).map(|i| i * stride)),
        );
        for count in (1..=80).chain([127, 128, 129, 255, 256, 257, 258, 1023, 1024]) {
            let lows = (0..count).map(|i| (i * size / count) * stride + i % 2);
            let small = case(
                format!("{count} members and neighbors of {}", large.name),
                &in_chunk(0x0100, lows),
            );
            check_pair(&small, &large);
            pairs += 1;
        }
    }
    println!("skew: {pairs} pairs");
}

fn draw(rng: &mut Rng) -> Vec<u32> {
    const POOL: [u32; 9] = [0, 1, 2, 0x00FF, 0x0100, 0x7FFF, 0x8000, 0xFFFE, 0xFFFF];
    let mut values = Vec::new();
    for _ in 0..=rng.below(5) {
        let base = POOL[rng.below(9) as usize] << 16;
        let start = rng.below(CHUNK);
        match rng.below(16) {
            0..=5 => {
                for _ in 0..=rng.below(300) {
                    values.push(base | rng.below(CHUNK));
                }
            }
            6..=9 => {
                let end = (start + 1 + rng.below(20_000)).min(CHUNK);
                values.extend((start..end).map(|low| base | low));
            }
            10..=12 => {
                let end = (start + 1 + rng.below(30_000)).min(CHUNK);
                let step = 2 + rng.below(6) as usize;
                values.extend((start..end).step_by(step).map(|low| base | low));
            }
            13 | 14 => {
                let end = (start + 1 + rng.below(9_000)).min(CHUNK);
                values.extend(
                    (start..end)
                        .filter(|_| rng.below(2) == 0)
                        .map(|low| base | low),
                );
            }
            _ => values.extend((0..CHUNK).map(|low| base | low)),
        }
    }
    values
}

#[test]
fn random_related_pairs_match_the_model() {
    let mut rng = Rng(0x5EED_0032_0000_0002);
    let (mut pairs, mut hits) = (0, 0);
    for round in 0..400 {
        let left = draw(&mut rng);
        let right: Vec<u32> = match rng.below(6) {
            0 => draw(&mut rng),
            1 => left.iter().copied().filter(|_| rng.below(2) == 0).collect(),
            2 => left.iter().map(|value| value.wrapping_add(1)).collect(),
            3 => left.iter().map(|value| value.wrapping_add(CHUNK)).collect(),
            4 => left.iter().copied().chain(draw(&mut rng)).collect(),
            _ => left
                .iter()
                .copied()
                .step_by(2)
                .chain(draw(&mut rng))
                .collect(),
        };
        let a = unordered_case(format!("round {round} left"), &left);
        let b = unordered_case(format!("round {round} right"), &right);
        let sorted = case(format!("round {round} left, sorted"), &left);
        check_count(&a, &sorted, a.keys.len());
        check_pair(&a, &b);
        check_members(&a);
        check_members(&b);
        pairs += 1;
        hits += overlap(&a.keys, &b.keys);
    }
    println!("random: {pairs} pairs, {hits} shared members");
    assert!(hits > 100_000, "the generator stopped producing overlaps");
}

#[test]
fn retained_bytes_track_the_members_not_the_universe() {
    // One member must not pay for 65,536 directory entries or a whole
    // 8,192-byte plane, wherever it sits.
    assert_eq!(case("empty", &[]).set.retained_bytes(), 0);
    for value in [0, 65535, 65536, 0x8000_0000, 0xFFFF_0000, u32::MAX] {
        let single = case(format!("only {value:#010x}"), &[value]);
        assert!(single.set.retained_bytes() <= 112, "{}", single.name);
    }
    let ends = case("both ends", &[0, u32::MAX]);
    assert!(ends.set.retained_bytes() <= 224, "{}", ends.name);

    // 8,192 consecutive values fill 128 or 129 words. A list costs 16,384
    // bytes and an untrimmed plane 8,192. A trimmed plane costs 1,032.
    for start in [0, 30_000, 30_016, CHUNK - 8192] {
        let run = case(
            format!("8,192 consecutive low halves from {start}"),
            &in_chunk(5, start..start + 8192),
        );
        let bytes = run.set.retained_bytes();
        assert!(bytes < 8192, "{}: retains {bytes} bytes", run.name);
    }

    // Two far clusters in one high half bound what trimming can save.
    let split = case(
        "64 low halves at each end of one high half",
        &in_chunk(9, (0..64).chain(CHUNK - 64..CHUNK)),
    );
    assert!(split.set.retained_bytes() <= byte_ceiling(&split.keys));

    let full = case(
        "sixteen full high halves",
        &(0x0010_0000..0x0020_0000).collect::<Vec<_>>(),
    );
    let bytes = full.set.retained_bytes();
    assert_eq!(full.set.len(), 1 << 20);
    assert_eq!(bytes, 0);
    let punctured = case(
        "sixteen nearly full high halves",
        &(0x0010_0000..0x0020_0000)
            .filter(|&x| x != 0x0010_0010)
            .collect::<Vec<_>>(),
    );
    assert!(((1 << 17)..=(1 << 17) + 16 * 80).contains(&punctured.set.retained_bytes()));

    let again = case(
        "sixteen full high halves, rebuilt",
        &(0x0010_0000..0x0020_0000).collect::<Vec<_>>(),
    );
    assert_eq!(again.set.retained_bytes(), bytes);
    check_count(&full, &again, 1 << 20);
}

fn adaptive(domain: Domain, keys: &[u32], force: Option<Layout>) -> Result<AdaptiveSet, Error> {
    let width = domain.byte_len();
    let mut bytes = Vec::with_capacity(keys.len() * width);
    for key in keys {
        bytes.resize(bytes.len() + width.saturating_sub(4), 0);
        bytes.extend_from_slice(&key.to_be_bytes()[4usize.saturating_sub(width)..]);
    }
    let options = Options {
        force,
        max_bytes: 1 << 24,
        ..Options::default()
    };
    AdaptiveSet::from_sorted_bytes(domain, bytes, options)
}

#[test]
fn prepare32_copies_every_layout_of_the_full_domain() {
    const LAYOUTS: [Layout; 6] = [
        Layout::Packed,
        Layout::Projected,
        Layout::MaskedList,
        Layout::Dense,
        Layout::MaskedExceptions,
        Layout::DenseExceptions,
    ];
    let full = Domain::new(32).unwrap();
    let mut noisy: Vec<u32> = (0..20_000).map(|i| i * 2).collect();
    noisy.extend([40_001, 0x0123_4567, u32::MAX]);
    let families: Vec<(&str, Vec<u32>)> = vec![
        ("no keys", Vec::new()),
        ("zero", vec![0]),
        ("maximum", vec![u32::MAX]),
        ("both ends", vec![0, u32::MAX]),
        ("edges", edge_values()),
        ("multiples of 3", (0..60_000).map(|i| i * 3).collect()),
        ("even keys", (0..40_000).map(|i| i * 2).collect()),
        ("even keys with three others", sorted_model(&noisy)),
        (
            "cluster under one prefix",
            (0..9_000).map(|i| 0xABCD_0000 + i * 5).collect(),
        ),
        ("last high half", (0xFFFF_0000..=u32::MAX).collect()),
        (
            "one bit in each high half",
            (0..CHUNK).map(|high| (high << 16) | 0x8000).collect(),
        ),
    ];
    let reference = case(
        "multiples of 6",
        &(0..700_000).map(|i| i * 6).collect::<Vec<_>>(),
    );
    let mut reached = [0usize; 6];
    for (name, keys) in &families {
        let direct = case(*name, keys);
        for force in [None].into_iter().chain(LAYOUTS.map(Some)) {
            let Ok(source) = adaptive(full, keys, force) else {
                assert!(force.is_some(), "{name}: the default import failed");
                continue;
            };
            let layout = source.layout();
            reached[LAYOUTS.iter().position(|&l| l == layout).unwrap()] += 1;
            let label = format!("{name}, prepared from {layout:?}");
            let Ok(set) = source.prepare32() else {
                panic!("{label}: prepare32 refused the full 32-bit domain");
            };
            let prepared = inspect(label, keys.clone(), set);
            check_count(&prepared, &direct, keys.len());
            check_pair(&prepared, &reference);
            check_members(&prepared);
            assert_eq!(
                prepared.set.retained_bytes(),
                direct.set.retained_bytes(),
                "{}",
                prepared.name
            );
        }
    }
    println!("prepare32 layouts reached, in LAYOUTS order: {reached:?}");
    for (layout, count) in LAYOUTS.iter().zip(reached) {
        assert!(count > 0, "no family reached {layout:?}");
    }

    // Declaring all 2^32 addresses by length is the same domain.
    let by_length = Domain::with_len(32, 1u64 << 32).unwrap();
    let source = adaptive(by_length, &[0, 7, u32::MAX], None).unwrap();
    let Ok(set) = source.prepare32() else {
        panic!("prepare32 refused a 32-bit domain declared with 2^32 addresses");
    };
    check_members(&inspect(
        "declared by length".into(),
        vec![0, 7, u32::MAX],
        set,
    ));
}

#[test]
fn prepare32_refuses_clipped_and_other_width_domains() {
    let mut domains = vec![
        (
            "32 bits less the last address",
            Domain::with_len(32, u64::from(u32::MAX)).unwrap(),
        ),
        (
            "32 bits clipped to 2^31",
            Domain::with_len(32, 1u64 << 31).unwrap(),
        ),
        (
            "32 bits clipped to 65,536",
            Domain::with_len(32, 65_536u64).unwrap(),
        ),
        ("32 bits clipped to 2", Domain::with_len(32, 2u64).unwrap()),
        (
            "33 bits clipped to 2^32",
            Domain::with_len(33, 1u64 << 32).unwrap(),
        ),
        (
            "64 bits clipped to 2^32",
            Domain::with_len(64, 1u64 << 32).unwrap(),
        ),
        (
            "40 bits clipped to 2^32",
            Domain::with_len(40, 1u64 << 32).unwrap(),
        ),
    ];
    for width in [1, 8, 16, 24, 31, 33, 40, 64, 128, 1024] {
        domains.push(("full other width", Domain::new(width).unwrap()));
    }
    for (name, domain) in domains {
        let width = domain.width();
        for keys in [&[][..], &[0][..], &[0, 1][..]] {
            for force in [None, Some(Layout::Packed)] {
                let Ok(source) = adaptive(domain, keys, force) else {
                    panic!("{name}, width {width}: import of {keys:?} failed");
                };
                assert!(
                    matches!(source.prepare32(), Err(Error::WrongDomain)),
                    "{name}, width {width}, keys {keys:?}: prepare32 must return WrongDomain"
                );
            }
        }
    }
}
#[test]
fn debug_summaries_omit_member_values() {
    let keys = [123456789, 234567890, 987654321];
    let prepared = sultanset::Prepared32::from_sorted(&keys).unwrap();
    let set = sultanset::Set::from_u64(sultanset::Domain::new(32).unwrap(), &keys.map(u64::from))
        .unwrap();
    for summary in [format!("{prepared:?}"), format!("{set:?}")] {
        assert!(summary.len() < 150);
        assert!(!summary.contains("123456789"));
    }
}

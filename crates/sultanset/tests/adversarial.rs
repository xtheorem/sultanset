//! Randomized differential checks of the adaptive import against an ordered
//! set of byte strings and integer prices computed without the library.
//!
//! Each case draws two related key sets in one universe: any width from 1
//! through 1,024 bits, the whole width or a clipped length. Every layout is
//! imported automatically and by force under a finite budget. All answers,
//! prices, refusals and recovered buffers are compared with the model.
//!
//! The stock run is fixed. To replay or extend it, set a seed:
//!
//! ```sh
//! SULTANSET_ADVERSARIAL_SEED=0x5eed SULTANSET_ADVERSARIAL_CASES=2000 \
//!     cargo test --release --test adversarial replay -- --nocapture
//! ```
//!
//! A failure prints the seed and case to pass as `SULTANSET_ADVERSARIAL_CASE`.
//! `SULTANSET_ADVERSARIAL_SCALE` bounds the larger sets, 300 by default.
#[path = "adversarial/model.rs"]
mod model;

use model::{Case, Key, Keys, Relation, Rng, Universe, bit, count, endpoint, flip, step};
use std::collections::BTreeMap;
use sultanset::{
    Domain, Error, Rule, Set,
    adaptive::{AdaptiveSet, Decision, Layout, Options, Search, Selection},
};

const LAYOUTS: [Layout; 6] = [
    Layout::Packed,
    Layout::Projected,
    Layout::MaskedList,
    Layout::Dense,
    Layout::MaskedExceptions,
    Layout::DenseExceptions,
];
/// Bytes of one gather step: a mask, six moves and a padded position.
const STEP: usize = size_of::<[u64; 7]>() + align_of::<u64>();
/// New layout bytes a forced import may use beyond the input's length.
const FORCE_BUDGET: usize = 1 << 16;
const STOCK_SEED: u64 = 0x5ee2_0260_1226_0002;
const STOCK_CASES: u64 = 200;
const STOCK_SCALE: usize = 300;

fn slot(layout: Layout) -> usize {
    LAYOUTS.iter().position(|&l| l == layout).unwrap()
}

fn masked(layout: Layout) -> bool {
    slot(layout) >= 2
}

fn bitmap(layout: Layout) -> bool {
    matches!(layout, Layout::Dense | Layout::DenseExceptions)
}

fn exceptional(layout: Layout) -> bool {
    slot(layout) >= 4
}

/// What the stock run reached. Compared answers are counted in `answers`.
#[derive(Default)]
struct Tally {
    answers: usize,
    chosen: [usize; 6],
    forced: [usize; 6],
    pairs: [[usize; 6]; 6],
    peak_limit: usize,
    too_large: usize,
    no_proposal: usize,
    proposals: usize,
    budgets: usize,
    /// Bitmap pairs drawn from one mask and template that share members,
    /// and those where both also keep exceptions.
    bitmap_hits: usize,
    dirty_bitmap_hits: usize,
    /// Pairs that share members although their patterns conflict on a
    /// fixed bit: exact masks, both with exceptions, and both bitmaps with
    /// exceptions. Between two cores with exceptions nothing can be shared,
    /// so every such hit involves an off-pattern key.
    conflict_hits: usize,
    cross_hits: usize,
    cross_bitmap_hits: usize,
    /// Masked imports against a list over eight times longer, and shorter.
    long_list: usize,
    short_list: usize,
    clipped: usize,
    unaligned: usize,
    widest: usize,
    full_endpoint: usize,
    malformed: usize,
    recovered: usize,
}

/// Prices of the first four offers from the keys alone.
struct Prices {
    offers: [Option<usize>; 4],
    varying: usize,
    words: usize,
}

fn prices(keys: &[Key], stride: usize) -> Prices {
    let n = keys.len();
    let mut differs = vec![0u8; stride];
    for key in keys {
        for (i, byte) in differs.iter_mut().enumerate() {
            *byte |= key[i] ^ keys[0][i];
        }
    }
    let bits: Vec<usize> = (0..8 * stride).filter(|&i| bit(&differs, i)).collect();
    // The span runs from the highest to the lowest varying bit, one at least.
    let span = match (bits.first(), bits.last()) {
        (Some(low), Some(high)) => high - low + 1,
        _ => 1,
    };
    let varying = bits.len();
    let mut words: Vec<usize> = bits.iter().map(|i| i / 64).collect();
    words.dedup();
    let head = stride + STEP * words.len();
    Prices {
        offers: [
            Some(n * stride),
            Some(stride + n * span.div_ceil(8)),
            Some(head + n * varying.div_ceil(8)),
            (varying < usize::BITS as usize).then(|| head + (1usize << varying).div_ceil(8)),
        ],
        varying,
        words: words.len(),
    }
}

/// Check an automatic report against the model's prices, tie order and
/// budget. The two exception offers can choose different masks. Check each
/// price against its exception count and the other layout's best offer.
/// Returns all six prices.
fn audit(report: &Selection, set: &AdaptiveSet, keys: &[Key], stride: usize) -> [Option<usize>; 6] {
    use Decision::*;
    let (n, model) = (keys.len(), prices(keys, stride));
    let options = report.options;
    assert_eq!(options.force, None);
    assert_eq!((report.members, report.layout), (n, set.layout()));
    let spare = options.max_bytes - report.input_capacity;
    let level = [Search::Packed, Search::Span, Search::Masks, Search::Masks]
        .iter()
        .filter(|&&family| family <= options.search)
        .count()
        + 2 * usize::from(options.search == Search::Exceptions);
    let mut offers = [None; 6];
    for (i, c) in report.offers().iter().enumerate() {
        assert_eq!(c.layout, LAYOUTS[i]);
        if i >= level {
            assert_eq!((c.decision, c.bytes), (SearchLimit, None));
        } else if i < 4 {
            assert_eq!(
                (c.bytes, c.exceptions),
                (model.offers[i], 0),
                "{:?}",
                c.layout
            );
        }
        offers[i] = c.bytes;
    }
    if level == 6 {
        let [.., list, dense] = report.offers() else {
            panic!("missing exception offers")
        };
        if list.decision == NoProposal {
            assert_eq!(
                (dense.decision, list.bytes, dense.bytes),
                (NoProposal, None, None)
            );
            assert_eq!((list.exceptions, dense.exceptions), (0, 0));
        } else {
            let exact = model.offers[2]
                .min(model.offers[3].or(model.offers[2]))
                .unwrap();
            let price = list.bytes.unwrap();
            assert!(price.min(dense.bytes.unwrap_or(price)) < exact);
            // Each mask must explain its own price, fit all core members,
            // and offer no improvement over the other layout's chosen mask.
            for (candidate, bitmap) in [(list, false), (dense, true)] {
                let e = candidate.exceptions;
                assert!(n >= 3 && (1..=n / 2).contains(&e), "{e} exceptions of {n}");
                let explained = (0..model.varying).any(|k| {
                    (0..=model.words).any(|words| {
                        let head = stride + STEP * words + e * stride;
                        let fits = k < usize::BITS as usize;
                        let array = head + (n - e) * k.div_ceil(8);
                        let bits = fits.then(|| head + (1usize << k).div_ceil(8));
                        words <= k
                            && k <= 64 * words
                            && (!fits || n - e <= 1 << k)
                            && price <= array
                            && bits.is_none_or(|b| dense.bytes.is_some_and(|v| v <= b))
                            && if bitmap {
                                dense.bytes == bits
                            } else {
                                price == array
                            }
                    })
                });
                assert!(explained, "no mask explains {candidate:?}");
            }
        }
    }
    let fits = |i: usize| offers[i].is_some_and(|b| i == 0 || b <= spare.min(isize::MAX as usize));
    // The first of several equal minima wins.
    let winner = (0..6)
        .filter(|&i| fits(i))
        .min_by_key(|&i| offers[i])
        .unwrap();
    for (i, c) in report.offers().iter().enumerate().take(level) {
        let expected = match offers[i] {
            Some(_) if i == winner => Selected,
            Some(b) if fits(i) && Some(b) == offers[winner] => Tie,
            Some(_) if fits(i) => Larger,
            Some(b) if b > isize::MAX as usize => TooLarge,
            Some(_) => PeakLimit,
            None if i == 5 && report.offers()[4].bytes.is_some() => TooLarge,
            None if i >= 4 => NoProposal,
            None => TooLarge,
        };
        assert_eq!(c.decision, expected, "{:?} at {:?}", c.layout, c.bytes);
    }
    assert_eq!(report.layout, LAYOUTS[winner]);
    let retained = if winner == 0 {
        report.input_capacity
    } else {
        offers[winner].unwrap()
    };
    assert_eq!(
        (report.retained_bytes, set.retained_bytes()),
        (retained, retained)
    );
    let peak = report.input_capacity + if winner == 0 { 0 } else { retained };
    assert_eq!(report.peak_bytes, peak);
    assert!(peak <= options.max_bytes);
    // A complete comparison certifies the best of its own offers, no more.
    assert_eq!(report.gap_bytes(), (level == 6).then_some(0));
    offers
}

fn buffer(flat: &[u8], slack: usize) -> Vec<u8> {
    let mut raw = Vec::with_capacity(flat.len() + slack);
    raw.extend_from_slice(flat);
    raw
}

/// A refused import returns the very allocation it was given.
fn refuse(domain: Domain, raw: Vec<u8>, options: Options) -> (Error, Option<Decision>, Vec<u8>) {
    let (pointer, capacity, copy) = (raw.as_ptr(), raw.capacity(), raw.clone());
    let failure = AdaptiveSet::try_import(domain, raw, options).unwrap_err();
    assert_eq!(failure.input.as_ptr(), pointer);
    assert_eq!(failure.input.capacity(), capacity);
    assert_eq!(failure.input, copy);
    (failure.error, failure.decision, failure.input)
}

/// One model set under every import that succeeded.
struct Subject {
    keys: Vec<Key>,
    flat: Vec<u8>,
    imports: Vec<AdaptiveSet>,
}

fn subject(u: &Universe, set: &Keys, rng: &mut Rng, tally: &mut Tally) -> Subject {
    let keys: Vec<Key> = set.iter().cloned().collect();
    let flat = keys.concat();
    // A quarter of the inputs arrive with spare capacity.
    let slack = if rng.chance(25) {
        rng.range(1, 4 * u.stride + 64)
    } else {
        0
    };
    let (auto, report) =
        AdaptiveSet::try_import(u.domain, buffer(&flat, slack), Options::default()).unwrap();
    let capacity = report.input_capacity;
    assert!(capacity >= flat.len() + slack);
    let offers = audit(&report, &auto, &keys, u.stride);
    tally.chosen[slot(auto.layout())] += 1;
    tally.proposals += usize::from(offers[4].is_some());
    let restored = auto.to_packed(keys.len()).unwrap();
    assert!(
        restored
            .packed_keys()
            .unwrap()
            .eq(keys.iter().map(Vec::as_slice))
    );
    if !keys.is_empty() {
        assert_eq!(
            auto.to_packed(keys.len() - 1).err(),
            Some(Error::OutputLimit)
        );
    }
    let mut imports = vec![auto];

    // Force each layout in turn under a finite budget. A refusal names its
    // reason and hands the buffer back, which the next attempt reuses.
    let spare = flat.len() + FORCE_BUDGET;
    let mut raw = buffer(&flat, slack);
    for (i, &layout) in LAYOUTS.iter().enumerate() {
        let options = Options {
            force: Some(layout),
            max_bytes: capacity + spare,
            ..Options::default()
        };
        let refusal = match offers[i] {
            Some(b) if b > isize::MAX as usize => Some(Decision::TooLarge),
            Some(b) if i > 0 && b > spare => Some(Decision::PeakLimit),
            Some(_) => None,
            None => Some(report.offers()[i].decision),
        };
        if let Some(reason) = refusal {
            let (error, decision, input) = refuse(u.domain, raw, options);
            assert_eq!(
                (error, decision),
                (Error::Capacity, Some(reason)),
                "{layout:?}"
            );
            raw = input;
            tally.recovered += 1;
            tally.peak_limit += usize::from(reason == Decision::PeakLimit);
            tally.too_large += usize::from(reason == Decision::TooLarge);
            tally.no_proposal += usize::from(reason == Decision::NoProposal);
            continue;
        }
        let (forced, report) = AdaptiveSet::try_import(u.domain, raw, options).unwrap();
        raw = buffer(&flat, slack);
        assert_eq!((forced.layout(), report.layout), (layout, layout));
        assert_eq!(report.gap_bytes(), None);
        for (j, c) in report.offers().iter().enumerate() {
            let expected = if i == j {
                (Decision::Selected, offers[i])
            } else {
                (Decision::NotRequested, None)
            };
            assert_eq!((c.decision, c.bytes), expected);
        }
        let retained = if i == 0 { capacity } else { offers[i].unwrap() };
        assert_eq!(
            (forced.retained_bytes(), report.retained_bytes),
            (retained, retained)
        );
        assert_eq!(
            report.peak_bytes,
            capacity + if i == 0 { 0 } else { retained }
        );
        tally.forced[i] += 1;
        imports.push(forced);
    }

    // Budgets on both sides of an offer change which offers are feasible.
    // Prices never depend on the budget or on spare capacity.
    let mut edges: Vec<usize> = offers.iter().flatten().copied().collect();
    edges.extend(offers.iter().flatten().map(|b| b - usize::from(*b > 0)));
    edges.push(0);
    for _ in 0..3 {
        let options = Options {
            max_bytes: capacity.saturating_add(rng.pick(&edges)),
            search: rng.pick(&[
                Search::Exceptions,
                Search::Exceptions,
                Search::Masks,
                Search::Span,
                Search::Packed,
            ]),
            ..Options::default()
        };
        let (limited, report) =
            AdaptiveSet::try_import(u.domain, buffer(&flat, slack), options).unwrap();
        let limited_offers = audit(&report, &limited, &keys, u.stride);
        for (limited, unlimited) in limited_offers.iter().zip(offers) {
            assert!(limited.is_none() || *limited == unlimited);
        }
        assert!(limited.iter().eq(keys.iter().cloned()));
        tally.budgets += 1;
    }
    if capacity > 0 {
        let options = Options {
            max_bytes: capacity - 1,
            force: rng.pick(&[None, Some(Layout::Packed)]),
            ..Options::default()
        };
        let (error, decision, _) = refuse(u.domain, buffer(&flat, slack), options);
        assert_eq!((error, decision), (Error::Capacity, None));
        tally.recovered += 1;
    }
    Subject {
        keys,
        flat,
        imports,
    }
}

/// Membership, order, rank, selection and windows of one import.
fn answers(u: &Universe, s: &Subject, set: &AdaptiveSet, rng: &mut Rng, tally: &mut Tally) {
    let (keys, n) = (&s.keys, s.keys.len());
    let context = format!("{:?} of {n} keys", set.layout());
    assert_eq!(set.domain(), u.domain);
    assert_eq!(set.cardinality().try_usize(), Ok(n), "{context}");
    let members = set.iter();
    assert_eq!(members.len(), n, "{context}");
    assert!(members.eq(keys.iter().cloned()), "{context}");
    assert_eq!(set.to_sorted_bytes(n).as_ref(), Ok(&s.flat), "{context}");
    if n > 0 {
        assert_eq!(set.to_sorted_bytes(n - 1), Err(Error::OutputLimit));
    }

    // Both ends of the width and of the universe, members, keys one bit
    // from a member in any byte including the padding, and random keys.
    let mut probes = vec![vec![0; u.stride], vec![255; u.stride], u.end[1..].to_vec()];
    probes.push(model::random_key(rng, u.width));
    if u.end.iter().any(|&byte| byte != 0) {
        probes.push(step(&u.end, false)[1..].to_vec());
    }
    for _ in 0..n.min(16) {
        let member = &keys[rng.below(n)];
        let mut near = member.clone();
        flip(&mut near, rng.below(8 * u.stride));
        probes.extend([member.clone(), near]);
    }
    for probe in &probes {
        let expected = u
            .classify(probe)
            .map(|()| keys.binary_search(probe).is_ok());
        assert_eq!(
            set.contains_bytes(probe),
            expected,
            "{context}, key {probe:02x?}"
        );
    }
    for wrong in [vec![], vec![0; u.stride + 1]] {
        assert_eq!(set.contains_bytes(&wrong), Err(Error::WrongLength));
    }
    tally.answers += probes.len() + 8;

    // Endpoints at and beside every probe, zero, the length and one past it.
    let mut ends = vec![vec![0; u.stride + 1], u.end.clone(), step(&u.end, true)];
    for probe in &probes {
        let end = endpoint(probe);
        ends.extend([step(&end, true), end]);
    }
    // A set first byte marks 2^(8 stride) or more, above every key.
    let below = |end: &[u8]| match end[0] {
        0 => keys.partition_point(|key| key[..] < end[1..]),
        _ => n,
    };
    // Always include the first three. On long sets sample the remaining
    // endpoints to bound repeated bitmap population counts.
    for (i, end) in ends.iter().enumerate() {
        if i >= 3 && n > 256 && !rng.chance(40) {
            continue;
        }
        let Some(value) = count(end) else { continue };
        let expected = if *end > u.end {
            Err(Error::InvalidWindow)
        } else {
            Ok(below(end))
        };
        let rank = set.rank(value).map(|rank| rank.try_usize().unwrap());
        assert_eq!(rank, expected, "{context}, rank at {end:02x?}");
        tally.answers += 1;
    }
    tally.full_endpoint += usize::from(!u.clipped());
    for _ in 0..8 {
        let (start, end) = (&ends[rng.below(ends.len())], &ends[rng.below(ends.len())]);
        let (Some(from), Some(to)) = (count(start), count(end)) else {
            continue;
        };
        let window = set.members(from..to);
        if start > end || *end > u.end {
            assert!(matches!(window, Err(Error::InvalidWindow)), "{context}");
        } else {
            let expected = keys[below(start)..below(end)].iter().cloned();
            assert!(
                window.unwrap().eq(expected),
                "{context}, {start:02x?}..{end:02x?}"
            );
        }
        tally.answers += 1;
    }
    for index in [0, n / 2, n.saturating_sub(1), n, n + 1, rng.below(n + 2)] {
        assert_eq!(
            set.select(index as u64),
            keys.get(index).cloned(),
            "{context}, {index}"
        );
    }
    // The length is a valid count and never an index.
    assert_eq!(set.select(count(&u.end).unwrap()), None, "{context}");
    assert_eq!(set.select(u64::MAX), None, "{context}");
}

/// Counts between every pair of imports of two sets, and of one set.
fn overlaps(a: &Subject, b: &Subject, relation: Relation, tally: &mut Tally) {
    let common = a
        .keys
        .iter()
        .filter(|key| b.keys.binary_search(key).is_ok())
        .count();
    for x in &a.imports {
        for y in &b.imports {
            let (p, q) = (x.layout(), y.layout());
            assert_eq!(
                x.overlap(y).unwrap().try_usize(),
                Ok(common),
                "{p:?} with {q:?}"
            );
            assert_eq!(
                y.overlap(x).unwrap().try_usize(),
                Ok(common),
                "{q:?} with {p:?}"
            );
            tally.answers += 2;
            tally.pairs[slot(p)][slot(q)] += 1;
            if common > 0 && masked(p) && masked(q) {
                let (bitmaps, dirty) = (bitmap(p) && bitmap(q), exceptional(p) && exceptional(q));
                if relation == Relation::Same {
                    tally.bitmap_hits += usize::from(bitmaps);
                    tally.dirty_bitmap_hits += usize::from(bitmaps && dirty);
                } else if relation == Relation::Conflict {
                    tally.conflict_hits += 1;
                    tally.cross_hits += usize::from(dirty);
                    tally.cross_bitmap_hits += usize::from(bitmaps && dirty);
                }
            }
        }
        // The same members under another layout, bitmaps included.
        for y in &a.imports {
            let n = a.keys.len();
            assert_eq!(
                x.overlap(y).unwrap().try_usize(),
                Ok(n),
                "{:?}",
                (x.layout(), y.layout())
            );
            tally.answers += 1;
        }
    }
}

/// A symbolic rule evaluated on one key.
fn obeys(rule: Rule, key: &[u8], width: usize) -> bool {
    match rule {
        Rule::Empty => false,
        Rule::Full => true,
        // Rule bits count from the most significant live bit.
        Rule::Bit(i) => bit(key, width - 1 - i),
        Rule::OddParity => key.iter().map(|byte| byte.count_ones()).sum::<u32>() % 2 == 1,
        Rule::EqualHalves => (0..width / 2).all(|i| bit(key, i) == bit(key, i + width / 2)),
    }
}

/// The model of a regular set.
type Member<'a> = Box<dyn Fn(&Key) -> bool + 'a>;

/// Counts against regular sets: a list, its complement, a list or its
/// complement with edits, and a rule with edits.
fn mixed(u: &Universe, a: &Subject, b: &Subject, rng: &mut Rng, tally: &mut Tally) {
    let (n, m) = (a.keys.len(), b.keys.len());
    // Edits override the base answer. Take them from both operands.
    let mut edits = BTreeMap::new();
    for _ in 0..rng.below(40) {
        let source = if rng.chance(50) || m == 0 {
            &a.keys
        } else {
            &b.keys
        };
        if !source.is_empty() {
            edits.insert(source[rng.below(source.len())].clone(), rng.chance(50));
        }
    }
    let list = Set::from_sorted_bytes(u.domain, b.flat.clone()).unwrap();
    let mut operands: Vec<(&str, Set, Member<'_>)> = vec![];
    let present = Box::new(|key: &Key| b.keys.binary_search(key).is_ok());
    operands.push(("list", list.clone(), present));
    let absent = Box::new(|key: &Key| b.keys.binary_search(key).is_err());
    operands.push(("complement", list.complement(), absent));
    let inverted = rng.chance(50);
    let mut edited = if inverted { list.complement() } else { list };
    let mut rules = vec![
        Rule::Empty,
        Rule::Full,
        Rule::OddParity,
        Rule::Bit(rng.below(u.width)),
    ];
    rules.extend([Rule::Bit(0), Rule::Bit(u.width - 1)]);
    if u.width.is_multiple_of(2) {
        rules.push(Rule::EqualHalves);
    }
    let rule = rng.pick(&rules);
    let mut symbolic = Set::rule(u.domain, rule).unwrap();
    for (key, &present) in &edits {
        edited.assign(key, present).unwrap();
        symbolic.assign(key, present).unwrap();
    }
    let width = u.width;
    let edits = &edits;
    let listed = move |key: &Key| {
        let base = inverted ^ b.keys.binary_search(key).is_ok();
        edits.get(key).copied().unwrap_or(base)
    };
    operands.push(("edited", edited, Box::new(listed)));
    let ruled = move |key: &Key| edits.get(key).copied().unwrap_or(obeys(rule, key, width));
    operands.push(("rule", symbolic, Box::new(ruled)));

    for (name, operand, member) in &operands {
        let expected = a.keys.iter().filter(|key| member(key)).count();
        for x in &a.imports {
            let hits = x.intersection_count(operand).unwrap().try_usize();
            assert_eq!(
                hits,
                Ok(expected),
                "{:?} of {n} with {name} of {m}",
                x.layout()
            );
            tally.answers += 1;
            if masked(x.layout()) && *name != "rule" {
                tally.long_list += usize::from(8 * n < m);
                tally.short_list += usize::from(8 * m < n);
            }
        }
    }
    // Another width or another length is refused, never reinterpreted.
    let elsewhere = if u.width < 1024 {
        Domain::new(u.width + 1).unwrap()
    } else {
        Domain::with_len(1024, 5u64).unwrap()
    };
    let stranger = Set::from_sorted_bytes(elsewhere, vec![]).unwrap();
    let foreign = AdaptiveSet::from_sorted_bytes(elsewhere, vec![], Options::default()).unwrap();
    for x in &a.imports {
        assert_eq!(x.intersection_count(&stranger), Err(Error::WrongDomain));
        assert_eq!(x.overlap(&foreign), Err(Error::WrongDomain));
    }
}

/// One fault per input. The error matches the model and the older list
/// constructor, comes before any budget check and returns the allocation.
fn malformed(u: &Universe, s: &Subject, rng: &mut Rng, tally: &mut Tally) {
    let (n, stride) = (s.keys.len(), u.stride);
    let mut faults: Vec<(Vec<u8>, Error)> = vec![];
    if stride > 1 && n > 0 {
        let cut = s.flat.len() - rng.range(1, stride - 1);
        faults.push((s.flat[..cut].to_vec(), Error::WrongLength));
    }
    // A stray byte is a partial record, or at one byte per key a whole
    // record that cannot follow the last one.
    let stray = [&s.flat[..], &[0]].concat();
    if stride > 1 {
        faults.push((stray, Error::WrongLength));
    } else if n > 0 {
        faults.push((stray, Error::UnsortedKeys));
    }
    if n >= 2 {
        let i = rng.below(n - 1);
        let mut swapped = s.keys.clone();
        swapped.swap(i, i + 1);
        faults.push((swapped.concat(), Error::UnsortedKeys));
        let mut repeated = s.keys.clone();
        repeated[i + 1] = repeated[i].clone();
        faults.push((repeated.concat(), Error::UnsortedKeys));
    }
    if n > 0 && !u.width.is_multiple_of(8) {
        // Raising the last key keeps the order, so only the padding is wrong.
        let mut padded = s.flat.clone();
        flip(
            &mut padded[s.flat.len() - stride..],
            rng.range(u.width, 8 * stride - 1),
        );
        faults.push((padded, Error::NonzeroPadding));
    }
    if u.clipped() {
        // The length itself is the first address outside.
        faults.push(([&s.flat[..], &u.end[1..]].concat(), Error::OutOfDomain));
    }
    for (fault, expected) in faults {
        assert_eq!(
            Set::from_sorted_bytes(u.domain, fault.clone()).err(),
            Some(expected)
        );
        let options = Options {
            max_bytes: rng.pick(&[0, usize::MAX]),
            force: rng.pick(&[None, Some(Layout::Projected), Some(Layout::MaskedList)]),
            ..Options::default()
        };
        let (error, decision, _) = refuse(u.domain, buffer(&fault, rng.below(9)), options);
        assert_eq!((error, decision), (expected, None));
        tally.malformed += 1;
    }
}

/// Prints how to rerun the case that failed.
struct Replay(u64, u64);

impl Drop for Replay {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "replay with SULTANSET_ADVERSARIAL_SEED={:#x} SULTANSET_ADVERSARIAL_CASE={} \
                 cargo test --release --test adversarial replay -- --nocapture",
                self.0, self.1
            );
        }
    }
}

fn run(seed: u64, cases: std::ops::Range<u64>, scale: usize) -> Tally {
    let mut tally = Tally::default();
    for index in cases {
        let _replay = Replay(seed, index);
        let rng = &mut Rng::for_case(seed, index);
        let case = Case::random(rng, scale);
        let u = &case.universe;
        if std::env::var_os("SULTANSET_ADVERSARIAL_TRACE").is_some() {
            eprintln!(
                "case {index}: width {} clipped {} varying {} |a| {} |b| {} {:?}",
                u.width,
                u.clipped(),
                case.varying,
                case.a.len(),
                case.b.len(),
                case.relation
            );
        }
        let a = subject(u, &case.a, rng, &mut tally);
        let b = subject(u, &case.b, rng, &mut tally);
        for s in [&a, &b] {
            for set in &s.imports {
                answers(u, s, set, rng, &mut tally);
            }
        }
        overlaps(&a, &b, case.relation, &mut tally);
        mixed(u, &a, &b, rng, &mut tally);
        mixed(u, &b, &a, rng, &mut tally);
        malformed(u, &a, rng, &mut tally);
        tally.clipped += usize::from(u.clipped());
        tally.unaligned += usize::from(!u.width.is_multiple_of(8));
        tally.widest += usize::from(u.width == 1024);
    }
    tally
}

/// The fixed run, with proof that it reached what it was written for.
#[test]
fn stock_cases_agree_with_the_model() {
    let t = run(STOCK_SEED, 0..STOCK_CASES, STOCK_SCALE);
    eprintln!(
        "{} answers, chosen {:?}, forced {:?}, refused {} peak {} large {} unproposed, \
         {} proposals, bitmap hits {} and {} dirty, conflict hits {} with {} crossed and \
         {} crossed bitmaps, {} long and {} short lists",
        t.answers,
        t.chosen,
        t.forced,
        t.peak_limit,
        t.too_large,
        t.no_proposal,
        t.proposals,
        t.bitmap_hits,
        t.dirty_bitmap_hits,
        t.conflict_hits,
        t.cross_hits,
        t.cross_bitmap_hits,
        t.long_list,
        t.short_list
    );
    // Every layout won an automatic import and was built by force.
    assert!(t.chosen.iter().chain(&t.forced).all(|&count| count > 0));
    // Every ordered pair of layouts was compared.
    assert!(
        t.pairs.iter().flatten().all(|&count| count > 0),
        "{:?}",
        t.pairs
    );
    assert!(t.peak_limit > 0 && t.too_large > 0 && t.no_proposal > 0 && t.proposals > 0);
    assert!(t.bitmap_hits > 0 && t.dirty_bitmap_hits > 0 && t.conflict_hits > 0);
    assert!(t.cross_hits > 0 && t.cross_bitmap_hits > 0);
    assert!(t.long_list > 0 && t.short_list > 0);
    assert!(t.clipped > 0 && t.unaligned > 0 && t.widest > 0 && t.full_endpoint > 0);
    assert!(t.malformed > 0 && t.recovered > 0 && t.budgets > 0);
}

fn setting(name: &str) -> Option<u64> {
    let text = std::env::var(name).ok()?;
    let parsed = match text.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => text.parse(),
    };
    Some(parsed.unwrap_or_else(|_| panic!("{name} must be a decimal or 0x number")))
}

/// Fresh cases on request. Without a seed this does nothing.
#[test]
fn replay() {
    let Some(seed) = setting("SULTANSET_ADVERSARIAL_SEED") else {
        return;
    };
    let cases = match setting("SULTANSET_ADVERSARIAL_CASE") {
        Some(case) => case..case + 1,
        None => 0..setting("SULTANSET_ADVERSARIAL_CASES").unwrap_or(STOCK_CASES),
    };
    let scale = setting("SULTANSET_ADVERSARIAL_SCALE").map_or(STOCK_SCALE, |n| n as usize);
    let t = run(seed, cases.clone(), scale);
    eprintln!(
        "seed {seed:#x}, cases {cases:?}: {} answers, chosen {:?}, forced {:?}",
        t.answers, t.chosen, t.forced
    );
}

/// Two inventories in one list. Until M17 no mask with exceptions was
/// proposed here, and a complete comparison reported no gap for a 50,072
/// byte list. The record of the order-free certificate experiment keeps that
/// counterexample. The selector now fixes the bits that split the keys 60 to
/// 40 and reaches the 40,264 bytes that record priced by hand. A zero gap
/// still covers only the six offers.
#[test]
fn a_zero_gap_covers_only_the_offers() {
    let rng = &mut Rng::for_case(STOCK_SEED, u64::MAX);
    let first = rng.next() >> 16;
    let mut second = first;
    while (first ^ second).count_ones() < 20 {
        second ^= 1 << rng.below(48);
    }
    let mut low: Vec<u64> = (0..1 << 16).collect();
    let mut draw = |prefix: u64, n: usize| -> Vec<u64> {
        for i in 0..n {
            let j = rng.range(i, low.len() - 1);
            low.swap(i, j);
        }
        low[..n].iter().map(|x| prefix << 16 | x).collect()
    };
    let mut values = draw(first, 6000);
    values.extend(draw(second, 4000));
    values.sort_unstable();
    let raw: Vec<u8> = values.iter().flat_map(|x| x.to_be_bytes()).collect();
    let keys: Vec<Key> = values.iter().map(|x| x.to_be_bytes().to_vec()).collect();

    let d = Domain::new(64).unwrap();
    let (set, report) = AdaptiveSet::try_import(d, raw, Options::default()).unwrap();
    let offers = audit(&report, &set, &keys, 8);
    // All 36 bits vary in one word: 8 + 64 + 10,000 * 5.
    assert_eq!(offers[2], Some(50_072));
    assert_eq!(report.gap_bytes(), Some(0));

    // Fix the 20 bits at the majority's value. The 6,000 fit a bitmap of
    // 2^16 bits and the 4,000 are stored whole. Count them with integers.
    let fixed = !0xffff;
    let core = values.iter().filter(|&&x| x & fixed == first << 16).count();
    let bitmap = 8 + STEP + (1usize << 16) / 8 + (values.len() - core) * 8;
    let list = 8 + STEP + core * 2 + (values.len() - core) * 8;
    assert_eq!((core, bitmap, list), (6000, 40_264, 44_072));
    assert_eq!(
        (report.layout, offers[4], offers[5]),
        (Layout::DenseExceptions, Some(list), Some(bitmap))
    );
    assert_eq!(report.offers()[5].exceptions, 4000);
    assert_eq!(report.offers()[5].decision, Decision::Selected);
}

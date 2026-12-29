//! Research prototype for exact symbolic evolution, using only the public API.
//!
//! Two questions are tested. Within one domain, can a set be restated as a
//! primitive rule plus a short verified list of exceptions? Across domains,
//! can a recorded rule be zero-extended without listing its members?
//!
//! Nothing here finds a rule on its own. The caller supplies the candidate
//! rules or the recipe. The code prices each candidate by an exact count,
//! lists a bounded residual and proves the restated set equal to the input.

use std::collections::BTreeSet;
use std::time::Instant;
use sultanset::{AdaptiveSet, Count, Domain, Error, Order, Rule, Set};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A primitive rule or its complement within the domain.
#[derive(Clone, Copy, Debug)]
struct Base {
    rule: Rule,
    inverted: bool,
}

impl Base {
    fn set(self, domain: Domain) -> Result<Set, Error> {
        let mut set = Set::rule(domain, self.rule)?;
        if self.inverted {
            set.invert();
        }
        Ok(set)
    }
}

/// Both constants, both parities, equal halves and the chosen single bits,
/// each with its complement. The caller picks which bits to price.
fn family(bits: &[usize]) -> Vec<Base> {
    let mut rules = vec![Rule::Empty, Rule::OddParity, Rule::EqualHalves];
    rules.extend(bits.iter().map(|&i| Rule::Bit(i)));
    rules
        .into_iter()
        .flat_map(|rule| [false, true].map(|inverted| Base { rule, inverted }))
        .collect()
}

struct Ranking {
    /// Nearest candidate and its exact symmetric difference with the target.
    nearest: Option<(Base, Set)>,
    priced: Vec<(Base, Count)>,
    refused: Vec<(Base, Error)>,
}

/// Price every candidate by the exact size of its symmetric difference with
/// the target. No member is listed. The first candidate wins a tie.
fn rank(target: &Set, candidates: &[Base]) -> Ranking {
    let mut ranking = Ranking {
        nearest: None,
        priced: Vec::new(),
        refused: Vec::new(),
    };
    for &base in candidates {
        let diff = base
            .set(target.domain())
            .and_then(|rule| target.symmetric_difference(&rule));
        match diff {
            Err(error) => ranking.refused.push((base, error)),
            Ok(diff) => {
                ranking.priced.push((base, diff.cardinality().clone()));
                let closer = ranking
                    .nearest
                    .as_ref()
                    .is_none_or(|(_, best)| diff.cardinality() < best.cardinality());
                if closer {
                    ranking.nearest = Some((base, diff));
                }
            }
        }
    }
    ranking
}

/// List a difference of at most `max` keys by selection. Each call descends
/// the width once and never walks the runs of the base. On a rule with edits
/// it also rescans every stored edit, so the total is residual times edits.
fn residual(diff: &Set, max: usize) -> Option<Set> {
    let n = diff.cardinality().try_usize().ok().filter(|&n| n <= max)?;
    let mut bytes = Vec::with_capacity(n * diff.domain().byte_len());
    for index in 0..n {
        bytes.extend(diff.select(index as u64)?);
    }
    Set::from_sorted_bytes(diff.domain(), bytes).ok()
}

/// Exact equality within one domain. A refused combination proves nothing.
fn equal(a: &Set, b: &Set) -> bool {
    a.symmetric_difference(b)
        .is_ok_and(|diff| diff.cardinality() == &Count::from(0))
}

struct Rebased {
    base: Base,
    residual: Set,
    set: Set,
}

/// Restate `target` as the nearest candidate toggled by at most `max` keys,
/// or return `None`. The result is accepted only after an exact comparison.
fn settle(target: &Set, ranking: &Ranking, max: usize) -> Option<Rebased> {
    let (base, diff) = ranking.nearest.as_ref()?;
    let residual = residual(diff, max)?;
    let set = base
        .set(target.domain())
        .ok()?
        .symmetric_difference(&residual)
        .ok()?;
    equal(&set, target).then_some(Rebased {
        base: *base,
        residual,
        set,
    })
}

fn rebase(target: &Set, candidates: &[Base], max: usize) -> Option<Rebased> {
    settle(target, &rank(target, candidates), max)
}

fn key(domain: Domain, value: u64) -> Vec<u8> {
    let len = domain.byte_len();
    let mut out = vec![0; len];
    let used = len.min(8);
    out[len - used..].copy_from_slice(&value.to_be_bytes()[8 - used..]);
    out
}

fn list(domain: Domain, values: impl IntoIterator<Item = u64>) -> Set {
    let sorted: BTreeSet<u64> = values.into_iter().collect();
    let bytes = sorted.into_iter().flat_map(|v| key(domain, v)).collect();
    Set::from_sorted_bytes(domain, bytes).unwrap()
}

fn keys_of(set: &Set) -> Vec<Vec<u8>> {
    set.packed_keys().unwrap().map(<[u8]>::to_vec).collect()
}

fn table(set: &Set, length: u64) -> Vec<bool> {
    let domain = set.domain();
    (0..length)
        .map(|v| set.contains_bytes(&key(domain, v)).unwrap())
        .collect()
}

/// A count as big-endian digits with no leading zero, for closed forms.
fn powers_of_two(exponents: &[usize]) -> Vec<u8> {
    let top = *exponents.iter().max().unwrap();
    let mut bytes = vec![0u8; top / 8 + 1];
    let len = bytes.len();
    for &e in exponents {
        bytes[len - 1 - e / 8] |= 1 << (e % 8);
    }
    bytes
}

fn bit_length(count: &Count) -> usize {
    let bytes = count.to_be_bytes();
    8 * (bytes.len() - 1) + (8 - bytes[0].leading_zeros() as usize)
}

// ---------------------------------------------------------------------------
// Choosing a base inside one domain.
// ---------------------------------------------------------------------------

#[test]
fn exact_distances_and_rebases_match_truth_tables_in_small_domains() {
    let mut rng = Rng(0x21);
    let (mut rebased, mut kept, mut priced) = (0, 0, 0);
    for width in 3..=10usize {
        for cut in [false, true] {
            let full = 1u64 << width;
            let length = if cut {
                full - 1 - rng.below(full / 3)
            } else {
                full
            };
            let domain = Domain::with_len(width, length).unwrap();
            let bits: Vec<usize> = (0..width).collect();
            let candidates = family(&bits);
            for trial in 0..24 {
                // A rule with a few edits, a plain list or a blend of two rules.
                let start = candidates[rng.below(candidates.len() as u64) as usize];
                let Ok(mut target) = start.set(domain) else {
                    continue;
                };
                match trial % 3 {
                    0 => {
                        for _ in 0..rng.below(7) {
                            target.toggle(&key(domain, rng.below(length))).unwrap();
                        }
                    }
                    1 => target = list(domain, (0..rng.below(12)).map(|_| rng.below(length))),
                    _ => {
                        let other = candidates[rng.below(candidates.len() as u64) as usize];
                        if let Ok(other) = other.set(domain) {
                            target = target.intersection(&other).unwrap();
                        }
                    }
                }
                let truth = table(&target, length);
                let ranking = rank(&target, &candidates);
                let mut best = u64::MAX;
                for (base, distance) in &ranking.priced {
                    let rule = table(&base.set(domain).unwrap(), length);
                    let brute = truth.iter().zip(&rule).filter(|(a, b)| a != b).count() as u64;
                    assert_eq!(distance, &Count::from(brute), "{base:?} width {width}");
                    best = best.min(brute);
                    priced += 1;
                }
                for (base, error) in &ranking.refused {
                    assert!(matches!(base.rule, Rule::EqualHalves));
                    assert_eq!(*error, Error::OddWidth);
                }
                match settle(&target, &ranking, 8) {
                    Some(found) => {
                        assert!(best <= 8);
                        assert_eq!(found.residual.cardinality(), &Count::from(best));
                        assert_eq!(table(&found.set, length), truth);
                        rebased += 1;
                    }
                    None => {
                        assert!(best > 8);
                        kept += 1;
                    }
                }
            }
        }
    }
    println!("m21_symbolic small priced={priced} rebased={rebased} kept={kept}");
    assert!(rebased > 100 && kept > 20);
}

#[test]
fn sparse_edits_on_a_1024_bit_rule_return_the_rule_and_the_edits() {
    let domain = Domain::new(1024).unwrap();
    let rule = Set::rule(domain, Rule::OddParity).unwrap();
    // Three members to drop and three absentees to add.
    let mut odd = Vec::new();
    let mut even = Vec::new();
    let mut rng = Rng(9);
    while odd.len() < 3 || even.len() < 3 {
        let candidate: Vec<u8> = (0..128).map(|_| rng.next() as u8).collect();
        let ones: u32 = candidate.iter().map(|b| b.count_ones()).sum();
        let side = if ones % 2 == 1 { &mut odd } else { &mut even };
        if side.len() < 3 {
            side.push(candidate);
        }
    }
    // Built by algebra, so the edits are not handed over as such.
    let target = rule
        .union(&Set::packed(domain, &even).unwrap())
        .unwrap()
        .difference(&Set::packed(domain, &odd).unwrap())
        .unwrap();
    let candidates = family(&[0, 511, 1023]);
    let started = Instant::now();
    let ranking = rank(&target, &candidates);
    let found = settle(&target, &ranking, 16).unwrap();
    let elapsed = started.elapsed();
    assert!(matches!(found.base.rule, Rule::OddParity) && !found.base.inverted);
    let edits: BTreeSet<Vec<u8>> = odd.iter().chain(&even).cloned().collect();
    assert_eq!(
        keys_of(&found.residual),
        edits.iter().cloned().collect::<Vec<_>>()
    );
    assert!(ranking.refused.is_empty());
    // Every other candidate is at least 2^1022 keys away.
    let far = ranking
        .priced
        .iter()
        .filter(|(_, distance)| distance != &Count::from(6))
        .map(|(_, distance)| bit_length(distance))
        .min()
        .unwrap();
    assert!(far >= 1023, "{far}");
    println!(
        "m21_symbolic edits1024 candidates={} nearest=6 next_bits={far} time={elapsed:?}",
        candidates.len()
    );
    // The complement moves to the complemented rule with the same six keys.
    let flipped = rebase(&target.complement(), &candidates, 16).unwrap();
    assert!(matches!(flipped.base.rule, Rule::OddParity) && flipped.base.inverted);
    assert_eq!(keys_of(&flipped.residual), keys_of(&found.residual));
    // A budget below the residual keeps the set as it is.
    assert!(settle(&target, &ranking, 5).is_none());
    // Restating the restated set changes nothing.
    let again = rebase(&found.set, &candidates, 16).unwrap();
    assert!(matches!(again.base.rule, Rule::OddParity) && !again.base.inverted);
    assert_eq!(keys_of(&again.residual), keys_of(&found.residual));
}

#[test]
fn a_listed_rule_in_a_short_1024_bit_domain_becomes_a_rule_with_exceptions() {
    // Address universe: [0, 16384) stored as 128-byte keys. Members are the
    // odd addresses with a growing number of toggled addresses.
    const LENGTH: u64 = 1 << 14;
    let domain = Domain::with_len(1024, LENGTH).unwrap();
    let mut rng = Rng(77);
    let mut members: BTreeSet<u64> = (0..LENGTH).filter(|v| v % 2 == 1).collect();
    let candidates = family(&[1023]);
    let mut toggled = BTreeSet::new();
    for edits in [0usize, 8, 16, 256] {
        while toggled.len() < edits {
            let v = rng.below(LENGTH);
            if toggled.insert(v) && !members.remove(&v) {
                members.insert(v);
            }
        }
        let target = list(domain, members.iter().copied());
        let started = Instant::now();
        let ranking = rank(&target, &candidates);
        let priced = started.elapsed();
        let (base, diff) = ranking.nearest.as_ref().unwrap();
        assert!(matches!(base.rule, Rule::Bit(1023)) && !base.inverted);
        assert_eq!(diff.cardinality(), &Count::from(edits as u64));
        let empty = &ranking.priced[0];
        assert!(matches!(empty.0.rule, Rule::Empty) && !empty.0.inverted);
        assert_eq!(empty.1, Count::from(members.len() as u64));

        // Two ways to list the residual. They agree, and their costs differ.
        let started = Instant::now();
        let by_select = residual(diff, edits).unwrap();
        let select_time = started.elapsed();
        let started = Instant::now();
        let by_stream = diff.to_packed(edits).unwrap();
        let stream_time = started.elapsed();
        assert_eq!(keys_of(&by_select), keys_of(&by_stream));
        let expect: Vec<Vec<u8>> = toggled.iter().map(|&v| key(domain, v)).collect();
        assert_eq!(keys_of(&by_select), expect);

        let found = settle(&target, &ranking, edits).unwrap();
        assert!(equal(&found.set, &target));
        assert_eq!(found.set.cardinality(), target.cardinality());
        assert!(settle(&target, &ranking, edits.saturating_sub(1)).is_none() || edits == 0);
        let adaptive = AdaptiveSet::from_sorted(
            domain,
            members.iter().flat_map(|&v| key(domain, v)).collect(),
        )
        .unwrap();
        println!(
            "m21_symbolic listed edits={edits} members={} packed_B={} adaptive={:?}/{}B \
             exception_B={} candidates={} price={priced:?} select={select_time:?} \
             stream={stream_time:?}",
            members.len(),
            members.len() * 128,
            adaptive.layout(),
            adaptive.retained_bytes(),
            edits * 128,
            candidates.len(),
        );
    }
}

#[test]
fn counterexamples_keep_the_set_or_expose_an_arbitrary_choice() {
    let domain = Domain::new(1024).unwrap();
    let candidates = family(&[0, 1, 1023]);

    // A random list is nearest to the empty rule, at its own length.
    let mut rng = Rng(5);
    let random: Vec<[u8; 128]> = (0..500)
        .map(|_| std::array::from_fn(|_| rng.next() as u8))
        .collect();
    let target = Set::packed(domain, &random).unwrap();
    let ranking = rank(&target, &candidates);
    let (base, diff) = ranking.nearest.unwrap();
    assert!(matches!(base.rule, Rule::Empty) && !base.inverted);
    assert_eq!(diff.cardinality(), &500.into());
    // A caller who wants fewer exceptions than members gets nothing.
    assert!(rebase(&target, &candidates, 499).is_none());

    // The exclusive or of two bits is a three-node diagram outside the family.
    let a = Set::rule(domain, Rule::Bit(0)).unwrap();
    let b = Set::rule(domain, Rule::Bit(1)).unwrap();
    let composite = a.symmetric_difference(&b).unwrap();
    let ranking = rank(&composite, &candidates);
    let nearest = ranking.nearest.unwrap().1.cardinality().clone();
    assert_eq!(nearest.to_be_bytes(), powers_of_two(&[1023]));
    assert!(rebase(&composite, &candidates, 1 << 20).is_none());
    assert!(ranking.priced.iter().all(|(_, d)| d == &nearest));
    // The same search succeeds only when the caller already holds the answer.
    assert!(equal(&composite, &b.symmetric_difference(&a).unwrap()));

    // Two candidates at the same distance: the order of the list decides.
    let tiny = Domain::with_len(8, 4).unwrap();
    let one = list(tiny, [1]);
    let forward = family(&[7]);
    let mut backward = forward.clone();
    backward.reverse();
    let first = rebase(&one, &forward, 1).unwrap();
    let second = rebase(&one, &backward, 1).unwrap();
    assert!(matches!(first.base.rule, Rule::Empty));
    assert!(matches!(second.base.rule, Rule::Bit(7)) && !second.base.inverted);
    assert_eq!(keys_of(&first.residual), [key(tiny, 1)]);
    assert_eq!(keys_of(&second.residual), [key(tiny, 3)]);
    assert!(equal(&first.set, &second.set));

    // An odd width has no equal-halves candidate.
    let odd_width = Domain::new(1023).unwrap();
    let ranking = rank(
        &Set::rule(odd_width, Rule::OddParity).unwrap(),
        &family(&[0]),
    );
    assert_eq!(ranking.refused.len(), 2);
    assert!(ranking.refused.iter().all(|(_, e)| *e == Error::OddWidth));
}

#[test]
fn proofs_at_1024_bits_hold_for_rules_and_stop_at_listed_diagrams() {
    let domain = Domain::new(1024).unwrap();
    let parity = Set::rule(domain, Rule::OddParity).unwrap();
    let halves = Set::rule(domain, Rule::EqualHalves).unwrap();
    let high = Set::rule(domain, Rule::Bit(0)).unwrap();
    let low = Set::rule(domain, Rule::Bit(1023)).unwrap();
    // Closed forms. Equal halves always have even parity, so the two rules
    // are disjoint and their difference is the sum of their sizes.
    let distance = |a: &Set, b: &Set| {
        a.symmetric_difference(b)
            .unwrap()
            .cardinality()
            .to_be_bytes()
    };
    assert_eq!(distance(&parity, &halves), powers_of_two(&[1023, 512]));
    assert_eq!(distance(&high, &low), powers_of_two(&[1023]));
    assert_eq!(distance(&parity, &low), powers_of_two(&[1023]));
    // Half of the equal pairs have the low bit set.
    assert_eq!(distance(&halves, &low), powers_of_two(&[1023]));
    assert_eq!(
        distance(&parity, &parity.complement()),
        powers_of_two(&[1024])
    );
    assert!(equal(&parity, &parity.complement().complement()));
    // Equal halves in most-significant-first order is refused outright.
    assert_eq!(
        Set::symbolic(domain, Rule::EqualHalves, Order::Natural).err(),
        Some(Error::UnsupportedOrder)
    );

    // Listed diagrams of random keys run into the node limit.
    let mut rng = Rng(11);
    let random: Vec<[u8; 128]> = (0..2048)
        .map(|_| std::array::from_fn(|_| rng.next() as u8))
        .collect();
    let packed_route = Set::packed(domain, &random).unwrap();
    let mut report = Vec::new();
    for n in [64usize, 900, 1024] {
        let started = Instant::now();
        let diagram = Set::diagram(domain, &random[..n], Order::Natural);
        let built = started.elapsed();
        let started = Instant::now();
        let outcome = match &diagram {
            Err(error) => format!("build {error:?}"),
            Ok(set) => match set.symmetric_difference(&halves) {
                Err(error) => format!("difference {error:?}"),
                Ok(diff) => format!("exact {} bits", bit_length(diff.cardinality())),
            },
        };
        report.push(format!(
            "{n}:{outcome} build={built:?} diff={:?}",
            started.elapsed()
        ));
    }
    println!("m21_symbolic diagram_limits {}", report.join(" | "));
    assert!(report[0].starts_with("64:exact 513 bits"));
    assert!(report[1].starts_with("900:exact 513 bits"));
    assert!(report[2].starts_with("1024:build Capacity"));
    // The packed list of the same keys is priced against any rule by probes.
    let started = Instant::now();
    for rule in [&parity, &halves, &high, &low] {
        let diff = packed_route.symmetric_difference(rule).unwrap();
        assert!(bit_length(diff.cardinality()) >= 513);
    }
    println!(
        "m21_symbolic packed_route keys=2048 rules=4 time={:?}",
        started.elapsed()
    );
}

// ---------------------------------------------------------------------------
// Zero-extending a recorded rule into a wider domain.
// ---------------------------------------------------------------------------

/// What the caller already knows about a symbolic set: its rule and edits.
/// `Set` does not expose either, so this cannot be recovered from the set.
#[derive(Clone)]
struct Recipe {
    domain: Domain,
    base: Base,
    edits: Vec<Vec<u8>>,
}

impl Recipe {
    fn set(&self) -> Set {
        let mut set = self.base.set(self.domain).unwrap();
        for edit in &self.edits {
            set.toggle(edit).unwrap();
        }
        set
    }
}

/// The rule that tests the same numeric predicate at a greater width.
/// Bit indices count from the top, so they shift. Parity ignores leading
/// zeros. Equal halves compares different bits at each width.
fn transport(rule: Rule, from: usize, to: usize) -> Option<Rule> {
    match rule {
        Rule::Empty | Rule::Full | Rule::OddParity => Some(rule),
        Rule::Bit(i) => Some(Rule::Bit(i + to - from)),
        Rule::EqualHalves => None,
    }
}

/// The interval [0, bound) built from single-bit rules, with the number of
/// set operations used. Proved exact by its count and an empty upper window.
fn below(domain: Domain, bound: &Count) -> Result<(Set, usize), Error> {
    if bound == &domain.length() {
        return Ok((Set::rule(domain, Rule::Full)?, 0));
    }
    let width = domain.width();
    let raw = bound.to_be_bytes();
    let bit = |index: usize| {
        let weight = width - 1 - index;
        raw.len() > weight / 8 && raw[raw.len() - 1 - weight / 8] >> (weight % 8) & 1 == 1
    };
    let mut interval = Set::rule(domain, Rule::Empty)?;
    let Some(last) = (0..width).rev().find(|&index| bit(index)) else {
        return Ok((interval, 0));
    };
    let mut prefix = Set::rule(domain, Rule::Full)?;
    let mut ops = 0;
    for index in 0..=last {
        let one = Set::rule(domain, Rule::Bit(index))?;
        if bit(index) {
            interval = interval.union(&prefix.difference(&one)?)?;
            ops += 2;
            if index < last {
                prefix = prefix.intersection(&one)?;
                ops += 1;
            }
        } else {
            prefix = prefix.difference(&one)?;
            ops += 1;
        }
    }
    let exact = interval.cardinality() == bound
        && interval.range_count(bound.clone()..domain.length())? == Count::from(0);
    assert!(exact, "interval proof failed");
    Ok((interval, ops))
}

fn pad(target: Domain, key: &[u8]) -> Vec<u8> {
    let mut wide = vec![0; target.byte_len() - key.len()];
    wide.extend_from_slice(key);
    wide
}

/// Zero-extend by masking the transported rule to the old length.
fn widen_by_mask(recipe: &Recipe, target: Domain) -> Result<Option<(Set, usize)>, Error> {
    let source = recipe.domain;
    let Some(rule) = transport(recipe.base.rule, source.width(), target.width()) else {
        return Ok(None);
    };
    let base = Base {
        rule,
        inverted: recipe.base.inverted,
    };
    let mut set = base.set(target)?;
    let mut ops = 0;
    if target.length() != source.length() {
        let (mask, built) = below(target, &source.length())?;
        set = set.intersection(&mask)?;
        ops = built + 1;
    }
    for edit in &recipe.edits {
        set.toggle(&pad(target, edit))?;
    }
    Ok(Some((set, ops)))
}

/// Zero-extend by removing the transported rule's members in the new upper
/// window, when an exact count shows there are at most `max` of them.
fn widen_by_residual(recipe: &Recipe, target: Domain, max: usize) -> Result<Option<Set>, Error> {
    let source = recipe.domain;
    let Some(rule) = transport(recipe.base.rule, source.width(), target.width()) else {
        return Ok(None);
    };
    let base = Base {
        rule,
        inverted: recipe.base.inverted,
    };
    let mut set = base.set(target)?;
    let window = source.length()..target.length();
    let outside = set.range_count(window.clone())?;
    if outside.try_usize().is_ok_and(|n| n <= max) {
        let extra: Vec<u8> = set.members(window)?.flatten().collect();
        set.assign_batch(extra, false, usize::MAX)?;
    } else {
        return Ok(None);
    }
    for edit in &recipe.edits {
        set.toggle(&pad(target, edit))?;
    }
    Ok(Some(set))
}

/// The exact facts the public API can state across two domains.
fn counts_agree(source: &Set, wide: &Set, thresholds: &[Count]) {
    let old = source.domain().length();
    assert_eq!(wide.cardinality(), source.cardinality());
    assert_eq!(
        wide.range_count(old.clone()..wide.domain().length()),
        Ok(0.into())
    );
    for end in thresholds {
        if end <= &old {
            assert_eq!(
                wide.count_below(end.clone()),
                source.count_below(end.clone())
            );
        }
    }
}

#[test]
fn transported_rules_match_every_address_in_small_domains() {
    let mut rng = Rng(0x77);
    let (mut checked, mut refused) = (0, 0);
    for width in 2..=8usize {
        for extra in [0usize, 1, 3] {
            let full = 1u64 << width;
            for length in [full, full - 1, full / 2 + 1, 1] {
                let source = Domain::with_len(width, length).unwrap();
                let wide_full = 1u64 << (width + extra);
                for target_length in [length, length + 1, wide_full] {
                    if target_length > wide_full {
                        continue;
                    }
                    let target = Domain::with_len(width + extra, target_length).unwrap();
                    let bits: Vec<usize> = (0..width).collect();
                    for base in family(&bits) {
                        if base.set(source).is_err() {
                            continue;
                        }
                        let edits = (0..rng.below(4))
                            .map(|_| key(source, rng.below(length)))
                            .collect::<BTreeSet<_>>();
                        let recipe = Recipe {
                            domain: source,
                            base,
                            edits: edits.into_iter().collect(),
                        };
                        let old = recipe.set();
                        let Some((wide, _)) = widen_by_mask(&recipe, target).unwrap() else {
                            assert!(matches!(base.rule, Rule::EqualHalves));
                            refused += 1;
                            continue;
                        };
                        let mut expect = table(&old, length);
                        expect.resize(target_length as usize, false);
                        assert_eq!(
                            table(&wide, target_length),
                            expect,
                            "{base:?} {width}+{extra}"
                        );
                        let thresholds: Vec<Count> = (0..=length).map(Count::from).collect();
                        counts_agree(&old, &wide, &thresholds);
                        if let Some(other) = widen_by_residual(&recipe, target, 64).unwrap() {
                            assert!(equal(&other, &wide));
                        }
                        checked += 1;
                    }
                }
            }
        }
    }
    println!("m21_symbolic transport_small checked={checked} equal_halves_refused={refused}");
    assert!(checked > 2000);
}

#[test]
fn recorded_rules_widen_to_1024_bits_by_mask_or_by_a_counted_residual() {
    let target = Domain::new(1024).unwrap();
    let mut rng = Rng(0x1024);
    let mut thresholds: Vec<Count> = (0..=64).map(|e| Count::from_u128(1u128 << e)).collect();
    thresholds.extend((0..64).map(|_| Count::from(rng.next())));
    for (width, rule) in [
        (64usize, Rule::Bit(63)),
        (512, Rule::Bit(0)),
        (1000, Rule::OddParity),
    ] {
        let source = Domain::new(width).unwrap();
        let edits: BTreeSet<Vec<u8>> = (0..5).map(|_| key(source, rng.next())).collect();
        let recipe = Recipe {
            domain: source,
            base: Base {
                rule,
                inverted: width == 512,
            },
            edits: edits.into_iter().collect(),
        };
        let old = recipe.set();
        let started = Instant::now();
        let (wide, ops) = widen_by_mask(&recipe, target).unwrap().unwrap();
        let elapsed = started.elapsed();
        counts_agree(&old, &wide, &thresholds);
        for edit in &recipe.edits {
            assert_eq!(
                wide.contains_bytes(&pad(target, edit)),
                old.contains_bytes(edit)
            );
        }
        // The same rule built in the target is astronomically far away, so
        // no short residual exists and the counted route declines.
        assert!(
            widen_by_residual(&recipe, target, 1 << 20)
                .unwrap()
                .is_none()
        );
        let rule_wide = transport(rule, width, 1024).unwrap();
        let direct = Base {
            rule: rule_wide,
            inverted: recipe.base.inverted,
        }
        .set(target)
        .unwrap();
        let gap = direct.symmetric_difference(&wide).unwrap();
        println!(
            "m21_symbolic transport1024 width={width} rule={rule:?} ops={ops} time={elapsed:?} \
             members_bits={} gap_to_same_rule_bits={}",
            bit_length(wide.cardinality()),
            bit_length(gap.cardinality())
        );
        assert!(bit_length(gap.cardinality()) > 1000);
    }

    // A short declared length that grows by half: 250 odd addresses appear
    // in the new window and are removed one by one.
    let source = Domain::with_len(64, 1000).unwrap();
    let grown = Domain::with_len(1024, 1500).unwrap();
    let recipe = Recipe {
        domain: source,
        base: Base {
            rule: Rule::Bit(63),
            inverted: false,
        },
        edits: vec![key(source, 2), key(source, 999)],
    };
    let old = recipe.set();
    let started = Instant::now();
    let counted = widen_by_residual(&recipe, grown, 250).unwrap().unwrap();
    let counted_time = started.elapsed();
    let started = Instant::now();
    let (masked, ops) = widen_by_mask(&recipe, grown).unwrap().unwrap();
    let masked_time = started.elapsed();
    assert!(equal(&counted, &masked));
    assert!(widen_by_residual(&recipe, grown, 249).unwrap().is_none());
    let all: Vec<Count> = (0..=1000).map(Count::from).collect();
    counts_agree(&old, &counted, &all);
    assert_eq!(table(&counted, 1500)[..1000], table(&old, 1000)[..]);
    println!(
        "m21_symbolic grown residual=250 counted={counted_time:?} mask_ops={ops} masked={masked_time:?}"
    );
    // The same length at a greater width needs no mask and no residual.
    let same = Domain::with_len(1024, 1000).unwrap();
    let (moved, ops) = widen_by_mask(&recipe, same).unwrap().unwrap();
    assert_eq!(ops, 0);
    assert_eq!(table(&moved, 1000), table(&old, 1000));
}

#[test]
fn equal_halves_does_not_transport() {
    // At four bits the rule holds 0, 5, 10 and 15. At six bits the same
    // values are not the equal-halves rule, which holds 0, 9, 18 and so on.
    let source = Domain::new(4).unwrap();
    let target = Domain::new(6).unwrap();
    let old = Set::rule(source, Rule::EqualHalves).unwrap();
    assert_eq!(old.to_u64_vec(4).unwrap(), [0, 5, 10, 15]);
    let recipe = Recipe {
        domain: source,
        base: Base {
            rule: Rule::EqualHalves,
            inverted: false,
        },
        edits: Vec::new(),
    };
    assert!(widen_by_mask(&recipe, target).unwrap().is_none());
    // The finite route is exact, and the empty rule is then the nearest base.
    let wide = old.to_packed(4).unwrap().widen(target, usize::MAX).unwrap();
    let wide = wide.to_packed(4).unwrap();
    let bits: Vec<usize> = (0..6).collect();
    let ranking = rank(&wide, &family(&bits));
    let (base, diff) = ranking.nearest.unwrap();
    assert!(matches!(base.rule, Rule::Empty) && !base.inverted);
    assert_eq!(diff.cardinality(), &4.into());
    let same_name = Set::rule(target, Rule::EqualHalves).unwrap();
    let gap = wide.symmetric_difference(&same_name).unwrap();
    assert_eq!(gap.cardinality(), &10.into());
    // The member count is 2^(width/2), so listing stops being an option:
    // at 64 bits the residual is 2^32 keys and at 1,024 bits 2^512.
    let big = Set::rule(Domain::new(1024).unwrap(), Rule::EqualHalves).unwrap();
    assert_eq!(big.cardinality().to_be_bytes(), powers_of_two(&[512]));
    assert_eq!(big.to_packed(1 << 30).err(), Some(Error::OutputLimit));
    assert_eq!(
        big.widen(Domain::new(1024).unwrap(), usize::MAX).err(),
        Some(Error::ExpectedPacked)
    );
}

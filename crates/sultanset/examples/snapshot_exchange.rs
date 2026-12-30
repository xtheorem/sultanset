//! Exchange snapshots with tools/snapshot_exchange.py, in either direction.
//! `write DIR` creates DIR and saves every case. `read DIR` checks a directory
//! written by either program on any platform. The expected members come from
//! integer arithmetic here, not from the files or from the library.
//! Keep the case names, members and rules in step with the Python program.
use num_bigint::BigUint;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    error::Error,
    fs,
    path::Path,
};
use sultanset::{
    AdaptiveSet, Count, Domain, MutableSet, Rule, Set,
    snapshot::{self, InventoryView, Limits, SnapshotError},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
type Keys = BTreeSet<BigUint>;

enum Members {
    Listed(Keys),
    // A predicate, its exact count before edits, and the keys that differ.
    Ruled(fn(&BigUint) -> bool, BigUint, Keys),
}

enum Built {
    Finite(AdaptiveSet),
    General(Set),
}

struct Case {
    domain: Domain,
    members: Members,
    built: Built,
}

fn pow(bit: usize) -> BigUint {
    BigUint::from(1u8) << bit
}

fn int(value: u32) -> BigUint {
    value.into()
}

fn number(count: &Count) -> BigUint {
    BigUint::from_bytes_be(&count.to_be_bytes())
}

fn domain(width: usize, length: &BigUint) -> Result<Domain> {
    let full = Domain::new(width)?;
    let length = Count::from_be_bytes(full, &length.to_bytes_be())?;
    Ok(Domain::with_len(width, length)?)
}

fn key(d: Domain, value: &BigUint) -> Vec<u8> {
    let mut out = vec![0; d.byte_len()];
    if *value != BigUint::ZERO {
        let bytes = value.to_bytes_be();
        out[d.byte_len() - bytes.len()..].copy_from_slice(&bytes);
    }
    out
}

fn odd(k: &BigUint) -> bool {
    k.count_ones() % 2 == 1
}
fn top(k: &BigUint) -> bool {
    k.bit(1023)
}
fn equal(k: &BigUint) -> bool {
    (k >> 512u32) == (k & (pow(512) - 1u8))
}

fn check(ok: bool, message: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(message.into()) }
}

// Apply point edits, each of which must change membership.
fn edit(mut set: Set, rule: fn(&BigUint) -> bool, flips: &Keys) -> Result<Set> {
    for k in flips {
        let bytes = key(set.domain(), k);
        let changed = if rule(k) {
            set.remove(&bytes)?
        } else {
            set.insert(&bytes)?
        };
        check(changed, "an edit left membership unchanged")?;
    }
    Ok(set)
}

fn cases() -> Result<BTreeMap<String, Case>> {
    let mut out = BTreeMap::new();
    let half = pow(1023);
    let last = pow(1024) - 1u8;
    let clipped = &half + 2u8;

    let mut finite = |name: String, d: Domain, keys: Keys| -> Result<()> {
        let set = AdaptiveSet::from_keys(d, keys.iter().map(|k| key(d, k)))?;
        let case = Case {
            domain: d,
            members: Members::Listed(keys),
            built: Built::Finite(set),
        };
        check(out.insert(name, case).is_none(), "duplicate case")
    };
    // Both ends and the high bit, around byte and machine word boundaries.
    for w in [1, 7, 8, 9, 63, 64, 65, 127, 128, 129, 1023, 1024] {
        let high = pow(w - 1);
        let end = pow(w) - 1u8;
        let keys = [
            int(0),
            int(1),
            &high - 1u8,
            high.clone(),
            &end - 1u8,
            end.clone(),
        ];
        finite(format!("edges-{w:04}"), Domain::new(w)?, keys.into())?;
    }
    let bits = (0..1024).flat_map(|i| [pow(i) - 1u8, pow(i), &last - pow(i)]);
    finite("every-bit-1024".into(), Domain::new(1024)?, bits.collect())?;
    let stock = (0u32..4096).filter(|k| k % 7 != 3).map(int).collect();
    finite("stock-1024".into(), domain(1024, &int(4097))?, stock)?;
    let ends = [int(0), pow(64), half.clone(), &half + 1u8].into();
    finite("clipped-1024".into(), domain(1024, &clipped)?, ends)?;
    finite("empty-0065".into(), Domain::new(65)?, Keys::new())?;
    finite(
        "empty-domain-0064".into(),
        domain(64, &int(0))?,
        Keys::new(),
    )?;

    // Insert a high cluster, then delete part of it and add both ends.
    let d = Domain::new(1024)?;
    let mut live = MutableSet::new(d);
    for i in 0u32..3000 {
        live.insert(&key(d, &(pow(960) + i)))?;
    }
    for i in (0u32..3000).step_by(3) {
        check(live.remove(&key(d, &(pow(960) + i)))?, "missing deletion")?;
    }
    live.insert(&key(d, &int(0)))?;
    live.insert(&key(d, &last))?;
    let mut keys: Keys = (0u32..3000)
        .filter(|i| i % 3 != 0)
        .map(|i| pow(960) + i)
        .collect();
    keys.extend([int(0), last.clone()]);
    out.insert(
        "edited-list-1024".into(),
        Case {
            domain: d,
            members: Members::Listed(keys),
            built: Built::General(live.to_packed(usize::MAX)?),
        },
    );

    let mut ruled = |name: &str,
                     base: Set,
                     rule: fn(&BigUint) -> bool,
                     count: BigUint,
                     flips: &[BigUint]|
     -> Result<()> {
        let flips: Keys = flips.iter().cloned().collect();
        let case = Case {
            domain: base.domain(),
            built: Built::General(edit(base, rule, &flips)?),
            members: Members::Ruled(rule, count, flips),
        };
        check(out.insert(name.into(), case).is_none(), "duplicate case")
    };
    let short = domain(1024, &clipped)?;
    let parity = Set::rule(d, Rule::OddParity)?;
    let high = Set::rule(d, Rule::Bit(0))?;
    let halves = Set::rule(d, Rule::EqualHalves)?;
    let edges = [
        int(0),
        int(1),
        pow(64),
        half.clone(),
        &half + 1u8,
        last.clone(),
    ];
    ruled("parity-1024", parity.clone(), odd, half.clone(), &edges)?;
    ruled(
        "even-parity-1024",
        parity.complement(),
        |k| !odd(k),
        half.clone(),
        &edges,
    )?;
    ruled(
        "high-bit-1024",
        high.clone(),
        top,
        half.clone(),
        &[int(0), &half - 1u8, half.clone(), last.clone()],
    )?;
    ruled(
        "low-bit-0129",
        Set::rule(Domain::new(129)?, Rule::Bit(128))?,
        |k| k.bit(0),
        pow(128),
        &[int(0), int(1), pow(128), pow(128) + 1u8],
    )?;
    ruled(
        "halves-1024",
        halves.clone(),
        equal,
        pow(512),
        &[int(0), int(1), half.clone(), &half + pow(511), last.clone()],
    )?;
    ruled(
        "full-clipped-1024",
        Set::rule(short, Rule::Full)?,
        |_| true,
        clipped.clone(),
        &[int(0), pow(64), &half + 1u8],
    )?;
    ruled(
        "parity-clipped-1024",
        Set::rule(short, Rule::OddParity)?,
        odd,
        pow(1022) + 1u8,
        &[int(0), half.clone(), &half + 1u8],
    )?;
    // The complement of an explicit list. No rule is stored.
    ruled(
        "list-complement-1024",
        Set::from_sorted_bytes(d, Vec::new())?.complement(),
        |_| true,
        pow(1024),
        &edges,
    )?;
    // Stored graphs, first in natural and then in paired bit order.
    ruled(
        "parity-and-high-1024",
        parity.intersection(&high)?,
        |k| odd(k) && top(k),
        pow(1022),
        &[int(0), half.clone(), last.clone()],
    )?;
    ruled(
        "halves-minus-high-1024",
        halves.difference(&high)?,
        |k| equal(k) && !top(k),
        pow(511),
        &[int(0), int(1), half.clone(), last.clone()],
    )?;
    // Undone edits must leave nothing behind in the file.
    let mut undone = Set::rule(Domain::new(64)?, Rule::OddParity)?;
    for k in [0, 1, 1 << 63, u64::MAX] {
        let present = undone.contains_u64(k)?;
        undone.assign_u64(k, !present)?;
        undone.assign_u64(k, present)?;
    }
    ruled("undone-edits-0064", undone, odd, pow(63), &[])?;
    Ok(out)
}

impl Members {
    fn contains(&self, k: &BigUint) -> bool {
        match self {
            Self::Listed(keys) => keys.contains(k),
            Self::Ruled(rule, _, flips) => rule(k) != flips.contains(k),
        }
    }

    fn count(&self) -> BigUint {
        match self {
            Self::Listed(keys) => keys.len().into(),
            Self::Ruled(rule, count, flips) => {
                let removed = flips.iter().filter(|k| rule(k)).count();
                count + (flips.len() - removed) - removed
            }
        }
    }
}

// Zero, the end of the domain, both sides of every bit, and nearby edits.
fn probes(case: &Case) -> Keys {
    let length = number(&case.domain.length());
    let last = pow(case.domain.width()) - 1u8;
    let mut keys: Keys = (0..case.domain.width())
        .flat_map(|i| [pow(i) - 1u8, pow(i), pow(i) + 1u8, &last - pow(i)])
        .collect();
    let near = match &case.members {
        Members::Listed(keys) => keys,
        Members::Ruled(_, _, flips) => flips,
    };
    for k in near.iter().chain([&length]) {
        keys.extend([k.clone(), k + 1u8]);
        if *k != BigUint::ZERO {
            keys.insert(k - 1u8);
        }
    }
    keys.retain(|k| *k < length);
    keys
}

fn verify(path: &Path, case: &Case) -> Result<()> {
    let limits = Limits::default();
    let d = case.domain;
    let set = snapshot::load(path, limits)?;
    let bytes = fs::read(path)?;
    check(set.domain() == d, "wrong width or length")?;
    check(
        number(set.cardinality()) == case.members.count(),
        "wrong cardinality",
    )?;
    let view = InventoryView::new(&bytes, limits);
    let probes = probes(case);
    match &case.members {
        Members::Listed(keys) => {
            let expected = keys.iter().map(|k| key(d, k));
            check(set.members(d.all())?.eq(expected), "wrong members")?;
            let view = view?;
            check(
                view.domain() == d && view.len() == keys.len(),
                "wrong inventory view",
            )?;
            // The view scans from the start. Sample its queries.
            for k in probes.iter().step_by(probes.len() / 64 + 1) {
                check(
                    view.contains_bytes(&key(d, k))? == keys.contains(k),
                    "wrong inventory view",
                )?;
            }
        }
        Members::Ruled(..) => {
            check(
                matches!(view, Err(SnapshotError::Invalid)),
                "a rule opened as a finite inventory",
            )?;
            // Compare complete windows at both ends and across wide bit boundaries.
            let length = number(&d.length());
            let span = BigUint::from(16u8);
            let mut starts: Keys = [int(0), &length - &span].into();
            for bit in [8, 64, 128, 512, 1023] {
                starts.insert(pow(bit) - 8u8);
            }
            starts.retain(|s| s + &span <= length);
            for start in starts {
                let end = &start + &span;
                let bound = |v: &BigUint| Count::from_be_bytes(d, &v.to_bytes_be());
                let actual = set.members(bound(&start)?..bound(&end)?)?;
                let expected = (0u8..16)
                    .map(|i| &start + i)
                    .filter(|k| case.members.contains(k))
                    .map(|k| key(d, &k));
                check(actual.eq(expected), "wrong members in a window")?;
            }
        }
    }
    for k in &probes {
        check(
            set.contains_bytes(&key(d, k))? == case.members.contains(k),
            &format!("wrong membership at {k:#x}"),
        )?;
    }
    // Independent construction and restoration must both yield these bytes.
    let built = match &case.built {
        Built::Finite(s) => snapshot::encode_adaptive(s, limits)?,
        Built::General(s) => snapshot::encode(s, limits)?,
    };
    check(built == bytes, "bytes differ from a local writer")?;
    check(
        snapshot::encode(&set, limits)? == bytes,
        "bytes change after restoration",
    )
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [action, dir] = args.as_slice() else {
        return Err("expected write DIR or read DIR".into());
    };
    let dir = Path::new(dir);
    let file = |name: &str| format!("{name}.ssnp");
    match action.to_str() {
        Some("write") => {
            if let Some(parent) = dir.parent() {
                fs::create_dir_all(parent)?;
            }
            // Refuse an existing directory so that no stale file survives.
            fs::create_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let cases = cases()?;
            for (name, case) in &cases {
                let path = dir.join(file(name));
                match &case.built {
                    Built::Finite(s) => snapshot::save_adaptive_new(s, path, Limits::default())?,
                    Built::General(s) => snapshot::save_new(s, path, Limits::default())?,
                }
            }
            println!("Rust wrote {} snapshots", cases.len());
        }
        Some("read") => {
            let mut found = BTreeSet::new();
            for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
                found.insert(entry?.file_name().to_string_lossy().into_owned());
            }
            let cases = cases()?;
            let expected: BTreeSet<_> = cases.keys().map(|name| file(name)).collect();
            if found != expected {
                let differ: Vec<_> = found.symmetric_difference(&expected).collect();
                return Err(format!("missing or unexpected files: {differ:?}").into());
            }
            for (name, case) in &cases {
                let path = dir.join(file(name));
                verify(&path, case).map_err(|e| format!("{}: {e}", path.display()))?;
            }
            println!("Rust read {} snapshots", cases.len());
        }
        _ => return Err("expected write DIR or read DIR".into()),
    }
    Ok(())
}

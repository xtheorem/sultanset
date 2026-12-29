//! Choose rare bits by the exact keys they lose, not only by how many.
//!
//! Call the keys that deviate on a bit its support. With full-width
//! exceptions, the keys lost by any mask are a union of supports. Fixing
//! every other bit whose support lies inside that union loses nothing more
//! and never raises the price. So the cheapest way to fix some of the rare
//! bits at their usual values is one of these closed unions.
//!
//! Many bits may share few supports. Keep each distinct pattern of deviating
//! bits once with its number of keys, which makes every loss exact without
//! storing rows. Too many patterns or supports leave the proposal unchanged.
use super::super::reserve;
use super::{Groups, Mask, Proposal, Rare, WORDS, Words, load};
use std::slice::ChunksExact;

/// Distinct patterns, and distinct supports, that the search accepts.
/// Unrelated deviations pass this soon, which ends the extra scan.
const LIMIT: usize = 256;
/// Supports that may be compared while pricing. Pricing one union compares
/// all of them, so ten supports always finish: 1,023 * 10 < 2^14.
const WORK: usize = 1 << 14;

/// A set of patterns.
type Rows = [u64; LIMIT / 64];

struct Support {
    rows: Rows,
    /// Keys in these patterns.
    lost: usize,
    /// Bits that deviate on exactly these keys.
    bits: Words,
}

fn minus(a: &Rows, b: &Rows) -> Rows {
    std::array::from_fn(|i| a[i] & !b[i])
}

fn keys_in(rows: &Rows, patterns: &[(Words, usize)]) -> usize {
    let mut total = 0;
    for (i, &word) in rows.iter().enumerate() {
        let mut word = word;
        while word != 0 {
            total += patterns[64 * i + word.trailing_zeros() as usize].1;
            word &= word - 1;
        }
    }
    total
}

/// Count each distinct pattern of deviations on the `fixable` bits. Return
/// `None` past the limit or if the small table cannot be allocated.
fn patterns(
    rare: &Rare,
    fixable: &Words,
    keys: ChunksExact<'_, u8>,
) -> Option<Vec<(Words, usize)>> {
    let mut out: Vec<(Words, usize)> = reserve(keys.len().min(LIMIT)).ok()?;
    let mut recent = 0;
    for key in keys {
        let mut odd = [0; WORDS];
        let mut any = 0;
        for i in rare.active.clone() {
            odd[i] = (load(key, i) ^ rare.usual[i]) & fixable[i];
            any |= odd[i];
        }
        if any == 0 {
            continue;
        }
        // Sorted keys often repeat the previous pattern.
        if out.get(recent).is_none_or(|(bits, _)| *bits != odd) {
            recent = match out.binary_search_by(|(bits, _)| bits.cmp(&odd)) {
                Ok(i) => i,
                Err(_) if out.len() == LIMIT => return None,
                Err(i) => {
                    out.insert(i, (odd, 0));
                    i
                }
            };
        }
        out[recent].1 += 1;
    }
    Some(out)
}

/// Group the bits by support, rarest first. Leave out supports with more
/// than `most` keys, which no affordable mask can lose.
fn supports(fixable: &Words, patterns: &[(Words, usize)], most: usize) -> Option<Vec<Support>> {
    // Number the fixable bits, then visit only those that deviate.
    let mut first = [0; WORDS];
    let mut total = 0;
    for (first, word) in first.iter_mut().zip(fixable) {
        *first = total;
        total += word.count_ones() as usize;
    }
    let mut columns: Vec<(usize, Rows, usize)> = reserve(total).ok()?;
    for (i, &word) in fixable.iter().enumerate() {
        let mut word = word;
        while word != 0 {
            let bit = word.trailing_zeros() as usize;
            columns.push((0, [0; LIMIT / 64], 64 * i + bit));
            word &= word - 1;
        }
    }
    for (j, (odd, keys)) in patterns.iter().enumerate() {
        for (i, &word) in odd.iter().enumerate() {
            let mut word = word;
            while word != 0 {
                let below = (word & word.wrapping_neg()) - 1;
                let column = &mut columns[first[i] + (fixable[i] & below).count_ones() as usize];
                column.0 += keys;
                column.1[j / 64] |= 1 << (j % 64);
                word &= word - 1;
            }
        }
    }
    columns.retain(|column| (1..=most).contains(&column.0));
    columns.sort_unstable();
    let distinct = columns.chunk_by(|a, b| a.1 == b.1).count();
    if distinct > LIMIT {
        return None;
    }
    let mut out = reserve(distinct).ok()?;
    for group in columns.chunk_by(|a, b| a.1 == b.1) {
        let mut bits = [0; WORDS];
        for &(_, _, bit) in group {
            bits[bit / 64] |= 1 << (bit % 64);
        }
        let (lost, rows, _) = group[0];
        out.push(Support { rows, lost, bits });
    }
    // Among equally rare supports, try the one that fixes most bits first.
    let fixes = |s: &Support| s.bits.iter().map(|w| w.count_ones()).sum::<u32>();
    out.sort_unstable_by_key(|s| (s.lost, std::cmp::Reverse(fixes(s)), s.rows));
    Some(out)
}

/// Improve the `previous` proposal, or find one if there is none. The masks
/// must come from the same keys as the groups.
///
/// Each layout keeps its own mask, starting from `previous`, so an import
/// that requires one of them cannot become larger. The search aims at the
/// cheaper layout. It keeps a better mask for the other when it meets one,
/// but does not look for it. A first proposal must beat the observed mask
/// and packed keys.
pub(super) fn improve(
    observed: &Mask,
    previous: Option<Mask>,
    rare: &Rare,
    groups: &Groups,
    keys: ChunksExact<'_, u8>,
    stride: usize,
) -> Option<Proposal> {
    search(observed, previous, rare, groups, keys, stride).0
}

/// Also return whether the search priced or excluded every union.
fn search(
    observed: &Mask,
    previous: Option<Mask>,
    rare: &Rare,
    groups: &Groups,
    keys: ChunksExact<'_, u8>,
    stride: usize,
) -> (Option<Proposal>, bool) {
    let n = keys.len();
    let both = |mask: Mask| Proposal {
        list: mask,
        dense: mask,
    };
    let mut best = previous.map(both);
    let Some(mut bar) = [Some(*observed), previous]
        .into_iter()
        .flatten()
        .filter_map(|mask| mask.cost(n, stride))
        .chain(n.checked_mul(stride))
        .min()
    else {
        return (best, false);
    };

    // Lower bound the price before exceptions: the fewest varying bits, and
    // no more than half of the keys missing from a list.
    let mut fixable = [0; WORDS];
    for group in &groups.bits {
        fixable.iter_mut().zip(group).for_each(|(a, b)| *a |= b);
    }
    let mut least = *observed;
    least.fix(&fixable, &rare.usual);
    least.exceptions = n / 2;
    let Some(floor) = least.cost(n, stride).map(|cost| cost - n / 2 * stride) else {
        return (best, false);
    };
    // The most keys that a cheaper mask can lose.
    let most = (bar.saturating_sub(floor.saturating_add(1)) / stride).min(n / 2);
    fixable = [0; WORDS];
    for (j, group) in groups.bits.iter().enumerate() {
        if most >> j != 0 {
            fixable.iter_mut().zip(group).for_each(|(a, b)| *a |= b);
        }
    }
    // The groups already tried a single bit alone.
    if fixable.iter().map(|word| word.count_ones()).sum::<u32>() < 2 {
        return (best, true);
    }
    let Some(patterns) = patterns(rare, &fixable, keys) else {
        return (best, false);
    };
    let Some(supports) = supports(&fixable, &patterns, most) else {
        return (best, false);
    };

    // Depth first. The first descent adds supports from rarest to most
    // common, which gives a good price to exclude the rest with. Every union
    // is reached by adding its own supports in this order.
    let Ok(mut path) = reserve(supports.len() + 1) else {
        return (best, false);
    };
    let mut work = WORK;
    path.push((0, [0; LIMIT / 64], 0));
    while let Some((next, rows, lost)) = path.last_mut() {
        let Some(support) = supports.get(*next) else {
            path.pop();
            continue;
        };
        *next += 1;
        let more = minus(&support.rows, rows);
        if more == [0; LIMIT / 64] {
            continue;
        }
        let lost = *lost + keys_in(&more, &patterns);
        // Larger unions only lose more. At most half of an existing buffer is
        // lost, so the product fits. Saturation only ever excludes a mask.
        if lost > n / 2 || floor.saturating_add(lost * stride) >= bar {
            continue;
        }
        let Some(rest) = work.checked_sub(supports.len()) else {
            return (best, false);
        };
        work = rest;
        let rows: Rows = std::array::from_fn(|i| rows[i] | more[i]);
        let mut mask = *observed;
        for inside in supports
            .iter()
            .filter(|s| minus(&s.rows, &rows) == [0; LIMIT / 64])
        {
            mask.fix(&inside.bits, &rare.usual);
        }
        mask.exceptions = lost;
        let cost = mask.cost(n, stride).filter(|&cost| cost < bar);
        if let Some(best) = &mut best {
            best.consider(mask, n, stride);
        } else if cost.is_some() {
            best = Some(both(mask));
        }
        bar = cost.unwrap_or(bar);
        let next = *next;
        path.push((next, rows, lost));
    }
    (best, true)
}

#[cfg(test)]
mod tests;

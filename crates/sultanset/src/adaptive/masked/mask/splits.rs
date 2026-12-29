//! Fix bits that change together even when they change often.
//!
//! Two inventories in one list differ on the same keys at every bit that
//! tells their prefixes apart. Those bits can deviate in up to half of the
//! keys, so the rare-bit search never looks at them. Fixing all of them at
//! the larger side's value loses the smaller side once, however many bits
//! there are.
//!
//! Call such a set of bits a class. Classes are found on the sample alone.
//! The sample is transposed, so each bit has one column that marks the
//! sampled keys where it differs from the first one. Bits with equal columns
//! agree or disagree on the same keys and form a class, wherever they are in
//! the key. Unions of classes are priced on the sample first, charging half
//! of the keys they seem to lose. Classes in a union that could beat the
//! current best price earn one pass over all keys, which counts every
//! combination of class deviations exactly. Every union is then priced on
//! top of the observed mask and of each mask already proposed, with and
//! without all rare bits fixed as well.
//!
//! All limits are constants. The sample decides which masks are tried, never
//! which keys a mask covers.
use super::{Mask, Proposal, Rare, SAMPLE, Step, WORDS, Words, load, sample, words};
use std::slice::ChunksExact;

/// Classes priced together. All of their unions are priced, on the sample
/// and again with exact counts.
const CLASSES: usize = 8;
/// One more set for the exact pass: every rare bit at its usual value.
const SETS: usize = CLASSES + 1;
/// Bits followed from the most significant down when there are more classes
/// than fit together. See [`leading`].
const PIVOTS: usize = 32;
/// Counters that discard bits without enough companions before sorting.
const BUCKETS: usize = 1024;
/// Sampled keys read before the first discard, a power of two up to 32.
const EARLY: usize = 16;

const _: () = assert!(SAMPLE == u128::BITS as usize);

/// Bits with one deviation pattern in the sample.
#[derive(Clone)]
struct Class {
    bits: Words,
    /// The value on the larger side of the sample, zero outside `bits`.
    usual: Words,
    /// Sampled keys on the smaller side, by position in the sample.
    flips: u128,
}

fn size(bits: &Words) -> u32 {
    bits.iter().map(|word| word.count_ones()).sum()
}

/// The set bits of `bits`, lowest first.
fn positions(bits: &Words) -> impl Iterator<Item = usize> {
    bits.iter().enumerate().flat_map(|(i, &word)| {
        std::iter::successors(Some(word), |word| Some(word & word.wrapping_sub(1)))
            .take_while(|&word| word != 0)
            .map(move |word| 64 * i + word.trailing_zeros() as usize)
    })
}

/// Swap rows and columns of a bit matrix, after Hacker's Delight, section 7-3.
/// With 2^k rows, do so in each block of 2^k columns.
fn transpose(rows: &mut [u64]) {
    let mut half = rows.len() / 2;
    while half != 0 {
        // The lower half of each block of columns.
        let low = u64::MAX / ((1 << half) + 1);
        for block in rows.chunks_exact_mut(2 * half) {
            let (upper, lower) = block.split_at_mut(half);
            for (a, b) in upper.iter_mut().zip(lower) {
                let swap = (*a >> half ^ *b) & low;
                *a ^= swap << half;
                *b ^= swap;
            }
        }
        half /= 2;
    }
}

/// Read one half of the sample into the columns of the wanted key words.
fn fill(
    columns: &mut [u128; 64 * WORDS],
    part: usize,
    keys: &[&[u8]],
    first: &Words,
    wanted: impl Fn(usize) -> bool,
) {
    for (i, columns) in columns.as_chunks_mut::<64>().0.iter_mut().enumerate() {
        if !wanted(i) {
            continue;
        }
        let mut rows = [0; 64];
        for (row, key) in rows.iter_mut().zip(keys) {
            *row = load(key, i) ^ first[i];
        }
        transpose(&mut rows);
        for (column, row) in columns.iter_mut().zip(rows) {
            *column |= u128::from(row) << (64 * part);
        }
    }
}

/// Drop bits that have fewer than `least` equal columns, and maybe others.
fn keep(columns: &[u128; 64 * WORDS], order: &mut [u16], len: &mut usize, least: u32) {
    let bucket = |bit: u16| {
        let column = columns[usize::from(bit)];
        let folded = column as u64 ^ ((column >> 64) as u64).rotate_left(29);
        (folded.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - BUCKETS.ilog2())) as usize
    };
    let mut buckets = [0u16; BUCKETS];
    for &bit in &order[..*len] {
        buckets[bucket(bit)] += 1;
    }
    let mut left = 0;
    for at in 0..*len {
        let bit = order[at];
        order[left] = bit;
        left += usize::from(u32::from(buckets[bucket(bit)]) >= least);
    }
    *len = left;
}

/// Group the bits of `open` by their columns in the sample. Return batches
/// of at most `CLASSES` classes with at least `least` bits each.
///
/// Up to `CLASSES` classes form one batch. Of a larger number, the first
/// batch holds those that [`leading`] finds and the second those with the
/// best price on the sample. The second is empty when it would add nothing.
#[inline(never)]
fn classes(open: &Words, keys: &ChunksExact<'_, u8>, stride: usize, least: u32) -> [Vec<Class>; 2] {
    let mut sampled: [&[u8]; SAMPLE] = [&[]; SAMPLE];
    let mut total = 0;
    for (slot, key) in sampled.iter_mut().zip(sample(keys)) {
        *slot = key;
        total += 1;
    }
    let sampled = &sampled[..total];
    let first = words(sampled[0]);

    // Bit t of a column tells whether sampled key t differs from the first.
    // Equal columns share a bucket. Keep only bits in buckets that are full
    // enough, first by a few keys and then after each half of the sample. Few
    // or none are left when the bits are unrelated.
    let mut order = [0u16; 64 * WORDS];
    let mut crowded = 0;
    positions(open).for_each(|bit| {
        order[crowded] = bit as u16;
        crowded += 1;
    });
    let mut columns = [0u128; 64 * WORDS];
    for (i, columns) in columns.as_chunks_mut::<64>().0.iter_mut().enumerate() {
        if open[i] != 0 {
            let mut rows = [0; EARLY];
            for (row, key) in rows.iter_mut().zip(sampled) {
                *row = load(key, i) ^ first[i];
            }
            transpose(&mut rows);
            for (bit, column) in columns.iter_mut().enumerate() {
                let block = rows[bit % EARLY] >> (bit / EARLY * EARLY);
                *column = u128::from(block & u64::MAX >> (64 - EARLY));
            }
        }
    }
    keep(&columns, &mut order, &mut crowded, least);
    for (part, keys) in sampled.chunks(64).enumerate() {
        if crowded == 0 {
            return [Vec::new(), Vec::new()];
        }
        let mut active = [false; WORDS];
        for &bit in &order[..crowded] {
            active[usize::from(bit) / 64] = true;
        }
        fill(&mut columns, part, keys, &first, |i| active[i]);
        keep(&columns, &mut order, &mut crowded, least);
    }
    let order = &mut order[..crowded];
    order.sort_unstable_by_key(|&bit| columns[usize::from(bit)]);
    let groups = || {
        order
            .chunk_by(|&a, &b| columns[usize::from(a)] == columns[usize::from(b)])
            .filter(|group| group.len() as u32 >= least)
    };

    let everyone = u128::MAX >> (SAMPLE - total);
    let flips = |column: u128| {
        // The first sampled key is on the smaller side when most keys flip.
        let invert = 2 * column.count_ones() as usize > total;
        (if invert { !column & everyone } else { column }, invert)
    };
    let class = |group: &[u16]| {
        let mut bits = [0; WORDS];
        for &bit in group {
            bits[usize::from(bit) / 64] |= 1 << (bit % 64);
        }
        let (flips, invert) = flips(columns[usize::from(group[0])]);
        let usual = std::array::from_fn(|i| bits[i] & if invert { !first[i] } else { first[i] });
        Class { bits, usual, flips }
    };
    let count = groups().count();
    if count <= CLASSES {
        let mut out: Vec<_> = groups().map(class).collect();
        // From the most significant down. This only settles ties.
        out.sort_unstable_by_key(|class| std::cmp::Reverse(positions(&class.bits).last()));
        return [out, Vec::new()];
    }

    // Sampled list bytes saved on the larger side, less the keys lost, in
    // bits. Fixed costs are the same for each class.
    let gain = |group: &[u16]| {
        let lost = flips(columns[usize::from(group[0])]).0.count_ones() as i64;
        (total as i64 - lost) * group.len() as i64 - lost * 8 * stride as i64
    };
    let mut held: [Option<(i64, &[u16])>; CLASSES] = [None; CLASSES];
    for group in groups() {
        let mut next = Some((gain(group), group));
        for slot in &mut held {
            if slot.is_none_or(|old| next.is_some_and(|next| next.0 > old.0)) {
                std::mem::swap(slot, &mut next);
            }
        }
    }
    // Bits discarded above may lack the second half of their column.
    let mut whole = [0; 64 * WORDS];
    for (part, keys) in sampled.chunks(64).enumerate() {
        fill(&mut whole, part, keys, &first, |i| open[i] != 0);
    }
    let lead: Vec<_> = leading(open, &whole, least)
        .into_iter()
        .map(|column| groups().find(|group| columns[usize::from(group[0])] == column))
        .map_while(|group| group.map(class))
        .collect();
    let mut gains: Vec<_> = held.iter().flatten().map(|held| class(held.1)).collect();
    if gains
        .iter()
        .all(|a| lead.iter().any(|b| a.flips == b.flips))
    {
        gains.clear();
    }
    [lead, gains]
}

/// The columns of the classes that the M17 search kept, so that an input
/// with many classes gets no larger offer than it did.
///
/// Take the most significant bit left and follow the bits that agree with it
/// through the sample. When fewer than `least` still agree, set all aside
/// that agreed until then. Stop after `PIVOTS` bits. Prefer larger classes.
fn leading(open: &Words, columns: &[u128; 64 * WORDS], least: u32) -> Vec<u128> {
    let mut open = *open;
    let mut out: Vec<(u32, u128)> = Vec::with_capacity(CLASSES);
    for _ in 0..PIVOTS {
        let Some(pivot) = positions(&open).last() else {
            break;
        };
        // How many bits first disagree with the pivot at each sampled key.
        let agrees = |bit: usize| (columns[bit] ^ columns[pivot]).trailing_zeros() as usize;
        let mut ends = [0u32; SAMPLE + 1];
        positions(&open).for_each(|bit| ends[agrees(bit)] += 1);
        let mut left = 0;
        let Some(end) = (0..=SAMPLE).rev().find(|&end| {
            left += ends[end];
            left >= least
        }) else {
            break;
        };
        let mut rest = open;
        for bit in positions(&open) {
            if agrees(bit) > end.min(SAMPLE - 1) {
                rest[bit / 64] &= !(1 << (bit % 64));
            }
        }
        open = rest;
        if end < SAMPLE {
            continue;
        }
        let class = (ends[SAMPLE], columns[pivot]);
        if out.len() < CLASSES {
            out.push(class);
        } else if let Some(slot) = out.iter_mut().min_by_key(|class| class.0)
            && slot.0 < class.0
        {
            *slot = class;
        }
    }
    out.into_iter().map(|class| class.1).collect()
}

/// Improve the `previous` proposal, or find one if there is none. No class
/// contains a rare bit, which the earlier search owns.
///
/// Each layout keeps the cheapest mask for itself and is replaced only by a
/// strictly cheaper one, so neither offer becomes larger. A first proposal
/// must beat the observed mask and packed keys.
pub(super) fn improve(
    observed: &Mask,
    previous: Option<Proposal>,
    rare: Option<&Rare>,
    keys: ChunksExact<'_, u8>,
    stride: usize,
) -> Option<Proposal> {
    let n = keys.len();
    let Some(bar) = observed
        .cost(n, stride)
        .into_iter()
        .chain(n.checked_mul(stride))
        .min()
    else {
        return previous;
    };
    let earlier = previous.map(|p| [p.list, p.dense]);
    let starts = || std::iter::once(*observed).chain(earlier.into_iter().flatten());
    // The price to beat in the better layout.
    let best = starts()
        .skip(1)
        .filter_map(|mask| mask.cost(n, stride))
        .chain([bar])
        .min()
        .unwrap_or(bar);

    // The fewest bits that could pay for themselves: every rare bit fixed
    // for nothing, as few steps as the rest allows, and half of the smallest
    // loss a frequently changing bit can have. Unrelated keys stop here,
    // before the sample is read again.
    let sampled = n.min(SAMPLE);
    let skip = rare.map_or([0; WORDS], |rare| rare.bits);
    let open = (observed.variables() as u32).saturating_sub(size(&skip));
    let fewest = sampled.div_ceil(4) + 1;
    let charge = if n > SAMPLE {
        fewest * (n / SAMPLE) / 2
    } else {
        fewest
    };
    let pays = |fixed: u32| {
        let free = (open - fixed) as usize;
        let head = stride + free.div_ceil(64) * size_of::<Step>() + charge * stride;
        let list = (n - charge) * free.div_ceil(8);
        let bitmap = 1usize
            .checked_shl(free as u32)
            .map_or(list, |bits| bits.div_ceil(8));
        head + list.min(bitmap) < best
    };
    if charge > n / 2 || open == 0 || !pays(open) {
        return previous;
    }
    let (mut least, mut enough) = (1, open);
    while least < enough {
        let middle = least + (enough - least) / 2;
        if pays(middle) {
            enough = middle;
        } else {
            least = middle + 1;
        }
    }
    // A union of fewer bits cannot pay, so one of its classes has at least
    // this share of them. Smaller classes are not looked for, and neither is
    // a bit on its own, which would read the whole sample for every pivot.
    let least = least.div_ceil(CLASSES as u32).max(2);
    let open = std::array::from_fn(|i| observed.varying()[i] & !skip[i]);
    let mut held = previous;
    for batch in classes(&open, &keys, stride, least) {
        if !batch.is_empty() {
            held = price(observed, held, rare, batch, bar, keys.clone(), stride);
        }
    }
    held
}

/// Price every union of the classes in `kept` and improve `previous`. A
/// first proposal must cost less than `bar`.
#[inline(never)]
fn price(
    observed: &Mask,
    previous: Option<Proposal>,
    rare: Option<&Rare>,
    mut kept: Vec<Class>,
    bar: usize,
    keys: ChunksExact<'_, u8>,
    stride: usize,
) -> Option<Proposal> {
    let n = keys.len();
    let sampled = n.min(SAMPLE);
    let earlier = previous.map(|p| [p.list, p.dense]);
    let starts = || std::iter::once(*observed).chain(earlier.into_iter().flatten());
    // The price to beat in the better layout.
    let best = starts()
        .skip(1)
        .filter_map(|mask| mask.cost(n, stride))
        .chain([bar])
        .min()
        .unwrap_or(bar);
    // Price every union on the sample. Charge half of the keys it predicts
    // and none for the rare bits, so that only clear failures stop here.
    let most = if n > SAMPLE {
        sampled / 2 + sampled / 16
    } else {
        n / 2
    };
    let mut seen = [0u128; 1 << CLASSES];
    let mut needed = 0usize;
    for union in 1usize..1 << kept.len() {
        seen[union] = seen[union & (union - 1)] | kept[union.trailing_zeros() as usize].flips;
        let lost = seen[union].count_ones() as usize;
        if lost > most {
            continue;
        }
        let charge = if n > SAMPLE {
            lost * (n / SAMPLE) / 2
        } else {
            lost
        };
        let pays = starts().any(|mut mask| {
            for (j, class) in kept.iter().enumerate() {
                if union >> j & 1 == 1 {
                    mask.fix(&class.bits, &class.usual);
                }
            }
            if let Some(rare) = rare {
                mask.fix(&rare.bits, &rare.usual);
            }
            mask.exceptions = mask.exceptions.max(charge);
            mask.cost(n, stride).is_some_and(|cost| cost < best)
        });
        if pays {
            needed |= union;
        }
    }
    let mut index = 0;
    kept.retain(|_| {
        index += 1;
        needed >> (index - 1) & 1 == 1
    });
    if kept.is_empty() {
        return previous;
    }
    if let Some(rare) = rare {
        kept.push(Class {
            bits: rare.bits,
            usual: std::array::from_fn(|i| rare.bits[i] & rare.usual[i]),
            flips: 0,
        });
    }
    // Only these bits decide which sets a key deviates on and which earlier
    // masks leave it out. Other fixed bits are the same in every key.
    let mut watched = [0; WORDS];
    for class in &kept {
        watched
            .iter_mut()
            .zip(&class.bits)
            .for_each(|(a, b)| *a |= b);
    }
    for mask in earlier.iter().flatten() {
        for (i, word) in watched.iter_mut().enumerate() {
            *word |= observed.varying[i] & !mask.varying[i];
        }
    }
    let low = watched.iter().position(|&word| word != 0).unwrap_or(0);
    let high = watched.iter().rposition(|&word| word != 0).unwrap_or(0) + 1;
    let place = |seen: &Words| {
        let mut odd = 0;
        for (j, class) in kept.iter().enumerate() {
            let differs =
                (low..high).fold(0, |any, i| any | (seen[i] ^ class.usual[i]) & class.bits[i]);
            odd |= usize::from(differs != 0) << j;
        }
        let mut out = 0;
        for (j, mask) in earlier.iter().flatten().enumerate() {
            let differs = (low..high).fold(0, |any, i| {
                any | (seen[i] ^ mask.template[i]) & !mask.varying[i] & watched[i]
            });
            out |= usize::from(differs != 0) << j;
        }
        (out, odd)
    };

    // Count the keys for every combination of sets they deviate on, split
    // by which of the earlier masks already leave them out. Sorted keys often
    // repeat the watched bits of the key before.
    let mut tally = [[0usize; 1 << SETS]; 4];
    let mut seen = [0; WORDS];
    let mut at = place(&seen);
    for key in keys {
        let mut changed = 0;
        for i in low..high {
            let word = load(key, i) & watched[i];
            changed |= word ^ seen[i];
            seen[i] = word;
        }
        if changed != 0 {
            at = place(&seen);
        }
        tally[at.0][at.1] += 1;
    }

    let mut held = match previous {
        Some(p) => [Some(p.list), Some(p.dense)],
        None => [None, None],
    };
    // The observed mask leaves nothing out. The two earlier masks leave out
    // the keys flagged with their own bit.
    let all = (1usize << kept.len()) - 1;
    for (start, flag) in starts().zip([0, 1, 2]) {
        // Keys the start keeps, by the sets they deviate on, then summed
        // over subsets. A union keeps the keys that avoid all of its sets.
        let mut inside = [0usize; 1 << SETS];
        for (out, row) in tally.iter().enumerate() {
            if out & flag == 0 {
                inside.iter_mut().zip(row).for_each(|(a, b)| *a += b);
            }
        }
        for j in 0..kept.len() {
            for odd in 0..=all {
                if odd >> j & 1 == 1 {
                    inside[odd] += inside[odd ^ 1 << j];
                }
            }
        }
        for union in 1..=all {
            let lost = n - inside[all & !union];
            if lost > n / 2 {
                continue;
            }
            let mut mask = start;
            for (j, class) in kept.iter().enumerate() {
                if union >> j & 1 == 1 {
                    mask.fix(&class.bits, &class.usual);
                }
            }
            mask.exceptions = lost;
            for (held, dense) in held.iter_mut().zip([false, true]) {
                let Some(cost) = mask.bytes(n, stride, dense) else {
                    continue;
                };
                let limit = match held {
                    Some(old) => old.bytes(n, stride, dense),
                    None => Some(bar),
                };
                if limit.is_none_or(|old| cost < old) {
                    *held = Some(mask);
                }
            }
        }
    }
    match held {
        [Some(list), Some(dense)] => Some(Proposal { list, dense }),
        [Some(mask), None] | [None, Some(mask)] => Some(Proposal {
            list: mask,
            dense: mask,
        }),
        [None, None] => None,
    }
}

#[cfg(test)]
mod tests;

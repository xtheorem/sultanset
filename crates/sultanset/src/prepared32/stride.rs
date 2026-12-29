//! Exact intersections for verified, finite arithmetic progressions.
use super::{Data, Lows, Prepared32, high};

// On irregular data this typically stops after the first few gaps.
pub(super) fn gap_gcd(values: &[u32]) -> u32 {
    let mut gcd = 0;
    for pair in values.windows(2) {
        let mut delta = pair[1] - pair[0];
        if delta != gcd {
            while delta != 0 {
                (gcd, delta) = (delta, gcd % delta);
            }
            if gcd == 1 {
                break;
            }
        }
    }
    gcd
}

pub(super) fn count(a: &Prepared32, b: &Prepared32) -> usize {
    let step = a.gap_gcd;
    // Alignment of the first key and every gap proves containment even
    // if b has arbitrarily many holes. The converse requires completeness.
    if b.first >= a.first
        && b.last <= a.last
        && (step == 1
            || (b.gap_gcd.is_multiple_of(step) && (b.first - a.first).is_multiple_of(step)))
    {
        return b.len;
    }
    let start = a.first.max(b.first);
    let end = a.last.min(b.last);
    if let Data::Stride = b.data {
        let other = b.gap_gcd;
        if step == 1 && other == 1 {
            return (end - start) as usize + 1;
        }
        // Solve for the index in the progression beginning later.
        return if a.first >= b.first {
            common(step, other, start - b.first, end - start)
        } else {
            common(other, step, start - a.first, end - start)
        };
    }

    // Limit work for a short progression inside a much larger inventory.
    if a.len <= b.len / 64 {
        return (a.first..=a.last)
            .step_by(step as usize)
            .filter(|&v| b.contains(v))
            .count();
    }
    let matches = |key: u32| step == 1 || (key - a.first).is_multiple_of(step);
    match &b.data {
        Data::Flat(keys) => {
            let lo = keys.partition_point(|&k| k < start);
            let hi = keys.partition_point(|&k| k <= end);
            keys[lo..hi].iter().filter(|&&k| matches(k)).count()
        }
        Data::Blocks(blocks) => {
            let lo = blocks.partition_point(|b| b.high < high(start));
            let hi = blocks.partition_point(|b| b.high <= high(end));
            let mut hits = 0;
            for block in &blocks[lo..hi] {
                let base = u32::from(block.high) << 16;
                hits += match &block.data {
                    Lows::List(list) => {
                        let lo = list.partition_point(|&k| base + u32::from(k) < start);
                        let hi = list.partition_point(|&k| base + u32::from(k) <= end);
                        list[lo..hi]
                            .iter()
                            .filter(|&&k| matches(base + u32::from(k)))
                            .count()
                    }
                    Lows::Bits { start, words } => {
                        bitmap(a.first, a.last, step, base + *start as u32 * 64, words)
                    }
                };
            }
            hits
        }
        Data::Stride => unreachable!(),
    }
}

// Solve step*i + delta = 0 (mod other) and count solutions in [0, span/step].
// Extended Euclid gives x*step = gcd (mod other). Both steps fit in 31 bits
// because each validated progression has at least three distinct u32 keys.
// The coefficients and their products with a u32 difference fit in i64.
fn common(step: u32, other: u32, delta: u32, span: u32) -> usize {
    let (mut gcd, mut r) = (i64::from(step), i64::from(other));
    let (mut x, mut y) = (1, 0);
    while r != 0 {
        let q = gcd / r;
        (gcd, r) = (r, gcd - q * r);
        (x, y) = (y, x - q * y);
    }
    if i64::from(delta) % gcd != 0 {
        return 0;
    }
    let period = i64::from(other) / gcd;
    let first = (-x * (i64::from(delta) / gcd)).rem_euclid(period);
    let last = i64::from(span / step);
    if first > last {
        0
    } else {
        (1 + (last - first) / period) as usize
    }
}

fn bitmap(first: u32, last: u32, step: u32, base: u32, words: &[u64]) -> usize {
    let end = last.min(base + (words.len() * 64 - 1) as u32);
    // Round up in u64 so a miss past u32::MAX cannot wrap.
    let begin =
        u64::from(first) + u64::from(base.saturating_sub(first).div_ceil(step)) * u64::from(step);
    if begin > u64::from(end) {
        return 0;
    }
    let lo = (begin as u32 - base) as usize;
    let hi = (end - base) as usize;
    if step >= 64 {
        return (lo..=hi)
            .step_by(step as usize)
            .map(|k| (words[k / 64] >> (k % 64)) as usize & 1)
            .sum();
    }
    // A periodic mask moves by 64 mod step at each word boundary.
    let mut mask = 1u64;
    let mut shift = step;
    while shift < 64 {
        mask |= mask << shift;
        shift *= 2;
    }
    let advance = 64 % step;
    let mut offset = (lo % 64) as u32 % step;
    let mask = |i| mask << i;
    let initial = u64::MAX << (lo % 64);
    let final_mask = u64::MAX >> (63 - hi % 64);
    if lo / 64 == hi / 64 {
        return (words[lo / 64] & mask(offset) & initial & final_mask).count_ones() as usize;
    }
    let next = |i| (if i < advance { i + step } else { i }) - advance;
    let mut count = (words[lo / 64] & mask(offset) & initial).count_ones() as usize;
    for word in &words[lo / 64 + 1..hi / 64] {
        offset = next(offset);
        count += (word & mask(offset)).count_ones() as usize;
    }
    count + (words[hi / 64] & final_mask & mask(next(offset))).count_ones() as usize
}

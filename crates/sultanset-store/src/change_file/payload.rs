//! SDC3 payload primitives. The isolated experiment also exercises both
//! representations on the same input, independently of the wire threshold.
use std::io;

pub(super) type Words = [u64; 64];
pub(super) const MAP: usize = 512;

pub(super) fn population(old: &Words, new: &Words) -> usize {
    old.iter()
        .zip(new)
        .map(|(a, b)| (a ^ b).count_ones() as usize)
        .sum()
}

// Caller supplies exactly the space for the chosen payload.
pub(super) fn encode(old: &Words, new: &Words, maps: bool, out: &mut [u8]) {
    if maps {
        let (removed, added) = out.split_at_mut(MAP);
        for (i, (&a, &b)) in old.iter().zip(new).enumerate() {
            removed[i * 8..][..8].copy_from_slice(&(a & !b).to_le_bytes());
            added[i * 8..][..8].copy_from_slice(&(b & !a).to_le_bytes());
        }
    } else {
        let mut tags = out.as_chunks_mut::<2>().0.iter_mut();
        for (i, (&a, &b)) in old.iter().zip(new).enumerate() {
            let mut bits = a ^ b;
            while bits != 0 {
                let j = bits.trailing_zeros();
                let slot = i * 64 + j as usize;
                let tag = ((slot as u16) << 1) | ((b >> j) & 1) as u16;
                *tags.next().unwrap() = tag.to_be_bytes();
                bits &= bits - 1;
            }
        }
        debug_assert!(tags.next().is_none());
    }
}

fn pairs(data: &[u8]) -> impl Iterator<Item = (u64, u64)> + '_ {
    let (removed, added) = data.split_at(MAP);
    removed
        .as_chunks::<8>()
        .0
        .iter()
        .zip(added.as_chunks::<8>().0)
        .map(|(&a, &b)| (u64::from_le_bytes(a), u64::from_le_bytes(b)))
}

pub(super) struct Validated<'a> {
    data: &'a [u8],
    maps: bool,
    pub(super) max: usize,
}

pub(super) fn validate(data: &[u8], count: usize, maps: bool) -> Option<Validated<'_>> {
    if !(1..=4096).contains(&count) || data.len() != if maps { 2 * MAP } else { 2 * count } {
        return None;
    }
    let mut max = None;
    if maps {
        let mut total = 0;
        for (i, (a, b)) in pairs(data).enumerate() {
            if a & b != 0 {
                return None;
            }
            let bits = a | b;
            if bits != 0 {
                total += bits.count_ones() as usize;
                max = Some(64 * i + 63 - bits.leading_zeros() as usize);
            }
        }
        if total != count {
            return None;
        }
    } else {
        for &pair in data.as_chunks::<2>().0 {
            let slot = usize::from(u16::from_be_bytes(pair) >> 1);
            if slot >= 4096 || max.is_some_and(|prev| slot <= prev) {
                return None;
            }
            max = Some(slot);
        }
    }
    Some(Validated {
        data,
        maps,
        max: max?,
    })
}

impl Validated<'_> {
    pub(super) fn visit(
        &self,
        mut visit: impl FnMut(usize, bool) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.maps {
            for (i, (removed, added)) in pairs(self.data).enumerate() {
                let mut bits = removed | added;
                while bits != 0 {
                    let j = bits.trailing_zeros();
                    visit(64 * i + j as usize, (added >> j) & 1 != 0)?;
                    bits &= bits - 1;
                }
            }
        } else {
            for &pair in self.data.as_chunks::<2>().0 {
                let tag = u16::from_be_bytes(pair);
                visit(usize::from(tag >> 1), tag & 1 != 0)?;
            }
        }
        Ok(())
    }
}

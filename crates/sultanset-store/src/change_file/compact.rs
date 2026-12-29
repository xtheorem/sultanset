//! SDC3 through SDC5 group changes by aligned prefix. SDC5 replaces
//! separate population fields with a tagged key or count-bearing prefix.
use super::{
    Change, Format, Output, ScanError, Store, invalid,
    payload::{self, MAP, Words},
};
use crate::{block, intersection::Pair};
use std::io::{self, Read};
use sultanset::Domain;

const EMPTY: Words = [0; 64];
pub(super) const MAX_FRAME: usize = 128 + 2 + 2 * MAP;

// SDC4 stores mode in the high nibble and count minus one in the low
// 12 bits. SDC3 derives the mode from its unmodified count.
#[derive(Clone, Copy, PartialEq)]
#[repr(u16)]
enum Mode {
    Slots = 0,
    Removals = 1,
    Additions = 2,
    Both = 3,
}

impl Mode {
    fn ordinary(count: usize) -> Self {
        if count < MAP { Self::Slots } else { Self::Both }
    }

    fn length(self, count: usize) -> usize {
        match self {
            Self::Slots => 2 * count,
            Self::Removals | Self::Additions => MAP,
            Self::Both => 2 * MAP,
        }
    }

    fn parse(format: Format, descriptor: u16) -> io::Result<(Self, usize)> {
        if format == Format::Compact {
            let count = usize::from(descriptor);
            if !(1..=4096).contains(&count) {
                return Err(invalid("invalid block count"));
            }
            return Ok((Self::ordinary(count), count));
        }
        Self::directional(descriptor >> 12, usize::from(descriptor & 4095) + 1)
    }

    fn directional(code: u16, count: usize) -> io::Result<(Self, usize)> {
        let mode = match code {
            0 if count < MAP => Self::Slots,
            1 if count >= MAP / 2 => Self::Removals,
            2 if count >= MAP / 2 => Self::Additions,
            3 if count >= MAP => Self::Both,
            _ => return Err(invalid("invalid directional mode or count")),
        };
        Ok((mode, count))
    }
}

// Block validation already gave us both populations, and the merge
// counted their intersection. No further mask pass is needed for sizing.
#[derive(Clone, Copy)]
pub(super) struct Delta {
    removed: usize,
    added: usize,
}

impl Delta {
    pub(super) fn from_pair(pair: &Pair<'_>) -> Self {
        let (removed, added) = match *pair {
            Pair::Left(a) => (a.len(), 0),
            Pair::Right(b) => (0, b.len()),
            Pair::Both(a, b, shared) => (a.len() - shared, b.len() - shared),
        };
        Self { removed, added }
    }

    pub(super) fn count(self) -> usize {
        self.removed + self.added
    }

    // None denotes the packed full-key singleton. Only nonempty groups
    // have frames. Planning and encoding use the same mode and length.
    fn layout(self, format: Format, k: usize) -> (Option<Mode>, usize) {
        let count = self.count();
        debug_assert!(format.grouped() && (1..=4096).contains(&count));
        if format == Format::Packed && count == 1 {
            return (None, k + 1);
        }
        let mode = match format {
            Format::Directional | Format::Packed if count >= MAP / 2 && self.removed == 0 => {
                Mode::Additions
            }
            Format::Directional | Format::Packed if count >= MAP / 2 && self.added == 0 => {
                Mode::Removals
            }
            _ => Mode::ordinary(count),
        };
        let header = k + if format == Format::Packed { 1 } else { 2 };
        (Some(mode), header + mode.length(count))
    }

    pub(super) fn bytes(self, format: Format, k: usize) -> usize {
        self.layout(format, k).1
    }
}

fn encode_group<'a>(
    format: Format,
    prefix: &[u8],
    old: &Words,
    new: &Words,
    delta: Delta,
    buf: &'a mut [u8; MAX_FRAME],
) -> &'a [u8] {
    let n = prefix.len();
    let count = delta.count();
    debug_assert_eq!(count, payload::population(old, new));
    let (mode, size) = delta.layout(format, n);
    let frame = &mut buf[..size];
    let Some(mode) = mode else {
        // Population was computed from these masks. Find the sole change
        // even when both sides also have unchanged members.
        let (i, bits) = old
            .iter()
            .zip(new)
            .map(|(a, b)| a ^ b)
            .enumerate()
            .find(|&(_, bits)| bits != 0)
            .expect("single change");
        frame[0] = u8::from(new[i] & bits != 0);
        frame[1..=n].copy_from_slice(prefix);
        block::set_slot(&mut frame[1..=n], 64 * i + bits.trailing_zeros() as usize);
        return frame;
    };
    let header_len = if format == Format::Packed {
        frame[0] = 2 + mode as u8;
        frame[1..=n].copy_from_slice(prefix);
        block::set_slot(&mut frame[1..=n], count - 1);
        n + 1
    } else {
        let descriptor = if format == Format::Compact {
            count as u16
        } else {
            ((mode as u16) << 12) | (count as u16 - 1)
        };
        frame[..n].copy_from_slice(prefix);
        frame[n..n + 2].copy_from_slice(&descriptor.to_be_bytes());
        n + 2
    };
    let data = &mut frame[header_len..];
    match mode {
        Mode::Slots | Mode::Both => payload::encode(old, new, mode == Mode::Both, data),
        Mode::Removals | Mode::Additions => {
            for (bytes, (&a, &b)) in data
                .as_chunks_mut::<8>()
                .0
                .iter_mut()
                .zip(old.iter().zip(new))
            {
                *bytes = (a ^ b).to_le_bytes();
            }
        }
    }
    frame
}

fn read_payload<'a>(
    input: &mut impl Read,
    data: &'a mut [u8; 2 * MAP],
    format: Format,
    mode: Mode,
    count: usize,
) -> io::Result<payload::Validated<'a>> {
    // Expand only the missing half in fixed scratch. This reuses the
    // disjointness, population and ordered iteration checks of SDC3.
    let bytes = match mode {
        Mode::Slots => &mut data[..2 * count],
        Mode::Both => &mut data[..],
        Mode::Removals => {
            data[MAP..].fill(0);
            &mut data[..MAP]
        }
        Mode::Additions => {
            data[..MAP].fill(0);
            &mut data[MAP..]
        }
    };
    input.read_exact(bytes)?;
    if matches!(format, Format::Directional | Format::Packed) {
        let redundant = match mode {
            Mode::Slots if count >= MAP / 2 => bytes
                .as_chunks::<2>()
                .0
                .iter()
                .all(|tag| tag[1] & 1 == bytes[1] & 1),
            Mode::Both => bytes.as_chunks::<MAP>().0.contains(&[0; MAP]),
            _ => false,
        };
        if redundant {
            return Err(invalid("noncanonical single-direction block"));
        }
    }
    let maps = mode != Mode::Slots;
    payload::validate(&data[..if maps { 2 * MAP } else { 2 * count }], count, maps)
        .ok_or_else(|| invalid("invalid change payload"))
}

// The live merge has already checked the blocks. Encode each nonempty
// difference exactly once for both publication and bytewise verification.
pub(super) fn groups(
    format: Format,
    old: &mut Store,
    new: &mut Store,
    total: &mut u64,
    mut consume: impl FnMut(&[u8], u64) -> io::Result<()>,
) -> Output {
    let mut frame = [0; MAX_FRAME];
    old.compare_blocks(new, |pair| {
        let delta = Delta::from_pair(&pair);
        let (prefix, a, b) = match pair {
            Pair::Left(a) => (a.prefix, a.words(), &EMPTY),
            Pair::Right(b) => (b.prefix, &EMPTY, b.words()),
            Pair::Both(a, b, _) => (a.prefix, a.words(), b.words()),
        };
        let count = delta.count();
        if count != 0 {
            *total = total
                .checked_add(count as u64)
                .ok_or_else(|| ScanError::Consumer(io::ErrorKind::FileTooLarge.into()))?;
            consume(
                encode_group(format, prefix, a, b, delta, &mut frame),
                *total,
            )
            .map_err(ScanError::Consumer)?;
        }
        Ok(())
    })
}

pub(super) fn scan(
    format: Format,
    input: &mut impl Read,
    bytes: &mut u64,
    domain: Domain,
    max_events: u64,
    mut visit: impl FnMut(&[u8], Change) -> io::Result<()>,
) -> io::Result<u64> {
    let n = domain.byte_len();
    let key = &mut [0; 128][..n];
    let packed = format == Format::Packed;
    let header_len = n + if packed { 1 } else { 2 };
    let header = &mut [0; 130][..header_len];
    let mut data = [0; 2 * MAP];
    let mut total = 0u64;
    let admit = |total: u64, count: u64| -> io::Result<u64> {
        let next = total
            .checked_add(count)
            .ok_or_else(|| invalid("too many changes"))?;
        if next > max_events {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        Ok(next)
    };
    while *bytes != 0 {
        *bytes = bytes
            .checked_sub(header.len() as u64)
            .ok_or_else(|| invalid("short block header"))?;
        input.read_exact(header)?;
        let (mode, count) = if packed {
            let tag = header[0];
            let field = &header[1..];
            // The encoded field is always within its block. Compare to
            // the previous block end to reject even increasing singletons
            // from the same block, regardless of the embedded count.
            if total != 0 {
                block::set_slot(key, 4095);
                if field <= &*key {
                    return Err(invalid("unordered packed block"));
                }
            }
            key.copy_from_slice(field);
            if tag <= 1 {
                domain
                    .address(key)
                    .map_err(|_| invalid("singleton outside domain"))?;
                total = admit(total, 1)?;
                visit(
                    key,
                    if tag == 1 {
                        Change::Added
                    } else {
                        Change::Removed
                    },
                )?;
                continue;
            }
            let count = block::slot(field) + 1;
            if count == 1 {
                return Err(invalid("noncanonical singleton"));
            }
            Mode::directional(u16::from(tag - 2), count)?
        } else {
            let prefix = &header[..n];
            if block::slot(prefix) != 0 || (total != 0 && prefix <= &*key) {
                return Err(invalid("unaligned or unordered block"));
            }
            key.copy_from_slice(prefix);
            Mode::parse(format, u16::from_be_bytes([header[n], header[n + 1]]))?
        };
        let len = mode.length(count);
        *bytes = bytes
            .checked_sub(len as u64)
            .ok_or_else(|| invalid("short block payload"))?;
        let group = read_payload(input, &mut data, format, mode, count)?;
        // All slots are ordered and the universe starts at zero. Check
        // the maximum before exposing even the first event of this block.
        if n == 1 && group.max > 255 {
            return Err(invalid("slot exceeds key width"));
        }
        // This replaces every count bit before validating the actual key.
        block::set_slot(key, group.max);
        domain
            .address(key)
            .map_err(|_| invalid("change outside domain"))?;
        total = admit(total, count as u64)?;
        group.visit(|slot, added| {
            block::set_slot(key, slot);
            visit(
                key,
                if added {
                    Change::Added
                } else {
                    Change::Removed
                },
            )
        })?;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tests build disjoint masks directly from the change stream.
    fn delta(old: &Words, new: &Words) -> Delta {
        Delta {
            removed: payload::population(old, &EMPTY),
            added: payload::population(&EMPTY, new),
        }
    }

    // At width 16 every two-byte address belongs to the full universe.
    // Mutate payloads independently of the outer count and checksum.
    fn reencode(format: Format, mut input: &[u8]) -> io::Result<Vec<u8>> {
        let mut bytes = input.len() as u64;
        let mut changes = std::collections::BTreeMap::<u16, (Words, Words)>::new();
        scan(
            format,
            &mut input,
            &mut bytes,
            Domain::new(16).unwrap(),
            u64::MAX,
            |key, direction| {
                let addr = u16::from_be_bytes(key.try_into().unwrap());
                let (old, new) = changes.entry(addr & 0xf000).or_insert((EMPTY, EMPTY));
                let words = if direction == Change::Removed {
                    old
                } else {
                    new
                };
                let slot = usize::from(addr & 4095);
                words[slot / 64] |= 1 << (slot % 64);
                Ok(())
            },
        )?;
        assert!(input.is_empty());
        let mut output = Vec::new();
        for (prefix, (old, new)) in changes {
            output.extend_from_slice(encode_group(
                format,
                &prefix.to_be_bytes(),
                &old,
                &new,
                delta(&old, &new),
                &mut [0; MAX_FRAME],
            ));
        }
        Ok(output)
    }

    #[test]
    fn accepted_mutations_have_unique_group_bytes() {
        // A sparse group, two disjoint 256-bit runs and a final singleton.
        let mut groups = vec![0, 0, 0, 2, 0, 1, 31, 254, 16, 0, 2, 0];
        groups.resize(12 + 1024, 0);
        groups[12..44].fill(255);
        groups[1004..1036].fill(255);
        groups.extend([32, 0, 0, 1, 0, 0]);
        check_mutations(Format::Compact, groups.clone());
        // The same three groups in SDC4, followed by one map per direction.
        groups[3] = 1;
        groups[10..12].copy_from_slice(&0x31ffu16.to_be_bytes());
        groups[1039] = 0;
        for (prefix, mode) in [(48, 0x10), (64, 0x20)] {
            groups.extend([prefix, 0, mode, 255]);
            groups.extend([255; 32]);
            groups.extend([0; 480]);
        }
        check_mutations(Format::Directional, groups);
        // SDC5 covers all four multi-event modes and both singleton tags.
        let mut packed = vec![2, 0, 1, 0, 1, 31, 254, 5, 17, 255];
        packed.extend([255; 32]);
        packed.extend([0; 960]);
        packed.extend([255; 32]);
        packed.extend([0, 32, 0, 1, 63, 255]);
        for (tag, prefix) in [(3, 64), (4, 80)] {
            packed.extend([tag, prefix, 255]);
            packed.extend([255; 32]);
            packed.extend([0; 480]);
        }
        check_mutations(Format::Packed, packed);
    }

    fn check_mutations(format: Format, mut groups: Vec<u8>) {
        assert_eq!(reencode(format, &groups).unwrap(), groups);
        let mut accepted = 0;
        for i in 0..groups.len() * 8 {
            groups[i / 8] ^= 1 << (i % 8);
            if let Ok(encoded) = reencode(format, &groups) {
                assert_eq!(encoded, groups, "bit {i}");
                accepted += 1;
            }
            groups[i / 8] ^= 1 << (i % 8);
        }
        assert!(accepted > 0);
    }

    #[test]
    fn packed_pair_at_the_highest_two_keys_of_every_width() {
        let mut frame = [0; MAX_FRAME];
        for width in 1..=1024 {
            let domain = Domain::new(width).unwrap();
            let k = domain.byte_len();
            let mut high = vec![255u8; k];
            high[0] >>= k * 8 - width;
            let mut low = high.clone();
            low[k - 1] -= 1;
            // Build the expected field and slots independently from the bit
            // width, including the transition from no prefix to one bit.
            let mut prefix = vec![0u8; k];
            for bit in 12..width {
                prefix[k - 1 - bit / 8] |= 1 << (bit % 8);
            }
            let last = (1usize << width.min(12)) - 1;
            let mut old = EMPTY;
            let mut new = EMPTY;
            old[(last - 1) / 64] = 1 << ((last - 1) % 64);
            new[last / 64] = 1 << (last % 64);
            let mut input = encode_group(
                Format::Packed,
                &prefix,
                &old,
                &new,
                delta(&old, &new),
                &mut frame,
            );
            let mut expected = vec![2];
            prefix[k - 1] = 1;
            expected.extend(prefix);
            expected.extend((2 * (last as u16 - 1)).to_be_bytes());
            expected.extend((2 * last as u16 + 1).to_be_bytes());
            assert_eq!(input, expected);
            let mut bytes = input.len() as u64;
            let mut events = [(low, Change::Removed), (high, Change::Added)].into_iter();
            let seen = scan(
                Format::Packed,
                &mut input,
                &mut bytes,
                domain,
                2,
                |key, change| {
                    let (addr, direction) = events.next().unwrap();
                    assert_eq!(key, addr);
                    assert_eq!(change, direction);
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(seen, 2);
            assert!(input.is_empty() && events.next().is_none());
        }
    }

    #[test]
    fn every_population_and_exact_group_budget() {
        let mut frame = [0; MAX_FRAME];
        for (format, pure) in [
            (Format::Compact, None),
            (Format::Directional, None),
            (Format::Directional, Some(Change::Added)),
            (Format::Directional, Some(Change::Removed)),
            (Format::Packed, None),
            (Format::Packed, Some(Change::Added)),
            (Format::Packed, Some(Change::Removed)),
        ] {
            for n in 1..=4096usize {
                let events = (0..n).map(|i| {
                    let slot = (i + 1) * 4096 / n - 1;
                    let change = if (i + n).is_multiple_of(3) {
                        Change::Added
                    } else {
                        Change::Removed
                    };
                    (slot, pure.unwrap_or(change))
                });
                let (mut old, mut new) = (EMPTY, EMPTY);
                for (slot, change) in events.clone() {
                    let words = if change == Change::Added {
                        &mut new
                    } else {
                        &mut old
                    };
                    words[slot / 64] |= 1 << (slot % 64);
                }
                let mut input =
                    encode_group(format, &[240, 0], &old, &new, delta(&old, &new), &mut frame);
                let payload = (2 * n).min(if pure.is_some() { 512 } else { 1024 });
                let mut bytes = match (format, n) {
                    (Format::Packed, 1) => 3,
                    (Format::Packed, _) => 3 + payload,
                    _ => 4 + payload,
                } as u64;
                assert_eq!(input.len() as u64, bytes);
                let mut expected = events;
                let count = scan(
                    format,
                    &mut input,
                    &mut bytes,
                    Domain::new(16).unwrap(),
                    u64::MAX,
                    |key, change| {
                        let (slot, direction) = expected.next().unwrap();
                        assert_eq!(key, (0xf000 | slot as u16).to_be_bytes());
                        assert_eq!(direction, change);
                        Ok(())
                    },
                )
                .unwrap();
                assert_eq!(count, n as u64);
                assert!(input.is_empty() && expected.next().is_none());
                assert_eq!(bytes, 0);
            }
        }
    }
}

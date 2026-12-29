//! Read and write the standard portable Roaring formats.
//!
//! [`encode32`] and [`decode32`] use the 32-bit [format specification][spec].
//! [`encode64`] and [`decode64`] use its 64-bit extension, where a count is
//! followed by one 32-bit bitmap per high half, in unsigned order. CRoaring,
//! Java, Go and the Rust `roaring` crate exchange the same bytes. SultanSet
//! adds no header, so the payload alone does not say which width it has.
//!
//! Only the full 32- or 64-bit [`Domain`] is accepted, because the format
//! cannot record a shorter declared length.
//!
//! Decoding is meant for untrusted bytes. It checks container order, stored
//! offsets, cardinalities, array order, run boundaries and trailing data. A few
//! bytes of runs can stand for billions of members, so the member limit and
//! all containers are checked before allocating the key buffer. Memory use is then
//! about 4 or 8 bytes per member for the sorted keys, plus the chosen layout.
//! Encoding borrows packed keys or expands other layouts after a size
//! lower-bound check. The byte limit caps the wire payload. A refusal can
//! still require the expanded keys to determine the exact size.
//!
//! [`View32`] and [`View64`] apply the same checks, then test members and
//! count intersections on the borrowed payload without building any keys.
//!
//! ```
//! use sultanset::{AdaptiveSet, Domain, roaring};
//! let stock = AdaptiveSet::from_u64(Domain::new(32)?, [3, 1, 2, 70_000])?;
//! let wire = roaring::encode32(&stock, 1000, 1 << 20)?;
//! let back = roaring::decode32(&wire, 1000, 1 << 20)?;
//! assert!(back.iter().eq(stock.iter()));
//! assert_eq!(roaring::decode32(&wire, 3, 1 << 20).unwrap_err(), roaring::Error::Limit);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [spec]: https://github.com/RoaringBitmap/RoaringFormatSpec
use crate::adaptive::Options;
use crate::{AdaptiveSet, Domain};
use std::fmt;

mod body;
mod view;
pub use view::{OwnedView32, OwnedView64, StableBytes, View32, View64};

const PLAIN: u32 = 12346;
const RUNS: u16 = 12347;
/// Bitmaps with runs omit the offsets below this many containers.
const OFFSETS_FROM: usize = 4;
const ARRAY_LIMIT: usize = 4096;
const BITMAP_BYTES: usize = 8192;

/// Why a portable Roaring payload could not be read or written.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The payload is truncated, inconsistent or followed by other data.
    InvalidData,
    /// The set does not use the full 32- or 64-bit domain of the format.
    WrongDomain,
    /// The payload or set exceeds the member or byte limit.
    Limit,
    /// Memory within the requested limits could not be allocated.
    Allocation,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidData => "invalid portable Roaring data",
            Self::WrongDomain => "portable Roaring needs the full 32-bit or 64-bit domain",
            Self::Limit => "portable Roaring data exceeds the member or byte limit",
            Self::Allocation => "could not allocate memory for portable Roaring data",
        })
    }
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

/// Read one portable 32-bit bitmap that fills `data` exactly.
///
/// Return [`Error::Limit`] for more than `max_bytes` input bytes or
/// `max_members` members, and [`Error::InvalidData`] for a malformed payload.
/// If both apply, either can be reported.
///
/// ```
/// use sultanset::roaring::decode32;
/// // Cookie, one container, key 0 with two members, its offset, 5 and 9.
/// let wire = [58, 48, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 16, 0, 0, 0, 5, 0, 9, 0];
/// let set = decode32(&wire, 2, 20)?;
/// assert!(set.iter().eq([[0, 0, 0, 5], [0, 0, 0, 9]]));
/// # Ok::<(), sultanset::roaring::Error>(())
/// ```
pub fn decode32(data: &[u8], max_members: usize, max_bytes: usize) -> Result<AdaptiveSet> {
    if data.len() > max_bytes {
        return Err(Error::Limit);
    }
    let (mut rest, mut members) = (data, 0);
    check(&mut rest, &mut members, max_members as u64)?;
    if !rest.is_empty() {
        return Err(Error::InvalidData);
    }
    let mut keys = reserve(members as usize)?;
    expand::<4>(&mut { data }, [0; 4], &mut keys)?;
    import(keys)
}

/// Read one portable 64-bit bitmap that fills `data` exactly.
///
/// Limits and errors match [`decode32`]. The format permits
/// at most `u32::MAX` buckets. High halves must increase as unsigned
/// integers, so Java streams written in signed order are rejected if they
/// hold members on both sides of 2^63. An empty inner bitmap is accepted,
/// since some writers leave one behind after removals.
pub fn decode64(data: &[u8], max_members: usize, max_bytes: usize) -> Result<AdaptiveSet> {
    if data.len() > max_bytes {
        return Err(Error::Limit);
    }
    let (_, members) = check64(data, max_members as u64)?;
    let mut buckets = &data[8..];
    let mut keys = reserve(members as usize)?;
    while !buckets.is_empty() {
        let high = u32::from_le_bytes(take(&mut buckets)?);
        let base = (u64::from(high) << 32).to_be_bytes();
        expand::<8>(&mut buckets, base, &mut keys)?;
    }
    import(keys)
}

/// Validate every bucket and return the bucket and member counts.
fn check64(mut rest: &[u8], max_members: u64) -> Result<(usize, u64)> {
    let count =
        u32::try_from(u64::from_le_bytes(take(&mut rest)?)).map_err(|_| Error::InvalidData)?;
    let (mut members, mut last) = (0, None);
    // Every pass consumes input, so a false count soon runs out of bytes.
    for _ in 0..count {
        let high = u32::from_le_bytes(take(&mut rest)?);
        if last.replace(high).is_some_and(|last| last >= high) {
            return Err(Error::InvalidData);
        }
        check(&mut rest, &mut members, max_members)?;
    }
    if !rest.is_empty() {
        return Err(Error::InvalidData);
    }
    Ok((count as usize, members))
}

/// Write a set over the full 32-bit domain as one portable bitmap.
///
/// Containers use arrays up to 4,096 members and bitmaps above that.
/// The writer substitutes runs where they shrink a container body, provided
/// the entire bitmap including the run header also gets smaller.
/// Equal sets give equal bytes, whatever their layouts.
///
/// Return [`Error::WrongDomain`] for any other domain and [`Error::Limit`] for
/// more than `max_members` members or `max_bytes` output bytes.
pub fn encode32(set: &AdaptiveSet, max_members: usize, max_bytes: usize) -> Result<Vec<u8>> {
    let bytes = export(set, 32, max_members, max_bytes)?;
    let keys = bytes.as_chunks::<4>().0;
    let mut plan = Plan::default();
    plan.scan(keys)?;
    let mut out = output(plan.bytes, max_bytes)?;
    plan.write(keys, &mut out);
    debug_assert_eq!(out.len(), plan.bytes);
    Ok(out)
}

/// Write a set over the full 64-bit domain as one portable 64-bit bitmap.
///
/// Encodings, limits and errors match [`encode32`]. Returns [`Error::Limit`]
/// if every possible high half is present, which the format forbids.
pub fn encode64(set: &AdaptiveSet, max_members: usize, max_bytes: usize) -> Result<Vec<u8>> {
    let bytes = export(set, 64, max_members, max_bytes)?;
    let keys = bytes.as_chunks::<8>().0;
    let buckets = || keys.chunk_by(|a, b| a[..4] == b[..4]);
    let mut plan = Plan::default();
    let (mut size, mut count) = (8usize, 0u32);
    for bucket in buckets() {
        plan.scan(bucket)?;
        size = size.checked_add(4 + plan.bytes).ok_or(Error::Limit)?;
        if size > max_bytes {
            return Err(Error::Limit);
        }
        count = count.checked_add(1).ok_or(Error::Limit)?;
    }
    let mut out = output(size, max_bytes)?;
    out.extend(u64::from(count).to_le_bytes());
    for bucket in buckets() {
        let [a, b, c, d, ..] = bucket[0];
        out.extend([d, c, b, a]);
        // The plan of a lone bucket is still current.
        if count > 1 {
            plan.scan(bucket)?;
        }
        plan.write(bucket, &mut out);
    }
    debug_assert_eq!(out.len(), size);
    Ok(out)
}

// Reading.

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    let (head, rest) = input.split_first_chunk().ok_or(Error::InvalidData)?;
    *input = rest;
    Ok(*head)
}

fn split<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let (head, rest) = input.split_at_checked(len).ok_or(Error::InvalidData)?;
    *input = rest;
    Ok(head)
}

/// Borrowed container table. Counts are bounded, contents are unchecked.
#[derive(Clone, Copy)]
struct Header<'a> {
    flags: &'a [u8],
    heads: &'a [[u8; 4]],
    offsets: &'a [[u8; 4]],
}

struct Head {
    high: u16,
    members: usize,
    run: bool,
}

impl<'a> Header<'a> {
    fn read(input: &mut &'a [u8]) -> Result<Self> {
        let cookie = u32::from_le_bytes(take(input)?);
        let runs = cookie as u16 == RUNS;
        let count = if runs {
            (cookie >> 16) as usize + 1
        } else if cookie == PLAIN {
            u32::from_le_bytes(take(input)?) as usize
        } else {
            return Err(Error::InvalidData);
        };
        if count > 1 << 16 {
            return Err(Error::InvalidData);
        }
        let flags = split(input, if runs { count.div_ceil(8) } else { 0 })?;
        if !count.is_multiple_of(8) && flags.last().is_some_and(|f| f >> (count % 8) != 0) {
            return Err(Error::InvalidData);
        }
        let heads = split(input, 4 * count)?.as_chunks().0;
        let stored = !runs || count >= OFFSETS_FROM;
        let offsets = split(input, if stored { 4 * count } else { 0 })?
            .as_chunks()
            .0;
        Ok(Self {
            flags,
            heads,
            offsets,
        })
    }

    fn head(&self, i: usize) -> Head {
        let [a, b, c, d] = self.heads[i];
        Head {
            high: u16::from_le_bytes([a, b]),
            members: usize::from(u16::from_le_bytes([c, d])) + 1,
            run: self.flags.get(i / 8).is_some_and(|f| f >> (i % 8) & 1 == 1),
        }
    }

    fn containers(&self) -> impl Iterator<Item = Head> + '_ {
        (0..self.heads.len()).map(|i| self.head(i))
    }
}

impl Head {
    fn body<'a>(&self, input: &mut &'a [u8]) -> Result<&'a [u8]> {
        let len = if self.run {
            4 * usize::from(u16::from_le_bytes(take(input)?))
        } else if self.members <= ARRAY_LIMIT {
            2 * self.members
        } else {
            BITMAP_BYTES
        };
        split(input, len)
    }
}

/// First and last value of each run. The last can pass 65,535 in bad input.
fn runs(body: &[u8]) -> impl Iterator<Item = (u32, u32)> + '_ {
    body.as_chunks::<4>().0.iter().map(ends)
}

fn ends(&[a, b, c, d]: &[u8; 4]) -> (u32, u32) {
    let first = u32::from(u16::from_le_bytes([a, b]));
    (first, first + u32::from(u16::from_le_bytes([c, d])))
}

/// Validate all containers before trusting their claimed sizes for allocation.
fn check(input: &mut &[u8], total: &mut u64, max_members: u64) -> Result<()> {
    let start = input.len();
    let header = Header::read(input)?;
    let mut last = None;
    for (i, head) in header.containers().enumerate() {
        if last
            .replace(head.high)
            .is_some_and(|last| last >= head.high)
        {
            return Err(Error::InvalidData);
        }
        if let Some(&offset) = header.offsets.get(i)
            && u32::from_le_bytes(offset) as usize != start - input.len()
        {
            return Err(Error::InvalidData);
        }
        if head.members as u64 > max_members - *total {
            return Err(Error::Limit);
        }
        *total += head.members as u64;
        let body = head.body(input)?;
        if head.run {
            // Runs must be apart, or a writer would have joined them.
            let (mut members, mut free) = (0, 0);
            for (first, last) in runs(body) {
                if first < free || last > 0xffff {
                    return Err(Error::InvalidData);
                }
                members += (last - first) as usize + 1;
                free = last + 2;
            }
            if members != head.members {
                return Err(Error::InvalidData);
            }
        } else if head.members <= ARRAY_LIMIT {
            let values = body.as_chunks::<2>().0;
            let sorted = |w: &[[u8; 2]]| u16::from_le_bytes(w[0]) < u16::from_le_bytes(w[1]);
            if !values.windows(2).all(sorted) {
                return Err(Error::InvalidData);
            }
        } else if crate::prepared32::count_bytes_popcnt_portable(body) != head.members {
            return Err(Error::InvalidData);
        }
    }
    Ok(())
}

/// Append the keys of a bitmap accepted by [`check`].
fn expand<const N: usize>(input: &mut &[u8], base: [u8; N], out: &mut Vec<[u8; N]>) -> Result<()> {
    for head in Header::read(input)?.containers() {
        let mut base = base;
        base[N - 4..N - 2].copy_from_slice(&head.high.to_be_bytes());
        let key = |low: u16| {
            let mut key = base;
            key[N - 2..].copy_from_slice(&low.to_be_bytes());
            key
        };
        let body = head.body(input)?;
        if head.run {
            for (first, last) in runs(body) {
                out.extend((first as u16..=last as u16).map(key));
            }
        } else if head.members <= ARRAY_LIMIT {
            let values = body.as_chunks::<2>().0;
            out.extend(values.iter().map(|&v| key(u16::from_le_bytes(v))));
        } else {
            let words = body
                .as_chunks::<8>()
                .0
                .iter()
                .map(|&w| u64::from_le_bytes(w));
            for (i, mut word) in words.enumerate() {
                while word != 0 {
                    out.push(key((64 * i) as u16 + word.trailing_zeros() as u16));
                    word &= word - 1;
                }
            }
        }
    }
    Ok(())
}

fn reserve<T>(len: usize) -> Result<Vec<T>> {
    let mut out = Vec::new();
    out.try_reserve_exact(len).map_err(|_| Error::Allocation)?;
    Ok(out)
}

fn import<const N: usize>(keys: Vec<[u8; N]>) -> Result<AdaptiveSet> {
    let domain = Domain::new(8 * N).expect("32 or 64 bits");
    AdaptiveSet::from_sorted_bytes(domain, keys.into_flattened(), Options::default()).map_err(
        |error| match error {
            crate::Error::Capacity => Error::Allocation,
            _ => Error::InvalidData,
        },
    )
}

// Writing.

/// Reject an impossible export before enumerating a set, including a symbolic one.
/// Success means only that the domain, member count and a lower bound on
/// encoded size fit. The actual bytes depend on how members are distributed.
pub fn check_export(
    domain: Domain,
    count: &crate::Count,
    max_members: usize,
    max_bytes: usize,
) -> Result<()> {
    if !matches!(domain.width(), 32 | 64) || !domain.full_width() {
        return Err(Error::WrongDomain);
    }
    let n = count.try_usize().map_err(|_| Error::Limit)?;
    if n > max_members || max_bytes < 8 {
        return Err(Error::Limit);
    }
    if n == 0 {
        return Ok(());
    }
    // A container holds at most 65536 keys and costs at least min(2*k, 6)
    // body bytes for k keys. Filling containers first minimizes that sum.
    // Both headers grow monotonically with the number of containers.
    // Include descriptors and any mandatory offsets in each bound.
    let c = n.div_ceil(65536);
    let bodies = 6 * (n / 65536) + (2 * (n % 65536)).min(6);
    let plain = 8 + 8 * c;
    let runs = 4 + c.div_ceil(8) + 4 * c;
    let overhead = if domain.width() == 32 {
        plain.min(runs + if c >= OFFSETS_FROM { 4 * c } else { 0 })
    } else {
        // One outer count, at least one high key. Splitting into buckets
        // can avoid offsets but never reduces total descriptor space.
        12 + runs
    };
    if bodies + overhead > max_bytes {
        return Err(Error::Limit);
    }
    Ok(())
}

fn export(
    set: &AdaptiveSet,
    width: usize,
    max_members: usize,
    max_bytes: usize,
) -> Result<std::borrow::Cow<'_, [u8]>> {
    if set.domain().width() != width {
        return Err(Error::WrongDomain);
    }
    check_export(set.domain(), set.cardinality(), max_members, max_bytes)?;
    if let Some(keys) = set.packed_bytes() {
        return Ok(std::borrow::Cow::Borrowed(keys));
    }
    set.to_sorted_bytes(max_members)
        .map(std::borrow::Cow::Owned)
        .map_err(|_| Error::Allocation)
}

fn output(size: usize, max_bytes: usize) -> Result<Vec<u8>> {
    if size > max_bytes {
        return Err(Error::Limit);
    }
    reserve(size)
}

fn low<const N: usize>(key: &[u8; N]) -> u16 {
    u16::from_be_bytes([key[N - 2], key[N - 1]])
}

/// Container sizes of one 32-bit bitmap. The buffer is reused between
/// bitmaps and holds at most 65,536 entries.
#[derive(Default)]
struct Plan {
    containers: Vec<Container>,
    runs: bool,
    bytes: usize,
}

fn body_bytes(members: usize) -> usize {
    if members <= ARRAY_LIMIT {
        2 * members
    } else {
        BITMAP_BYTES
    }
}

struct Container {
    members: usize,
    runs: usize,
}

impl Container {
    fn size(&self) -> usize {
        if self.runs == 0 {
            body_bytes(self.members)
        } else {
            2 + 4 * self.runs
        }
    }
}

fn consecutive<const N: usize>(a: &[u8; N], b: &[u8; N]) -> bool {
    low(b) - low(a) == 1
}

impl Plan {
    /// Measure sorted keys that share everything above their low 32 bits.
    fn scan<const N: usize>(&mut self, keys: &[[u8; N]]) -> Result<()> {
        self.containers.clear();
        let mut plain = 8;
        let mut savings = 0;
        for group in keys.chunk_by(|a, b| a[N - 4..N - 2] == b[N - 4..N - 2]) {
            let members = group.len();
            let size = body_bytes(members);
            plain += 8 + size;
            // Stop counting as soon as the runs cannot beat the ordinary body.
            let threshold = (size - 2).div_ceil(4);
            let runs = if threshold > 1 {
                let n = group.chunk_by(consecutive).take(threshold).count();
                if n < threshold {
                    savings += size - (2 + 4 * n);
                    n
                } else {
                    0
                }
            } else {
                0
            };
            self.containers
                .try_reserve(1)
                .map_err(|_| Error::Allocation)?;
            self.containers.push(Container { members, runs });
        }
        let n = self.containers.len();
        // The run cookie carries the count, followed by one flag per
        // container. Small bitmaps also omit the entire offset table.
        let with_runs =
            plain - savings - 4 + n.div_ceil(8) - if n < OFFSETS_FROM { 4 * n } else { 0 };
        self.runs = savings > 0 && with_runs < plain;
        if !self.runs && savings > 0 {
            for c in &mut self.containers {
                c.runs = 0;
            }
        }
        self.bytes = if self.runs { with_runs } else { plain };
        Ok(())
    }

    /// Append exactly `self.bytes` bytes for the keys last scanned.
    fn write<const N: usize>(&self, keys: &[[u8; N]], out: &mut Vec<u8>) {
        let start = out.len();
        let count = self.containers.len();
        if self.runs {
            out.extend(RUNS.to_le_bytes());
            out.extend(((count - 1) as u16).to_le_bytes());
            for chunk in self.containers.chunks(8) {
                let mut flags = 0;
                for (bit, c) in chunk.iter().enumerate() {
                    flags |= u8::from(c.runs != 0) << bit;
                }
                out.push(flags);
            }
        } else {
            out.extend(PLAIN.to_le_bytes());
            out.extend((count as u32).to_le_bytes());
        }
        let mut at = 0;
        for c in &self.containers {
            let first = &keys[at];
            out.extend([first[N - 3], first[N - 4]]);
            out.extend(((c.members - 1) as u16).to_le_bytes());
            at += c.members;
        }
        if !self.runs || count >= OFFSETS_FROM {
            let mut offset = out.len() - start + 4 * count;
            for c in &self.containers {
                out.extend((offset as u32).to_le_bytes());
                offset += c.size();
            }
        }
        let mut rest = keys;
        for c in &self.containers {
            let (keys, after) = rest.split_at(c.members);
            rest = after;
            if c.runs != 0 {
                out.extend((c.runs as u16).to_le_bytes());
                for run in keys.chunk_by(consecutive) {
                    out.extend(low(&run[0]).to_le_bytes());
                    out.extend(((run.len() - 1) as u16).to_le_bytes());
                }
            } else if c.members <= ARRAY_LIMIT {
                out.extend(keys.iter().flat_map(|key| low(key).to_le_bytes()));
            } else {
                let start = out.len();
                out.resize(start + BITMAP_BYTES, 0);
                let bits = &mut out[start..];
                for key in keys {
                    let value = low(key);
                    bits[usize::from(value / 8)] |= 1 << (value % 8);
                }
            }
        }
    }
}

#[test]
fn malformed_bodies_fail_in_the_preallocation_pass() {
    for (members, body) in [(2u16, vec![2, 0, 1, 0]), (4097, vec![0; BITMAP_BYTES])] {
        let mut wire = PLAIN.to_le_bytes().to_vec();
        wire.extend(1u32.to_le_bytes());
        wire.extend(0u16.to_le_bytes());
        wire.extend((members - 1).to_le_bytes());
        wire.extend(16u32.to_le_bytes());
        wire.extend(body);
        assert_eq!(
            check(&mut wire.as_slice(), &mut 0, u64::MAX),
            Err(Error::InvalidData)
        );
    }
}

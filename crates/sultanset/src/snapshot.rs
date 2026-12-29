//! Experimental snapshot codec. No wire compatibility promise.
//! Use [`load`] for files, [`decode_from`] for one length-delimited frame
//! and [`decode`] for an existing slice. Set limits before reading.
//! [`InventoryIndex`] answers repeated queries on a finite inventory without
//! restoring it. [`InventoryView`] suits a few queries on borrowed bytes.
//! CRC-32 detects accidental damage. It provides no source authentication.
use crate::{Count, Diagram, Domain, Order, Packed, Rule, Set};
use std::{
    fmt,
    fs::File,
    io::{self, Read, Write},
    path::Path,
    sync::Arc,
};

mod index;
mod source;
pub use index::{IndexLimits, InventoryIndex};
use source::{Source, Stream};

const MAGIC: &[u8] = b"SSNP";
// Version 1 implied the order of a combined diagram from its width.
const VERSION: u8 = 2;
const INVERT: u8 = 1;
const SHORT: u8 = 2;
const FRONT: u8 = 4;
const ORDER: u8 = 8;

#[derive(Clone, Copy, Debug)]
/// Bounds for a single snapshot. Node visits can involve wide integer arithmetic.
pub struct Limits {
    /// Entire encoded snapshot, including the checksum.
    pub max_bytes: usize,
    /// Expanded packed bytes, including exceptions or normalized list keys.
    pub max_key_bytes: usize,
    /// Maximum nonterminal nodes after restoration.
    pub max_nodes: usize,
    /// Conservative bound on node visits for recounting the restored set.
    pub max_visits: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 64 << 20,
            max_key_bytes: 64 << 20,
            max_nodes: 65536,
            max_visits: 64 << 20,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
/// Why a snapshot could not be encoded or restored.
#[non_exhaustive]
pub enum SnapshotError {
    /// Malformed frame or invalid set structure.
    Invalid,
    /// Unsupported format version.
    Version,
    /// Frame checksum mismatch.
    Checksum,
    /// A resource or encoding limit was exceeded.
    Limit,
}

impl fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid => "invalid snapshot structure or set",
            Self::Version => "unsupported snapshot version",
            Self::Checksum => "snapshot checksum mismatch",
            Self::Limit => "snapshot exceeds a resource or format limit",
        })
    }
}
impl std::error::Error for SnapshotError {}
use SnapshotError::*;
type Result<T> = std::result::Result<T, SnapshotError>;

impl Limits {
    fn keys(self, d: Domain, n: usize) -> Result<usize> {
        let len = n.checked_mul(d.byte_len()).ok_or(Limit)?;
        if len > self.max_key_bytes || n > u32::MAX as usize {
            return Err(Limit);
        }
        Ok(len)
    }
    fn budget(self, d: Domain, n: usize, nodes: usize, combined: bool) -> Result<()> {
        let scans = if combined && !d.full_width() {
            d.length().0.count_ones() as usize
        } else {
            1
        };
        let work = nodes
            .checked_mul(scans)
            .and_then(|cost| n.checked_mul(nodes.min(d.width()))?.checked_add(cost))
            .ok_or(Limit)?;
        if nodes > self.max_nodes || work > self.max_visits {
            return Err(Limit);
        }
        Ok(())
    }
}

// Internal nodes of a rule in the given order. For equality every pair
// with only one bit read so far doubles the number of states at a level.
fn rule_size(levels: &[usize], rule: Rule) -> usize {
    let w = levels.len();
    match rule {
        Rule::Full | Rule::Empty => 0,
        Rule::Bit(_) => 1,
        Rule::OddParity => 2 * w - 1,
        Rule::EqualHalves => {
            let mut open = [false; 512];
            let mut pending = 0u32;
            let mut nodes = 0usize;
            for &bit in levels {
                nodes = nodes.saturating_add(1usize.checked_shl(pending).unwrap_or(usize::MAX));
                let seen = &mut open[bit % (w / 2)];
                *seen = !*seen;
                if *seen {
                    pending += 1;
                } else {
                    pending -= 1;
                }
            }
            nodes
        }
    }
}

// Paired order needs an even width. At width two it is the natural order.
fn paired(w: usize) -> Option<Vec<usize>> {
    (w > 2 && w.is_multiple_of(2)).then(|| Order::Paired.levels(w).expect("even width"))
}

fn natural(w: usize) -> Vec<usize> {
    (0..w).collect()
}

// The order assumed when a frame does not contain one.
fn usual(w: usize, rule: Option<Rule>) -> Vec<usize> {
    match rule {
        Some(Rule::EqualHalves) => paired(w),
        _ => None,
    }
    .unwrap_or_else(|| natural(w))
}

// 0 is natural and 1 is paired. 2 precedes one u16 logical bit per level.
fn write_order(levels: &[usize]) -> Vec<u8> {
    let w = levels.len();
    if levels == natural(w) {
        return vec![0];
    }
    if paired(w).is_some_and(|p| p == levels) {
        return vec![1];
    }
    let mut out = vec![2];
    for &bit in levels {
        out.extend((bit as u16).to_be_bytes());
    }
    out
}

// Accept only the shortest encoding. `Order` checks the permutation later.
fn read_order<S: Source>(input: &mut S, w: usize) -> std::result::Result<Vec<usize>, S::Error> {
    match input.take(1)?[0] {
        0 => Ok(natural(w)),
        1 => paired(w).ok_or(Invalid.into()),
        2 => {
            let levels: Vec<_> = input
                .take(2 * w)?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&b| u16::from_be_bytes(b) as usize)
                .collect();
            Order::Custom(&levels).levels(w).map_err(|_| Invalid)?;
            if write_order(&levels)[0] != 2 {
                return Err(Invalid.into());
            }
            Ok(levels)
        }
        _ => Err(Invalid.into()),
    }
}

fn prefix(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

// Discard only common zero suffixes. Front coding spends one byte per
// key, starting from an implicit zero key. Require positive net savings.
fn layout<K: AsRef<[u8]>>(
    rows: impl ExactSizeIterator<Item = K>,
    stride: usize,
    common: usize,
) -> (usize, bool, usize) {
    let n = rows.len();
    if n == 0 {
        return (0, false, 0);
    }
    let mut trim = stride - 1;
    let mut prev: Option<K> = None;
    let mut first = 0;
    let mut shared = 0;
    for row in rows {
        let key = row.as_ref();
        while trim > 0 && key[stride - trim..].iter().any(|&b| b != 0) {
            trim -= 1;
        }
        if let Some(last) = &prev {
            shared += common + prefix(&last.as_ref()[common..], &key[common..]);
        } else {
            first = prefix(key, &[0; 128]);
        }
        prev = Some(row);
    }
    shared += first.min(stride - trim);
    let saved = shared.saturating_sub(n);
    (trim, saved > 0, n * (stride - trim) - saved)
}

/// A snapshot failed validation or could not be written.
#[derive(Debug)]
pub enum SaveError {
    /// Encoding or budget failure, before file creation.
    Snapshot(SnapshotError),
    /// File creation, write or sync failure.
    Io(io::Error),
}

impl From<SnapshotError> for SaveError {
    fn from(e: SnapshotError) -> Self {
        Self::Snapshot(e)
    }
}
impl From<io::Error> for SaveError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Snapshot(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for SaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(match self {
            Self::Snapshot(e) => e,
            Self::Io(e) => e,
        })
    }
}

/// Write the same frame as [`encode`] to a new file and sync the file.
/// Checks encoding limits before creation. The output buffer is bounded
/// independently of frame length. Normalizing list diagrams can still
/// allocate packed keys. I/O failure may leave a partial file. This
/// does not sync the containing directory or provide atomic publication.
pub fn save_new(
    set: &Set,
    path: impl AsRef<Path>,
    limits: Limits,
) -> std::result::Result<(), SaveError> {
    encode_set(set, limits, NewFile(path.as_ref()))
}

/// Like [`save_new`] for a finite inventory. Writes [`encode_adaptive`]
/// bytes without collecting the complete frame or expanding all keys at once.
pub fn save_adaptive_new(
    set: &crate::AdaptiveSet,
    path: impl AsRef<Path>,
    limits: Limits,
) -> std::result::Result<(), SaveError> {
    encode_inventory(set, limits, NewFile(path.as_ref()))
}

// Both destinations use the same layout, byte emission and checksum.
// In memory the staging buffer is the final result, with no intervening copy.
trait Destination {
    type Error: From<SnapshotError>;
    type Value;
    type Sink: Write;
    const CHUNK: usize;
    fn open(self) -> std::result::Result<Self::Sink, Self::Error>;
    fn drain(sink: &mut Self::Sink, data: &[u8]) -> std::result::Result<(), Self::Error>;
    fn finish(sink: Self::Sink, data: Vec<u8>) -> std::result::Result<Self::Value, Self::Error>;
}

struct Memory;
impl Destination for Memory {
    type Error = SnapshotError;
    type Value = Vec<u8>;
    type Sink = io::Sink;
    const CHUNK: usize = usize::MAX;
    fn open(self) -> Result<io::Sink> {
        Ok(io::sink())
    }
    fn drain(_: &mut io::Sink, _: &[u8]) -> Result<()> {
        unreachable!()
    }
    fn finish(_: io::Sink, data: Vec<u8>) -> Result<Vec<u8>> {
        Ok(data)
    }
}

struct NewFile<'a>(&'a Path);
impl Destination for NewFile<'_> {
    type Error = SaveError;
    type Value = ();
    type Sink = File;
    const CHUNK: usize = 64 * 1024;
    fn open(self) -> std::result::Result<File, SaveError> {
        Ok(File::create_new(self.0)?)
    }
    fn drain(file: &mut File, data: &[u8]) -> std::result::Result<(), SaveError> {
        Ok(file.write_all(data)?)
    }
    fn finish(mut file: File, data: Vec<u8>) -> std::result::Result<(), SaveError> {
        file.write_all(&data)?;
        Ok(file.sync_all()?)
    }
}

/// Encode the logical inventory in SSNP v2. Borrow packed input directly.
/// Other layouts are scanned twice without creating a full packed copy.
/// The key limit bounds the size a reader would need after expansion.
pub fn encode_adaptive(set: &crate::AdaptiveSet, limits: Limits) -> Result<Vec<u8>> {
    encode_inventory(set, limits, Memory)
}

fn encode_inventory<D: Destination>(
    set: &crate::AdaptiveSet,
    limits: Limits,
    dest: D,
) -> std::result::Result<D::Value, D::Error> {
    if let Some(packed) = set.packed_source() {
        return encode_set(packed, limits, dest);
    }
    let d = set.domain();
    let empty = Set::from_sorted_bytes(d, Vec::new()).map_err(|_| Limit)?;
    encode_rows(&empty, limits, || set.snapshot_rows(), dest)
}

/// Freeze the logical set. Encoding a list diagram visits only its explicit
/// base keys. Rules and combined diagrams are never expanded to their members
/// and keep their bit order. Lists and constant rules have no order to keep.
pub fn encode(set: &Set, limits: Limits) -> Result<Vec<u8>> {
    encode_set(set, limits, Memory)
}

fn encode_set<D: Destination>(
    set: &Set,
    limits: Limits,
    dest: D,
) -> std::result::Result<D::Value, D::Error> {
    let d = set.domain;
    limits.keys(d, set.keys.len(d))?;
    if let Some(base) = &set.base
        && base.is_list()
    {
        let n = base
            .count(d)
            .map_err(|_| Invalid)?
            .try_usize()
            .map_err(|_| Limit)?;
        limits.keys(d, n.checked_add(set.keys.len(d)).ok_or(Limit)?)?;
    }
    let s = set.normalized().map_err(|_| Limit)?;
    encode_rows(&s, limits, || s.keys.keys(d.byte_len()), dest)
}

// The set supplies the domain, rule and inversion. Rows are either
// exceptions to this rule or the members of a finite inventory.
fn encode_rows<D: Destination, K: AsRef<[u8]>, I: ExactSizeIterator<Item = K>>(
    s: &Set,
    limits: Limits,
    rows: impl Fn() -> I,
    dest: D,
) -> std::result::Result<D::Value, D::Error> {
    let d = s.domain;
    let stride = d.byte_len();
    let keys = rows();
    let n = keys.len();
    limits.keys(d, n)?;
    // The endpoints of sorted packed rows certify a prefix shared by
    // every row. Adaptive iterators use an empty backing list here.
    let mut ends = s.keys.keys(stride);
    let common = match (ends.next(), ends.next_back()) {
        (Some(a), Some(b)) if stride >= 32 => prefix(a, b),
        _ => 0,
    };
    let (trim, front, key_bytes) = layout(keys, stride, common);
    let rule = s.base.as_ref().and_then(|b| b.primitive());
    let levels = match (rule, &s.base) {
        (Some(Rule::Empty | Rule::Full), _) | (_, None) => natural(d.width()),
        (_, Some(b)) => b.levels(),
    };
    let order = if levels == usual(d.width(), rule) {
        Vec::new()
    } else {
        write_order(&levels)
    };
    let flags = (u8::from(s.inverted) * INVERT)
        | (u8::from(!d.full_width()) * SHORT)
        | (u8::from(front) * FRONT)
        | (u8::from(!order.is_empty()) * ORDER);
    let (tag, extra) = match (rule, &s.base) {
        (Some(Rule::Empty), _) => (1, 0),
        (Some(Rule::Full), _) => (2, 0),
        (Some(Rule::Bit(_)), _) => (3, 2),
        (Some(Rule::OddParity), _) => (4, 0),
        (Some(Rule::EqualHalves), _) => (5, 0),
        (None, Some(b)) => {
            let m = b.records().len();
            limits.budget(d, n, m, true)?;
            (
                6,
                m.checked_mul(10)
                    .and_then(|v| v.checked_add(4))
                    .ok_or(Limit)?,
            )
        }
        (None, None) => (0, 0),
    };
    if let Some(r) = rule {
        limits.budget(d, n, rule_size(&levels, r), false)?;
    }
    let header = 18 + if d.full_width() { 0 } else { stride };
    let len = key_bytes
        .checked_add(header)
        .and_then(|v| v.checked_add(extra)?.checked_add(order.len()))
        .ok_or(Limit)?;
    if len > limits.max_bytes {
        return Err(Limit.into());
    }
    // A complete row adds at most 129 bytes, followed by a four-byte CRC.
    let mut out = Vec::new();
    out.try_reserve_exact(len.min(D::CHUNK.saturating_add(133)))
        .map_err(|_| Limit)?;
    let mut sink = dest.open()?;
    let mut crc = crc32fast::Hasher::new();
    let mut written = 0;
    let mut flush_chunk = |data: &mut Vec<u8>| -> std::result::Result<(), D::Error> {
        if data.len() >= D::CHUNK {
            D::drain(&mut sink, data)?;
            crc.update(data);
            written += data.len();
            data.clear();
        }
        Ok(())
    };
    out.extend_from_slice(MAGIC);
    out.extend([VERSION, flags]);
    out.extend((d.width() as u16).to_be_bytes());
    out.extend([tag, trim as u8]);
    out.extend((n as u32).to_be_bytes());
    if !d.full_width() {
        out.extend(d.length().key(stride));
    }
    if let Some(Rule::Bit(i)) = rule {
        out.extend((i as u16).to_be_bytes());
    }
    out.extend(&order);
    if let Some(b) = &s.base
        && rule.is_none()
    {
        let records = b.records();
        out.extend((records.len() as u32).to_be_bytes());
        for (v, lo, hi) in records {
            out.extend(v.to_be_bytes());
            out.extend(lo.to_be_bytes());
            out.extend(hi.to_be_bytes());
            flush_chunk(&mut out)?;
        }
    }
    let mut last: Option<K> = None;
    for row in rows() {
        let key = row.as_ref();
        let start = if front {
            let prior = last.as_ref().map_or(&[0u8; 128][..], |k| k.as_ref());
            // Row zero compares to an implicit zero key, outside the proof.
            let skip = if last.is_some() { common } else { 0 };
            let p = (skip + prefix(&prior[skip..], &key[skip..])).min(stride - trim);
            out.push(p as u8);
            p
        } else {
            0
        };
        out.extend_from_slice(&key[start..stride - trim]);
        flush_chunk(&mut out)?;
        last = Some(row);
    }
    crc.update(&out);
    out.extend(crc.finalize().to_be_bytes());
    debug_assert_eq!(written + out.len(), len);
    D::finish(sink, out)
}

fn u16be<S: Source>(input: &mut S) -> std::result::Result<usize, S::Error> {
    Ok(u16::from_be_bytes(input.take(2)?.try_into().unwrap()) as usize)
}
fn u32be<S: Source>(input: &mut S) -> std::result::Result<usize, S::Error> {
    Ok(u32::from_be_bytes(input.take(4)?.try_into().unwrap()) as usize)
}

#[derive(Clone, Copy)]
struct Header {
    d: Domain,
    flags: u8,
    tag: u8,
    trim: usize,
    n: usize,
}

fn check_len(len: usize, limits: Limits) -> Result<()> {
    if len > limits.max_bytes {
        return Err(Limit);
    }
    if len < 18 {
        return Err(Invalid);
    }
    Ok(())
}

// Check a complete frame's size and checksum, then drop the checksum.
fn payload(bytes: &[u8], limits: Limits) -> Result<&[u8]> {
    check_len(bytes.len(), limits)?;
    let (input, crc) = bytes.split_at(bytes.len() - 4);
    if crc != crc32fast::hash(input).to_be_bytes() {
        return Err(Checksum);
    }
    Ok(input)
}

fn header<S: Source>(input: &mut S, limits: Limits) -> std::result::Result<Header, S::Error> {
    if input.take(4)? != MAGIC {
        return Err(Invalid.into());
    }
    if input.take(1)?[0] != VERSION {
        return Err(Version.into());
    }
    let flags = input.take(1)?[0];
    if flags & !(INVERT | SHORT | FRONT | ORDER) != 0 {
        return Err(Invalid.into());
    }
    let w = u16be(input)?;
    let mut d = Domain::new(w).map_err(|_| Invalid)?;
    let stride = d.byte_len();
    let tag = input.take(1)?[0];
    let trim = input.take(1)?[0] as usize;
    let n = u32be(input)?;
    limits.keys(d, n)?;
    let front = flags & FRONT != 0;
    if trim >= stride || (n == 0 && (trim != 0 || front)) {
        return Err(Invalid.into());
    }
    if flags & SHORT != 0 {
        let length = Count::from_be_bytes(d, input.take(stride)?).map_err(|_| Invalid)?;
        d = Domain::with_len(w, length).map_err(|_| Invalid)?;
        if d.full_width() {
            return Err(Invalid.into());
        }
    }
    Ok(Header {
        d,
        flags,
        tag,
        trim,
        n,
    })
}

impl Header {
    // Shared by full restoration and the read-only inventory view.
    fn check_size(self, len: usize) -> Result<()> {
        let Self {
            d, flags, trim, n, ..
        } = self;
        let stride = d.byte_len();
        let front = flags & FRONT != 0;
        let kept = stride - trim;
        if front && (kept < 2 || len >= kept * n) {
            return Err(Invalid);
        }
        // Both expressions are bounded by the checked expanded size.
        let min = if front { 1 + (n - 1) * 2 } else { kept * n };
        if len < min || (!front && len != min) {
            return Err(Invalid);
        }
        Ok(())
    }

    fn visit<S: Source>(
        self,
        input: &mut S,
        mut f: impl FnMut(&[u8], &[u8], usize) -> Result<bool>,
    ) -> std::result::Result<(), S::Error> {
        let Self {
            d, flags, trim, n, ..
        } = self;
        let stride = d.byte_len();
        let kept = stride - trim;
        let front = flags & FRONT != 0;
        let mut last = [0u8; 128];
        let mut scratch = [0u8; 128];
        let key = &mut scratch[..stride];
        for i in 0..n {
            let p = if front { input.take(1)?[0] as usize } else { 0 };
            if p > kept || (p == kept && i != 0) {
                return Err(Invalid.into());
            }
            key[..p].copy_from_slice(&last[..p]);
            key[p..kept].copy_from_slice(input.take(kept - p)?);
            if front && p < kept && key[p] == last[p] {
                return Err(Invalid.into());
            }
            if !f(key, &last[..stride], i)? {
                return Ok(());
            }
            last[..kept].copy_from_slice(&key[..kept]);
        }
        if input.remaining() != 0 {
            return Err(Invalid.into());
        }
        Ok(())
    }
}

/// Validated borrowed SSNP inventory. Only plain finite frames qualify.
/// Validation scans every key, including order and domain checks. No
/// expanded list is allocated. The logical key byte limit still applies.
pub struct InventoryView<'a> {
    header: Header,
    input: &'a [u8],
}

impl<'a> InventoryView<'a> {
    /// Validate the complete frame before exposing any answers.
    pub fn new(bytes: &'a [u8], limits: Limits) -> Result<Self> {
        let mut input = payload(bytes, limits)?;
        let header = header(&mut input, limits)?;
        if header.tag != 0 || header.flags & (ORDER | INVERT) != 0 {
            return Err(Invalid);
        }
        header.check_size(input.len())?;
        header.visit(&mut { input }, |key, last, i| {
            if i > 0 && key <= last {
                return Err(Invalid);
            }
            header.d.check(key).map_err(|_| Invalid)?;
            Ok(true)
        })?;
        Ok(Self { header, input })
    }

    /// Original universe, including a clipped length.
    pub fn domain(&self) -> Domain {
        self.header.d
    }

    /// Number of distinct members.
    pub fn len(&self) -> usize {
        self.header.n
    }

    /// Whether the frame contains no members.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Scan in order until the first key at or above the target.
    /// For repeated lookups prefer [`InventoryIndex`] or a restored set.
    pub fn contains_bytes(&self, target: &[u8]) -> std::result::Result<bool, crate::Error> {
        self.header.d.check(target)?;
        let mut found = false;
        self.header
            .visit(&mut { self.input }, |key, _, _| {
                found = key == target;
                Ok(key < target)
            })
            .expect("validated immutable frame");
        Ok(found)
    }
}

/// Restore exactly one frame. The complete result is validated before return.
/// Equivalent keys can have different valid prefix and suffix encodings.
/// Re-encode to apply the writer's compression choices. Budget for the
/// diagram library's own allocations in addition to the frame limits.
pub fn decode(bytes: &[u8], limits: Limits) -> Result<Set> {
    restore(&mut payload(bytes, limits)?, limits)
}

/// A snapshot could not be read or restored.
#[derive(Debug)]
#[non_exhaustive]
pub enum LoadError {
    /// Damaged or invalid frame, or an exceeded limit.
    Snapshot(SnapshotError),
    /// Open or read failure, including input that ends early.
    Io(io::Error),
    /// [`load`] accepts only regular files.
    NotFile,
    /// The file grew while [`load`] was reading it.
    Changed,
}

impl From<SnapshotError> for LoadError {
    fn from(e: SnapshotError) -> Self {
        Self::Snapshot(e)
    }
}
impl From<io::Error> for LoadError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Snapshot(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
            Self::NotFile => f.write_str("expected a regular snapshot file"),
            Self::Changed => f.write_str("snapshot grew during read"),
        }
    }
}
impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Snapshot(e) => Some(e),
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

/// Restore one snapshot file with [`decode_from`]. Refuses anything but a
/// regular file, before opening it and again on the open handle. Callers
/// must control the directory and keep the file unchanged during the read.
pub fn load(path: impl AsRef<Path>, limits: Limits) -> std::result::Result<Set, LoadError> {
    let (mut file, len) = open_regular(path.as_ref())?;
    let set = decode_from(&mut file, len, limits)?;
    expect_end(&mut file)?;
    Ok(set)
}

fn open_regular(path: &Path) -> std::result::Result<(File, usize), LoadError> {
    // Opening a named pipe can block.
    if !std::fs::metadata(path)?.is_file() {
        return Err(LoadError::NotFile);
    }
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(LoadError::NotFile);
    }
    let len = usize::try_from(meta.len()).map_err(|_| Limit)?;
    Ok((file, len))
}

fn expect_end(file: &mut File) -> std::result::Result<(), LoadError> {
    if Read::take(file, 1).read_to_end(&mut Vec::new())? != 0 {
        return Err(LoadError::Changed);
    }
    Ok(())
}

/// Restore one frame of exactly `len` bytes without holding all of it.
/// Accepts the same frames as [`decode`] and reports the same
/// [`SnapshotError`]. Never reads past `len`. The caller decides whether
/// anything may follow the frame.
///
/// Keys go through a 64 KiB buffer straight into the final packed
/// allocation. A combined diagram's node table is also held, up to ten
/// bytes for each of [`Limits::max_nodes`], while the graph is rebuilt.
/// Because the checksum comes last, allocation and graph construction
/// precede its verification. The limits and structural checks still bound
/// that work, and no set is returned unless the checksum matches.
pub fn decode_from(
    input: impl Read,
    len: usize,
    limits: Limits,
) -> std::result::Result<Set, LoadError> {
    check_len(len, limits)?;
    let mut stream = Stream::new(input, len - 4)?;
    let set = match restore(&mut stream, limits) {
        Err(LoadError::Snapshot(e)) => Err(e),
        other => Ok(other?),
    };
    // Damage often looks like bad structure first. Report it as damage.
    if !stream.verify()? {
        return Err(Checksum.into());
    }
    Ok(set?)
}

fn restore<S: Source>(input: &mut S, limits: Limits) -> std::result::Result<Set, S::Error> {
    let h = header(input, limits)?;
    let Header {
        d, flags, n, tag, ..
    } = h;
    let w = d.width();
    let size = limits.keys(d, n)?;
    let read_levels = |input: &mut S, rule| -> std::result::Result<_, S::Error> {
        if flags & ORDER == 0 {
            return Ok(usual(w, rule));
        }
        let levels = read_order(input, w)?;
        if levels == usual(w, rule) {
            return Err(Invalid.into());
        }
        Ok(levels)
    };
    let base = match tag {
        // These have no variables to order.
        0..=2 if flags & ORDER != 0 => return Err(Invalid.into()),
        0 => None,
        6 => {
            let levels = read_levels(input, None)?;
            let m = u32be(input)?;
            if m == 0 || m > u32::MAX as usize - 2 {
                return Err(Invalid.into());
            }
            limits.budget(d, n, m, true)?;
            let raw = input.records(m)?;
            Some(
                Diagram::restore(d, Order::Custom(&levels), &raw).map_err(|err| match err {
                    crate::Error::Capacity => Limit,
                    _ => Invalid,
                })?,
            )
        }
        _ => {
            let rule = match tag {
                1 => Rule::Empty,
                2 => Rule::Full,
                3 => Rule::Bit(u16be(input)?),
                4 => Rule::OddParity,
                5 => Rule::EqualHalves,
                _ => return Err(Invalid.into()),
            };
            if tag == 5 && !w.is_multiple_of(2) {
                return Err(Invalid.into());
            }
            let levels = read_levels(input, Some(rule))?;
            limits.budget(d, n, rule_size(&levels, rule), false)?;
            Some(Diagram::rule(d, rule, Order::Custom(&levels)).map_err(|_| Invalid)?)
        }
    };
    h.check_size(input.remaining())?;
    let mut raw = Vec::new();
    raw.try_reserve_exact(size).map_err(|_| Limit)?;
    h.visit(input, |key, _, _| {
        raw.extend_from_slice(key);
        Ok(true)
    })?;
    let keys = Packed::checked_bytes(d, raw).map_err(|_| Invalid)?;
    let mut count = match &base {
        None => 0.into(),
        Some(b) => b.count(d).map_err(|_| Invalid)?,
    };
    let inverted = flags & INVERT != 0;
    if inverted {
        count.0 = d.length().0 - count.0;
    }
    let mut set = Set {
        domain: d,
        base: base.map(Arc::new),
        count,
        inverted,
        keys,
    };
    set.count = set.corrected(set.count.clone(), d.all());
    Ok(set)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_sizes_match_their_graphs() {
        for w in 1..=12usize {
            let d = Domain::new(w).unwrap();
            for seed in 0..40 {
                let mut levels = natural(w);
                levels.sort_by_key(|i| (i * 37 + 11) * (seed * 58 + 1) % 101);
                let orders = [Some(levels), Some(natural(w)), paired(w)];
                for levels in orders.into_iter().flatten() {
                    for rule in [
                        Rule::Empty,
                        Rule::Full,
                        Rule::Bit(w - 1),
                        Rule::OddParity,
                        Rule::EqualHalves,
                    ] {
                        if matches!(rule, Rule::EqualHalves) && !w.is_multiple_of(2) {
                            continue;
                        }
                        let g = Diagram::rule(d, rule, Order::Custom(&levels)).unwrap();
                        assert_eq!(rule_size(&levels, rule), g.nodes(), "{rule:?} {levels:?}");
                    }
                }
            }
        }
        assert_eq!(rule_size(&natural(1024), Rule::EqualHalves), usize::MAX);
    }
}

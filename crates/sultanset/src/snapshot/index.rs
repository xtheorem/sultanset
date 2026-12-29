//! Repeated queries on an encoded inventory without restoring its keys.
use super::{FRONT, Header, InventoryView, Limits, LoadError, Result, SnapshotError::*, prefix};
use crate::{Count, Domain, Error};
use std::{borrow::Cow, cmp::Ordering, io::Read, ops::Range, path::Path};

/// Rows between checkpoints when the budget allows it.
const STEP: usize = 32;

#[derive(Clone, Copy, Debug)]
/// Bounds for one [`InventoryIndex`]. Members are never expanded, so there
/// is no expanded size to limit. One key of scratch lives on the stack.
pub struct IndexLimits {
    /// Entire encoded snapshot, including the checksum.
    pub max_bytes: usize,
    /// Checkpoints held besides the snapshot. A smaller budget spaces them
    /// further apart and never causes a refusal. Zero leaves only scans.
    pub max_index_bytes: usize,
}

impl Default for IndexLimits {
    fn default() -> Self {
        Self {
            max_bytes: 64 << 20,
            max_index_bytes: 1 << 20,
        }
    }
}

/// Read-only index over one validated SSNP inventory, owned or borrowed.
///
/// Accepts the plain finite frames that [`InventoryView`] accepts. Rules,
/// complements and combined sets return [`super::SnapshotError::Invalid`].
/// Opening checks the checksum, every key and their order. A frame without
/// front coding is then searched in place and needs no index. A front-coded
/// frame is then read again to record evenly spaced checkpoints. Queries
/// find a checkpoint by binary search, then walk at most one gap of rows.
///
/// ```
/// use sultanset::{AdaptiveSet, Domain, snapshot::{self, IndexLimits, InventoryIndex}};
/// let d = Domain::new(1024)?;
/// let stock = AdaptiveSet::from_u64(d, (0..10_000).map(|i| 3 * i))?;
/// let wire = snapshot::encode_adaptive(&stock, Default::default())?;
/// let index = InventoryIndex::new(&wire, IndexLimits::default())?;
/// assert!(index.contains_u64(2_997)?);
/// assert_eq!(index.count_below(2_997)?, 999.into());
/// assert_eq!(index.select(999), stock.select(999));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct InventoryIndex<'a> {
    bytes: Cow<'a, [u8]>,
    header: Header,
    /// Where the first row starts. The checksum is excluded at the end.
    start: usize,
    end: usize,
    /// Leading bytes shared by every key, held once.
    lead: Vec<u8>,
    /// Rows between checkpoints, the first being row zero.
    step: usize,
    /// Kept bytes of each checkpoint key after the shared ones.
    keys: Vec<u8>,
    /// Payload position just past each checkpoint row.
    after: Vec<usize>,
}

impl std::fmt::Debug for InventoryIndex<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InventoryIndex")
            .field("width", &self.header.d.width())
            .field("len", &self.len())
            .field("encoded_bytes", &self.encoded_bytes())
            .field("index_bytes", &self.index_bytes())
            .finish_non_exhaustive()
    }
}

impl InventoryIndex<'static> {
    /// Read one regular file into memory and index it. The file is refused
    /// by size before it is read. As with [`super::load`], callers must keep
    /// it unchanged during the read. Later changes have no effect.
    pub fn open(
        path: impl AsRef<Path>,
        limits: IndexLimits,
    ) -> std::result::Result<Self, LoadError> {
        let (mut file, len) = super::open_regular(path.as_ref())?;
        super::check_len(len, limits.wire())?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|_| Limit)?;
        bytes.resize(len, 0);
        file.read_exact(&mut bytes)?;
        super::expect_end(&mut file)?;
        Ok(Self::new(bytes, limits)?)
    }
}

impl IndexLimits {
    // The frame bounds the row count, and rows are visited one at a time.
    fn wire(self) -> Limits {
        Limits {
            max_bytes: self.max_bytes,
            max_key_bytes: usize::MAX,
            ..Limits::default()
        }
    }
}

// The greatest key at or before the current row. `row` and `at` say which
// row comes next and where it starts.
struct Cursor {
    row: usize,
    at: usize,
    key: [u8; 128],
}

impl<'a> InventoryIndex<'a> {
    /// Validate a complete frame and index it. Pass a slice to borrow it or
    /// a vector to keep it.
    pub fn new(bytes: impl Into<Cow<'a, [u8]>>, limits: IndexLimits) -> Result<Self> {
        let bytes = bytes.into();
        let view = InventoryView::new(&bytes, limits.wire())?;
        let header = view.header;
        let end = bytes.len() - 4;
        let start = end - view.input.len();
        let mut index = Self {
            bytes,
            header,
            start,
            end,
            lead: Vec::new(),
            step: STEP,
            keys: Vec::new(),
            after: Vec::new(),
        };
        if header.flags & FRONT != 0 {
            index.build(limits.max_index_bytes)?;
        }
        Ok(index)
    }

    fn rows(&self) -> &[u8] {
        &self.bytes[self.start..self.end]
    }

    /// Key bytes stored in the frame. The rest are zero.
    fn kept(&self) -> usize {
        self.header.d.byte_len() - self.header.trim
    }

    // Decode the next row of a front-coded frame.
    fn advance(&self, cursor: &mut Cursor) {
        let kept = self.kept();
        let rows = self.rows();
        let p = rows[cursor.at] as usize;
        let from = cursor.at + 1;
        cursor.at = from + kept - p;
        cursor.key[p..kept].copy_from_slice(&rows[from..cursor.at]);
        cursor.row += 1;
    }

    // Before the first row, whose prefix refers to a zero key.
    fn origin() -> Cursor {
        Cursor {
            row: 0,
            at: 0,
            key: [0; 128],
        }
    }

    fn build(&mut self, budget: usize) -> Result<()> {
        let (n, kept) = (self.header.n, self.kept());
        let mut first = Self::origin();
        self.advance(&mut first);
        // Sorted keys all share what the first and last ones share. A row's
        // prefix byte is exact, so its minimum measures that directly.
        let rows = self.rows();
        let (mut at, mut lead) = (first.at, kept);
        while at < rows.len() {
            let p = rows[at] as usize;
            lead = lead.min(p);
            at += 1 + kept - p;
        }
        let entry = kept - lead + size_of::<usize>();
        let slots = (budget.saturating_sub(lead) / entry).min(n.div_ceil(STEP));
        if slots == 0 {
            return Ok(());
        }
        let step = n.div_ceil(slots).max(STEP);
        let slots = n.div_ceil(step);
        let (mut shared, mut keys, mut after) = (Vec::new(), Vec::new(), Vec::new());
        shared.try_reserve_exact(lead).map_err(|_| Limit)?;
        keys.try_reserve_exact(slots * (kept - lead))
            .map_err(|_| Limit)?;
        after.try_reserve_exact(slots).map_err(|_| Limit)?;
        shared.extend_from_slice(&first.key[..lead]);
        let mut cursor = Self::origin();
        while cursor.row < n {
            self.advance(&mut cursor);
            if (cursor.row - 1).is_multiple_of(step) {
                keys.extend_from_slice(&cursor.key[lead..kept]);
                after.push(cursor.at);
            }
        }
        (self.lead, self.step, self.keys, self.after) = (shared, step, keys, after);
        Ok(())
    }

    fn checkpoint(&self, i: usize) -> &[u8] {
        let width = self.kept() - self.lead.len();
        &self.keys[i * width..][..width]
    }

    /// Members below a valid key, and whether the key is itself a member.
    fn locate(&self, target: &[u8]) -> (usize, bool) {
        let (n, kept) = (self.header.n, self.kept());
        let (head, tail) = target.split_at(kept);
        // An equal stored part is a smaller key if the target has more.
        let more = tail.iter().any(|&b| b != 0);
        let hit = |row| (row + usize::from(more), !more);
        if self.header.flags & FRONT == 0 {
            let rows = self.rows();
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                match rows[mid * kept..][..kept].cmp(head) {
                    Ordering::Less => lo = mid + 1,
                    Ordering::Equal => return hit(mid),
                    Ordering::Greater => hi = mid,
                }
            }
            return (lo, false);
        }
        // `same` counts leading bytes the target shares with the previous
        // key, which never exceeds it.
        let (mut row, mut at, mut same);
        if self.after.is_empty() {
            (row, at, same) = (0, 0, prefix(head, &[0; 128]));
        } else {
            let lead = self.lead.len();
            match self.lead[..].cmp(&head[..lead]) {
                Ordering::Less => return (n, false),
                Ordering::Greater => return (0, false),
                Ordering::Equal => {}
            }
            let rest = &head[lead..];
            let (mut lo, mut hi) = (0, self.after.len());
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if self.checkpoint(mid) <= rest {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            let Some(i) = lo.checked_sub(1) else {
                return (0, false);
            };
            same = lead + prefix(self.checkpoint(i), rest);
            (row, at) = (i * self.step, self.after[i]);
            if same == kept {
                return hit(row);
            }
            row += 1;
        }
        // Prefix lengths are exact. A row that shares more with its
        // predecessor than the target does is still below the target. One
        // that shares less is above it. Only a tie needs its bytes read.
        let rows = self.rows();
        while row < n {
            let p = rows[at] as usize;
            let suffix = &rows[at + 1..][..kept - p];
            if p < same {
                break;
            }
            if p == same {
                let more = prefix(suffix, &head[p..]);
                same += more;
                if same == kept {
                    return hit(row);
                }
                if suffix[more] > head[same] {
                    break;
                }
            }
            at += 1 + suffix.len();
            row += 1;
        }
        (row, false)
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

    /// Length of the snapshot, including its header and checksum.
    pub fn encoded_bytes(&self) -> usize {
        self.bytes.len()
    }

    /// Checkpoint capacity held besides the snapshot. Zero for a frame
    /// without front coding.
    pub fn index_bytes(&self) -> usize {
        self.lead.capacity() + self.keys.capacity() + self.after.capacity() * size_of::<usize>()
    }

    /// Membership of one fixed-width big-endian key. Does not allocate.
    pub fn contains_bytes(&self, key: &[u8]) -> std::result::Result<bool, Error> {
        self.header.d.check(key)?;
        Ok(self.locate(key).1)
    }

    /// Membership of an ordinary integer. A value outside the domain is
    /// [`Error::OutOfDomain`].
    pub fn contains_u64(&self, value: u64) -> std::result::Result<bool, Error> {
        self.header
            .d
            .with_u64(value, |key| self.contains_bytes(key))
    }

    /// Number of members below one fixed-width big-endian key.
    pub fn rank_bytes(&self, key: &[u8]) -> std::result::Result<usize, Error> {
        self.header.d.check(key)?;
        Ok(self.locate(key).0)
    }

    /// Number of members strictly below `end`. The domain length is valid.
    pub fn count_below(&self, end: impl Into<Count>) -> std::result::Result<Count, Error> {
        let (end, length) = (end.into(), self.header.d.length());
        let n = match end.cmp(&length) {
            Ordering::Greater => return Err(Error::InvalidWindow),
            Ordering::Equal => self.len(),
            Ordering::Less => self.locate(&end.key(self.header.d.byte_len())).0,
        };
        Ok((n as u64).into())
    }

    /// Count members in a half-open numeric window. Reversed endpoints or
    /// one above the domain length are [`Error::InvalidWindow`].
    pub fn range_count<T: Into<Count>>(
        &self,
        range: Range<T>,
    ) -> std::result::Result<Count, Error> {
        let window = self.header.d.window(range)?;
        if window.start == window.end {
            return Ok(0.into());
        }
        let below = self.count_below(window.start)?;
        Ok(Count(self.count_below(window.end)?.0 - below.0))
    }

    /// Return the zero-based member in ascending order, or `None` past the end.
    pub fn select(&self, index: impl Into<Count>) -> Option<Vec<u8>> {
        let i = index.into().try_usize().ok().filter(|&i| i < self.len())?;
        let kept = self.kept();
        let mut out = vec![0; self.header.d.byte_len()];
        if self.header.flags & FRONT == 0 {
            out[..kept].copy_from_slice(&self.rows()[i * kept..][..kept]);
            return Some(out);
        }
        let mut cursor = Self::origin();
        if !self.after.is_empty() {
            let (slot, lead) = (i / self.step, self.lead.len());
            cursor.key[..lead].copy_from_slice(&self.lead);
            cursor.key[lead..kept].copy_from_slice(self.checkpoint(slot));
            (cursor.row, cursor.at) = (slot * self.step + 1, self.after[slot]);
        }
        while cursor.row <= i {
            self.advance(&mut cursor);
        }
        out[..kept].copy_from_slice(&cursor.key[..kept]);
        Some(out)
    }
}

use crate::{Domain, Error};
use std::cmp::Ordering;

/// Slot numbers per block.
const BLOCK: usize = 256;
/// Fewest members in each block while there are three or more blocks.
const LOW: usize = 160;
/// Fewest members in each block while there are exactly two.
const PAIR_LOW: usize = 64;
/// Two blocks holding at most this many members become one when either
/// falls below `PAIR_LOW`.
const PAIR_MERGE: usize = 192;
/// Most slot numbers one edit redistributes: three blocks after a removal
/// left one of them with `LOW - 1`. An insertion handles 2 * BLOCK + 1.
const WINDOW: usize = 2 * BLOCK + LOW - 1;
/// Workspace words per block besides its slot numbers.
const HEADER: usize = 3;

// Each way of redistributing members must leave every block within bounds.
const _: () = {
    // One full block and a new key become two blocks.
    assert!(BLOCK.div_ceil(2) >= PAIR_LOW);
    // Two full blocks and a new key become three.
    assert!((2 * BLOCK + 1) / 3 >= LOW && 2 * BLOCK < WINDOW);
    // Three blocks holding fewer than 3 * LOW members become two.
    assert!(3 * LOW - 1 <= 2 * BLOCK && (3 * LOW - 1) / 2 >= PAIR_LOW);
    assert!((3 * LOW - 1) / 2 >= LOW);
    // Two sparse blocks become one or share their members evenly.
    assert!(PAIR_MERGE <= BLOCK && PAIR_MERGE.div_ceil(2) >= PAIR_LOW);
    assert!(PAIR_LOW > 0 && PAIR_LOW <= LOW);
};

/// A mutable exact set in fixed storage that edits small blocks of slot
/// numbers.
///
/// Each of the `capacity` slots holds one fixed-width big-endian key, and an
/// edit never moves a key. Blocks of up to 256 `u32` slot numbers keep the
/// members in order, and a small directory keeps the blocks in order.
/// [`RegionalFixedSet::new`] allocates two arrays once and
/// [`RegionalFixedSet::from_buffers`] borrows them from the caller. After
/// construction no method allocates, resizes or starts a worker, including
/// when it returns an error. Any members of the domain fit, up to the
/// capacity, however their keys are distributed.
///
/// # Storage and movement
///
/// For capacity C and keys of S bytes, the key storage takes C * S bytes. The
/// workspace takes [`workspace_words`](Self::workspace_words) * 4 bytes:
/// 4 * C + 12 for a capacity of 1 through 256, below 8.1 * C above that and
/// about 6.5 * C for large capacities.
///
/// [`IndexedFixedSet`](crate::IndexedFixedSet) needs only 4 * C bytes, but an
/// edit there can shift all of them. Here, with D the number of blocks in use
/// (at most C / 160 + 1), one edit writes at most the following:
///
/// - One key, or a link of up to 4 bytes into a freed slot.
/// - Usually up to 256 slot numbers, to shift one block. An edit that finds a
///   block full or leaves it too small instead shares out the members of two
///   or three neighboring blocks. Copying them to the stack, making room for
///   the new one there and copying them back writes at most 1,537 slot
///   numbers (about 6 KiB), after clearing 2,684 bytes of stack.
/// - The size and 4-byte head of each block it touches, at most three.
/// - Up to 8 * D bytes of directory, only when a block is added or dropped.
/// - Up to 4 * D bytes of directory, each word read from a different key. This
///   happens at most once per edit, only when a new smallest or largest key
///   shortens the prefix shared by all members or when adding a block finds
///   that this prefix has grown.
///
/// Searching also reads keys: a binary search over the directory reads one
/// only where its cached 4-byte heads tie, and one within a block reads at
/// most 9. Block sizes follow fixed rules, but some histories can make nearby
/// edits redistribute blocks repeatedly, so the bounds above apply to every
/// edit separately. They bound work, not elapsed time.
///
/// Every key is checked against the [`Domain`] before anything else, so an
/// invalid key is reported as such even when the set is full. A failed call
/// leaves the set unchanged.
///
/// ```
/// use sultanset::{Domain, Error, RegionalFixedSet};
/// let domain = Domain::with_len(9, 300)?;
/// let mut set = RegionalFixedSet::new(domain, 2)?;
/// assert!(set.insert(&[1, 43])?);
/// assert!(set.insert(&[0, 7])?);
/// assert!(set.keys().eq([[0, 7], [1, 43]]));
/// assert_eq!(set.insert(&[0, 9]), Err(Error::Capacity));
/// assert!(!set.insert(&[0, 7])?); // already present, so it still fits
/// assert!(set.remove(&[1, 43])?);
/// assert!(set.insert(&[0, 9])?);
/// let mut sorted = [0; 4];
/// assert_eq!(set.write_sorted(&mut sorted)?, 4);
/// assert_eq!(sorted, [0, 7, 0, 9]);
/// # Ok::<(), Error>(())
/// ```
// Invariants. `max` is `max_blocks(capacity)` and `blocks` is at most `max`.
//
// Workspace: `max` heads, `max` directory entries, `max` counts, then `max`
// blocks of `BLOCK` slot numbers. A sole block is cut to `capacity` numbers.
//
// 1. The directory is always a permutation of every block number. Its first
//    `blocks` entries are in use, in key order. The rest are free.
// 2. Counts are indexed by block number. When `len > 0` the counts in use sum
//    to `len` and each is at least 1, `PAIR_LOW` or `LOW` for one, two or more
//    blocks. When `len == 0` there is at most one block and its count is stale.
// 3. All members share their first `prefix` bytes, and `prefix` is 0 unless
//    there are two or more blocks.
// 4. For 1 <= i < blocks, head i is the tag at `prefix` of the first key in
//    the i-th block. Heads therefore never decrease. Head 0 is unused.
// 5. Slots below `fresh` hold members or are free. The `fresh - len` free ones
//    form a list from `free`, linked through their first key bytes.
//
// Capacity: only two neighboring full blocks split into three, so with
// k >= 2 blocks the set held at least 2 * BLOCK + (k - 2) * LOW members and
// room for one more. Hence k + 1 <= 3 + (capacity - 1 - 2 * BLOCK) / LOW,
// which is what `max_blocks` reserves. No key distribution can exceed it.
pub struct RegionalFixedSet<K = Vec<u8>, W = Vec<u32>> {
    domain: Domain,
    capacity: usize,
    len: usize,
    blocks: usize,
    prefix: usize,
    fresh: usize,
    free: u32,
    keys: K,
    workspace: W,
}

impl RegionalFixedSet {
    /// Number of `u32` words that [`from_buffers`](Self::from_buffers) needs
    /// for a capacity, whatever the domain.
    ///
    /// Returns [`Error::Capacity`] if the capacity exceeds [`u32::MAX`] or
    /// the size overflows.
    ///
    /// ```
    /// use sultanset::{Error, RegionalFixedSet};
    /// assert_eq!(RegionalFixedSet::workspace_words(0)?, 0);
    /// assert_eq!(RegionalFixedSet::workspace_words(100)?, 103);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn workspace_words(capacity: usize) -> Result<usize, Error> {
        u32::try_from(capacity).map_err(|_| Error::Capacity)?;
        if capacity <= BLOCK {
            return Ok(max_blocks(capacity) * HEADER + capacity);
        }
        max_blocks(capacity)
            .checked_mul(HEADER + BLOCK)
            .ok_or(Error::Capacity)
    }

    /// Allocate storage for exactly `capacity` keys and start empty.
    ///
    /// A capacity of zero is valid, as is one above the domain length.
    /// Returns [`Error::Capacity`] if the capacity exceeds [`u32::MAX`], a
    /// size overflows or an allocation is refused.
    pub fn new(domain: Domain, capacity: usize) -> Result<Self, Error> {
        let words = Self::workspace_words(capacity)?;
        let size = capacity
            .checked_mul(domain.byte_len())
            .ok_or(Error::Capacity)?;
        let mut keys = Vec::new();
        keys.try_reserve_exact(size).map_err(|_| Error::Capacity)?;
        let mut workspace = Vec::new();
        workspace
            .try_reserve_exact(words)
            .map_err(|_| Error::Capacity)?;
        keys.resize(size, 0);
        workspace.resize(words, 0);
        Ok(Self::empty(domain, capacity, keys, workspace))
    }
}

impl<'k, 'w> RegionalFixedSet<&'k mut [u8], &'w mut [u32]> {
    /// Borrow storage from the caller and start empty.
    ///
    /// The capacity is `keys.len()` / [`Domain::byte_len`]. Returns
    /// [`Error::WrongLength`] unless `keys` holds whole keys and `workspace`
    /// has exactly the number of words that
    /// [`workspace_words`](RegionalFixedSet::workspace_words) returns for that
    /// capacity. Its errors are passed on. Neither buffer is written on an
    /// error.
    ///
    /// Existing contents are ignored. This call writes one word per block, so
    /// it takes time proportional to the capacity / 160. Later edits use both
    /// buffers freely. Their contents are unspecified once the set is
    /// dropped, so export the members first.
    ///
    /// ```
    /// use sultanset::{Domain, Error, RegionalFixedSet};
    /// let domain = Domain::new(1024)?;
    /// let mut keys = [0; 4 * 128];
    /// let mut workspace = vec![0; RegionalFixedSet::workspace_words(4)?];
    /// let mut set = RegionalFixedSet::from_buffers(domain, &mut keys, &mut workspace)?;
    /// assert!(set.insert(&[0x55; 128])?);
    /// assert_eq!((set.len(), set.capacity()), (1, 4));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn from_buffers(
        domain: Domain,
        keys: &'k mut [u8],
        workspace: &'w mut [u32],
    ) -> Result<Self, Error> {
        let stride = domain.byte_len();
        if !keys.len().is_multiple_of(stride) {
            return Err(Error::WrongLength);
        }
        let capacity = keys.len() / stride;
        if workspace.len() != RegionalFixedSet::workspace_words(capacity)? {
            return Err(Error::WrongLength);
        }
        Ok(Self::empty(domain, capacity, keys, workspace))
    }
}

impl<K, W> RegionalFixedSet<K, W> {
    /// The width and logical length shared by all members.
    pub fn domain(&self) -> Domain {
        self.domain
    }

    /// Number of members.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the set has no members.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Largest number of members the storage can hold.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Remove every member in constant time. The capacity is unchanged and
    /// the old key bytes stay in the buffer until overwritten.
    pub fn clear(&mut self) {
        self.len = 0;
        self.blocks = self.capacity.min(1);
        self.prefix = 0;
        self.fresh = 0;
        self.free = 0;
    }
}

impl<K, W: AsRef<[u32]>> RegionalFixedSet<K, W> {
    fn index(&self) -> Index<'_> {
        let max = max_blocks(self.capacity);
        let (heads, rest) = self.workspace.as_ref().split_at(max);
        let (directory, rest) = rest.split_at(max);
        let (counts, pool) = rest.split_at(max);
        Index {
            heads: &heads[..self.blocks],
            directory: &directory[..self.blocks],
            counts,
            pool,
        }
    }
}

impl<K: AsRef<[u8]>, W: AsRef<[u32]>> RegionalFixedSet<K, W> {
    /// Iterate over the members in increasing order without allocating.
    ///
    /// Each item borrows [`Domain::byte_len`] bytes from the key storage.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &[u8]> {
        Keys {
            keys: self.keys.as_ref(),
            stride: self.domain.byte_len(),
            index: self.index(),
            next: 0,
            block: [].iter(),
            remaining: self.len,
        }
    }

    /// Copy the members to the front of `output` as strictly increasing,
    /// concatenated keys and return the number of bytes written.
    ///
    /// That number is [`len`](Self::len) * [`Domain::byte_len`]. Any output
    /// beyond it is left untouched. Returns [`Error::OutputLimit`] without
    /// writing anything if `output` is shorter.
    pub fn write_sorted(&self, output: &mut [u8]) -> Result<usize, Error> {
        let stride = self.domain.byte_len();
        // At most the size of the key storage, so this cannot overflow.
        let size = self.len * stride;
        let output = output.get_mut(..size).ok_or(Error::OutputLimit)?;
        // Copies of a constant size compile to plain loads and stores.
        match stride {
            4 => self.gather::<4>(output),
            8 => self.gather::<8>(output),
            16 => self.gather::<16>(output),
            32 => self.gather::<32>(output),
            64 => self.gather::<64>(output),
            128 => self.gather::<128>(output),
            _ => {
                for (target, key) in output.chunks_exact_mut(stride).zip(self.keys()) {
                    target.copy_from_slice(key);
                }
            }
        }
        Ok(size)
    }

    /// Copy every member of `N` bytes to `output`, which has room for each.
    fn gather<const N: usize>(&self, output: &mut [u8]) {
        if self.len == 0 {
            return;
        }
        let index = self.index();
        let (slots, _) = self.keys.as_ref().as_chunks::<N>();
        let (mut targets, _) = output.as_chunks_mut::<N>();
        for position in 0..self.blocks {
            let block = index.block(position);
            let (front, rest) = targets.split_at_mut(block.len());
            for (target, &slot) in front.iter_mut().zip(block) {
                *target = slots[slot as usize];
            }
            targets = rest;
        }
    }

    /// Validate a fixed-width big-endian key and check membership.
    pub fn contains_bytes(&self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        Ok(self.search(key).is_ok())
    }

    /// Find a checked key, or where to insert it, as a directory position and
    /// an offset in that block.
    fn search(&self, key: &[u8]) -> Result<(usize, usize), (usize, usize)> {
        if self.len == 0 {
            return Err((0, 0));
        }
        let (keys, stride, index) = (self.keys.as_ref(), key.len(), self.index());
        let mut position = 0;
        if self.blocks > 1 {
            if self.prefix > 0 {
                let first = at(keys, stride, index.block(0)[0]);
                match key[..self.prefix].cmp(&first[..self.prefix]) {
                    Ordering::Less => return Err((0, 0)),
                    Ordering::Greater => return Err(index.end()),
                    Ordering::Equal => {}
                }
            }
            // Count the later blocks that start at or below the key. Only
            // blocks whose cached head ties with the key need a key read.
            let target = tag(key, self.prefix);
            let heads = &index.heads[1..];
            position = heads.partition_point(|&head| head < target);
            if heads.get(position) == Some(&target) {
                let ties = heads[position..].partition_point(|&head| head == target);
                position += index.directory[position + 1..][..ties].partition_point(|&block| {
                    at(keys, stride, index.pool[block as usize * BLOCK]) <= key
                });
            }
        }
        match search(keys, index.block(position), key, self.prefix) {
            Ok(offset) => Ok((position, offset)),
            Err(offset) => Err((position, offset)),
        }
    }

    /// Key at the start of the first block. The set must not be empty.
    fn smallest(&self) -> &[u8] {
        let slot = self.index().block(0)[0];
        at(self.keys.as_ref(), self.domain.byte_len(), slot)
    }

    /// Key at the end of the last block. The set must not be empty.
    fn largest(&self) -> &[u8] {
        let index = self.index();
        let (position, count) = index.end();
        let slot = index.block(position)[count - 1];
        at(self.keys.as_ref(), self.domain.byte_len(), slot)
    }
}

impl<K, W> RegionalFixedSet<K, W>
where
    K: AsRef<[u8]> + AsMut<[u8]>,
    W: AsRef<[u32]> + AsMut<[u32]>,
{
    /// Wrap storage whose sizes have been checked.
    fn empty(domain: Domain, capacity: usize, keys: K, mut workspace: W) -> Self {
        let max = max_blocks(capacity);
        for (entry, block) in workspace.as_mut()[max..2 * max].iter_mut().zip(0..) {
            *entry = block;
        }
        Self {
            domain,
            capacity,
            len: 0,
            blocks: capacity.min(1),
            prefix: 0,
            fresh: 0,
            free: 0,
            keys,
            workspace,
        }
    }

    /// Add a key and report whether it was absent.
    ///
    /// Returns [`Error::Capacity`] for an absent key when the set is full.
    /// A key that is already present returns `Ok(false)` even then.
    pub fn insert(&mut self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        // Ascending input appends without a search.
        let found = if self.len > 0 && self.largest() < key {
            Err(self.index().end())
        } else {
            self.search(key)
        };
        let Err((position, offset)) = found else {
            return Ok(false);
        };
        if self.len == self.capacity {
            return Err(Error::Capacity);
        }
        // Only a new smallest or largest key can shorten the shared prefix.
        if self.prefix > 0
            && ((position, offset) == (0, 0) || (position, offset) == self.index().end())
        {
            let shared = common_prefix(key, self.smallest(), 0);
            if shared < self.prefix {
                self.prefix = shared;
                self.refresh_heads();
            }
        }
        let slot = self.take_slot(key);
        let max = max_blocks(self.capacity);
        let words = self.workspace.as_mut();
        let block = words[max + position] as usize;
        // The count is stale in an empty set.
        let count = if self.len == 0 {
            0
        } else {
            words[2 * max + block] as usize
        };
        self.len += 1;
        if count == BLOCK {
            self.split(position, offset, slot);
        } else {
            let start = HEADER * max + block * BLOCK + offset;
            words.copy_within(start..start + count - offset, start + 1);
            words[start] = slot;
            words[2 * max + block] = count as u32 + 1;
        }
        Ok(true)
    }

    /// Remove a key and report whether it was present. Its slot becomes the
    /// next one to be reused, which overwrites up to four of its bytes.
    pub fn remove(&mut self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        let Ok((position, offset)) = self.search(key) else {
            return Ok(false);
        };
        let max = max_blocks(self.capacity);
        let words = self.workspace.as_mut();
        let block = words[max + position] as usize;
        let count = words[2 * max + block] as usize - 1;
        let start = HEADER * max + block * BLOCK;
        let slot = words[start + offset];
        words.copy_within(start + offset + 1..=start + count, start + offset);
        words[2 * max + block] = count as u32;
        self.len -= 1;
        self.release_slot(slot);
        let low = match self.blocks {
            1 => 0,
            2 => PAIR_LOW,
            _ => LOW,
        };
        if count < low {
            self.refill(position);
        } else if offset == 0 && position > 0 {
            let words = self.workspace.as_mut();
            let first = at(self.keys.as_ref(), key.len(), words[start]);
            words[position] = tag(first, self.prefix);
        }
        Ok(true)
    }

    /// Set the membership of a key and report whether it changed. This is
    /// [`insert`](Self::insert) for `true` and [`remove`](Self::remove) for
    /// `false`.
    pub fn assign(&mut self, key: &[u8], member: bool) -> Result<bool, Error> {
        if member {
            self.insert(key)
        } else {
            self.remove(key)
        }
    }

    /// Store a key in a free slot. The caller has checked that one exists.
    fn take_slot(&mut self, key: &[u8]) -> u32 {
        let slot = if self.fresh == self.len {
            self.fresh += 1;
            (self.fresh - 1) as u32
        } else {
            let slot = self.free;
            self.free = tag(at(self.keys.as_ref(), key.len(), slot), 0) >> link_shift(key.len());
            slot
        };
        let start = slot as usize * key.len();
        self.keys.as_mut()[start..][..key.len()].copy_from_slice(key);
        slot
    }

    /// Put a slot at the head of the free list.
    ///
    /// The link takes the first four key bytes, or all of a shorter key.
    /// It always fits. Fresh slots are taken only when none is free, so slot
    /// numbers stay below the largest `len` so far, which is at most the
    /// 256^S addresses of S bytes. The last link in the list is never followed.
    fn release_slot(&mut self, slot: u32) {
        let stride = self.domain.byte_len();
        let link = (self.free << link_shift(stride)).to_be_bytes();
        let start = slot as usize * stride;
        let size = stride.min(4);
        self.keys.as_mut()[start..][..size].copy_from_slice(&link[..size]);
        self.free = slot;
    }

    /// Insert into a full block. `len` already counts the new member.
    #[cold]
    fn split(&mut self, position: usize, offset: usize, slot: u32) {
        let index = self.index();
        let count = |position| index.block(position).len();
        // The emptier neighbor takes some members if it has any room.
        let left = position.checked_sub(1);
        let right = Some(position + 1).filter(|&right| right < self.blocks);
        let neighbor = left.into_iter().chain(right).min_by_key(|&p| count(p));
        let Some(neighbor) = neighbor else {
            return self.spread(0, 1, 2, Some((offset, slot)));
        };
        let first = position.min(neighbor);
        let rank = offset + if first < position { count(first) } else { 0 };
        let after = if count(neighbor) == BLOCK { 3 } else { 2 };
        self.spread(first, 2, after, Some((rank, slot)));
    }

    /// Restore the size limits after a removal left a block too small.
    #[cold]
    fn refill(&mut self, position: usize) {
        let index = self.index();
        if self.blocks == 2 {
            let after = if self.len <= PAIR_MERGE { 1 } else { 2 };
            return self.spread(0, 2, after, None);
        }
        let first = position.saturating_sub(1).min(self.blocks - 3);
        let total: usize = (first..first + 3).map(|p| index.block(p).len()).sum();
        let after = if total < 3 * LOW { 2 } else { 3 };
        self.spread(first, 3, after, None);
    }

    /// Share the members of `before` blocks from directory position `first`
    /// evenly among `after`, which differs by at most one. `extra` is a slot
    /// to insert and its rank among those members.
    fn spread(&mut self, first: usize, before: usize, after: usize, extra: Option<(usize, u32)>) {
        let mut held = [0; WINDOW];
        let mut total = 0;
        let index = self.index();
        for position in first..first + before {
            let block = index.block(position);
            held[total..][..block.len()].copy_from_slice(block);
            total += block.len();
        }
        if let Some((rank, slot)) = extra {
            held.copy_within(rank..total, rank + 1);
            held[rank] = slot;
            total += 1;
        }

        let max = max_blocks(self.capacity);
        let (stride, blocks) = (self.domain.byte_len(), self.blocks);
        let (heads, rest) = self.workspace.as_mut().split_at_mut(max);
        let (directory, rest) = rest.split_at_mut(max);
        let (counts, pool) = rest.split_at_mut(max);
        if after > before {
            // The first free block joins behind the others.
            let new = first + before;
            directory[new..=blocks].rotate_right(1);
            heads.copy_within(new..blocks, new + 1);
            self.blocks += 1;
        } else if after < before {
            let old = first + after;
            directory[old..blocks].rotate_left(1);
            heads.copy_within(old + 1..blocks, old);
            self.blocks -= 1;
            if self.blocks == 1 {
                self.prefix = 0;
            }
        }
        let mut rest = &held[..total];
        for i in 0..after {
            let (part, tail) = rest.split_at(rest.len() / (after - i));
            rest = tail;
            let block = directory[first + i] as usize;
            pool[block * BLOCK..][..part.len()].copy_from_slice(part);
            counts[block] = part.len() as u32;
            // Unused in the first block, but harmless.
            heads[first + i] = tag(at(self.keys.as_ref(), stride, part[0]), self.prefix);
        }

        if after > before {
            let shared = common_prefix(self.smallest(), self.largest(), 0);
            // A tag needs four bytes after the prefix if the key has them.
            let shared = shared.min(stride.saturating_sub(4));
            if shared > self.prefix {
                self.prefix = shared;
                self.refresh_heads();
            }
        }
    }

    /// Recompute every head after the shared prefix changed.
    #[cold]
    fn refresh_heads(&mut self) {
        let max = max_blocks(self.capacity);
        let (heads, rest) = self.workspace.as_mut().split_at_mut(max);
        let (directory, rest) = rest.split_at(max);
        let pool = &rest[max..];
        let (keys, stride) = (self.keys.as_ref(), self.domain.byte_len());
        for (head, &block) in heads.iter_mut().zip(&directory[..self.blocks]) {
            *head = tag(at(keys, stride, pool[block as usize * BLOCK]), self.prefix);
        }
    }
}

impl<K, W> std::fmt::Debug for RegionalFixedSet<K, W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegionalFixedSet")
            .field("width", &self.domain.width())
            .field("len", &self.len)
            .field("capacity", &self.capacity)
            .finish_non_exhaustive()
    }
}

/// The parts of the workspace. Heads and directory are cut to the blocks in
/// use. Counts and the pool are indexed by block number.
#[derive(Clone, Copy)]
struct Index<'a> {
    heads: &'a [u32],
    directory: &'a [u32],
    counts: &'a [u32],
    pool: &'a [u32],
}

impl<'a> Index<'a> {
    /// Slot numbers of one block in key order. The set must not be empty.
    fn block(&self, position: usize) -> &'a [u32] {
        let block = self.directory[position] as usize;
        &self.pool[block * BLOCK..][..self.counts[block] as usize]
    }

    /// Position after the largest member. The set must not be empty.
    fn end(&self) -> (usize, usize) {
        let last = self.directory.len() - 1;
        (last, self.block(last).len())
    }
}

struct Keys<'a> {
    keys: &'a [u8],
    stride: usize,
    index: Index<'a>,
    /// Directory position of the block after `block`.
    next: usize,
    block: std::slice::Iter<'a, u32>,
    remaining: usize,
}

impl<'a> Iterator for Keys<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        // Leaves the stale count of an empty set unread.
        self.remaining = self.remaining.checked_sub(1)?;
        let slot = match self.block.next() {
            Some(slot) => slot,
            None => {
                // No block in use is empty.
                self.block = self.index.block(self.next).iter();
                self.next += 1;
                self.block.next()?
            }
        };
        Some(at(self.keys, self.stride, *slot))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl ExactSizeIterator for Keys<'_> {}

/// Most blocks that a set of this capacity can ever use at once.
fn max_blocks(capacity: usize) -> usize {
    if capacity <= 2 * BLOCK {
        capacity.div_ceil(BLOCK)
    } else {
        3 + (capacity - 1 - 2 * BLOCK) / LOW
    }
}

/// The key stored in a slot.
fn at(keys: &[u8], stride: usize, slot: u32) -> &[u8] {
    &keys[slot as usize * stride..][..stride]
}

/// Four key bytes from `start` as a big-endian integer. A key shorter than
/// four bytes is padded with zeros after its last byte.
fn tag(key: &[u8], start: usize) -> u32 {
    match key[start..].first_chunk() {
        Some(&bytes) => u32::from_be_bytes(bytes),
        None => {
            let mut bytes = [0; 4];
            bytes[..key.len() - start].copy_from_slice(&key[start..]);
            u32::from_be_bytes(bytes)
        }
    }
}

/// Unused low bits of a free-list link in a slot of `stride` bytes.
fn link_shift(stride: usize) -> u32 {
    32 - 8 * stride.min(4) as u32
}

/// Length of the common prefix of two equally long keys that agree on their
/// first `known` bytes.
fn common_prefix(a: &[u8], b: &[u8], known: usize) -> usize {
    let (a_words, a_tail) = a[known..].as_chunks::<8>();
    let (b_words, b_tail) = b[known..].as_chunks::<8>();
    let mut length = known;
    for (&a, &b) in a_words.iter().zip(b_words) {
        let difference = u64::from_be_bytes(a) ^ u64::from_be_bytes(b);
        if difference != 0 {
            return length + difference.leading_zeros() as usize / 8;
        }
        length += 8;
    }
    let tail = a_tail.iter().zip(b_tail);
    length + tail.take_while(|(a, b)| a == b).count()
}

/// Search the sorted slot numbers in `block` for a key that agrees with all
/// of their keys on the first `known` bytes.
fn search(keys: &[u8], block: &[u32], key: &[u8], known: usize) -> Result<usize, usize> {
    match key.len() {
        4 => {
            let target = u32::from_be_bytes(key.try_into().unwrap());
            let (slots, _) = keys.as_chunks::<4>();
            block.binary_search_by_key(&target, |&slot| u32::from_be_bytes(slots[slot as usize]))
        }
        8 => {
            let target = u64::from_be_bytes(key.try_into().unwrap());
            let (slots, _) = keys.as_chunks::<8>();
            block.binary_search_by_key(&target, |&slot| u64::from_be_bytes(slots[slot as usize]))
        }
        stride => {
            // Every key between two others shares their common prefix, so the
            // bytes that match both ends of the range need no second look.
            let (mut low, mut high) = (0, block.len());
            let (mut low_known, mut high_known) = (known, known);
            while low < high {
                let middle = low + (high - low) / 2;
                let other = at(keys, stride, block[middle]);
                let shared = common_prefix(key, other, low_known.min(high_known));
                if shared == stride {
                    return Ok(middle);
                }
                if other[shared] < key[shared] {
                    (low, low_known) = (middle + 1, shared);
                } else {
                    (high, high_known) = (middle, shared);
                }
            }
            Err(low)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    type Model = BTreeSet<Vec<u8>>;

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((z ^ (z >> 31)) % n as u64) as usize
        }

        fn shuffle<T>(&mut self, items: &mut [T]) {
            for i in (1..items.len()).rev() {
                items.swap(i, self.below(i + 1));
            }
        }
    }

    /// Check every invariant listed above the struct.
    fn audit<K: AsRef<[u8]>, W: AsRef<[u32]>>(set: &RegionalFixedSet<K, W>) {
        let max = max_blocks(set.capacity);
        let (keys, stride) = (set.keys.as_ref(), set.domain.byte_len());
        let words = set.workspace.as_ref();
        assert_eq!(
            Ok(words.len()),
            RegionalFixedSet::workspace_words(set.capacity)
        );
        assert_eq!(keys.len(), set.capacity * stride);
        assert!(set.len <= set.fresh && set.fresh <= set.capacity);
        assert!(set.blocks <= max && set.blocks >= set.capacity.min(1));
        let mut directory = words[max..2 * max].to_vec();
        directory.sort_unstable();
        assert!(directory.into_iter().eq(0..max as u32));

        let mut slots = Vec::new();
        if set.len > 0 {
            let index = set.index();
            let low = [1, PAIR_LOW, LOW][set.blocks.min(3) - 1];
            for position in 0..set.blocks {
                let block = index.block(position);
                assert!((low..=BLOCK).contains(&block.len()));
                if position > 0 {
                    let first = at(keys, stride, block[0]);
                    assert_eq!(index.heads[position], tag(first, set.prefix));
                }
                slots.extend_from_slice(block);
            }
        } else {
            assert!(set.blocks <= 1);
        }
        assert_eq!(slots.len(), set.len);
        assert!(set.blocks > 1 || set.prefix == 0);
        assert!(set.prefix <= stride.saturating_sub(4));
        for pair in slots.windows(2) {
            let [a, b] = [pair[0], pair[1]].map(|slot| at(keys, stride, slot));
            assert!(a < b);
            assert_eq!(a[..set.prefix], b[..set.prefix]);
        }
        let mut free = set.free;
        for _ in set.len..set.fresh {
            slots.push(free);
            free = tag(at(keys, stride, free), 0) >> link_shift(stride);
        }
        slots.sort_unstable();
        assert!(slots.into_iter().eq(0..set.fresh as u32));
    }

    /// Audit the set and compare every read with the model.
    fn check<K: AsRef<[u8]>, W: AsRef<[u32]>>(set: &RegionalFixedSet<K, W>, model: &Model) {
        audit(set);
        assert_eq!(set.len(), model.len());
        assert_eq!(set.is_empty(), model.is_empty());
        let mut keys = set.keys();
        for (left, key) in (1..=model.len()).rev().zip(model) {
            assert_eq!(keys.len(), left);
            assert_eq!(keys.next(), Some(&key[..]));
        }
        assert_eq!((keys.len(), keys.next(), keys.next()), (0, None, None));
        let sorted: Vec<u8> = model.iter().flatten().copied().collect();
        // The tail beyond the members must survive.
        let mut output = vec![0xa5; sorted.len() + 3];
        assert_eq!(set.write_sorted(&mut output), Ok(sorted.len()));
        assert_eq!(output[..sorted.len()], sorted);
        assert_eq!(output[sorted.len()..], [0xa5; 3]);
        if let Some(short) = sorted.len().checked_sub(1) {
            let mut output = vec![0xa5; short];
            assert_eq!(set.write_sorted(&mut output), Err(Error::OutputLimit));
            assert!(output.iter().all(|&byte| byte == 0xa5));
        }
    }

    /// Replay `steps` edits in phases that mostly fill, then mostly drain,
    /// against a `BTreeSet` with the same limit.
    fn replay<K, W>(
        mut set: RegionalFixedSet<K, W>,
        pool: &[Vec<u8>],
        steps: usize,
        every: usize,
        rng: &mut Rng,
    ) where
        K: AsRef<[u8]> + AsMut<[u8]>,
        W: AsRef<[u32]> + AsMut<[u32]>,
    {
        let mut model = Model::new();
        let mut refused = 0;
        for step in 0..steps {
            let key = &pool[rng.below(pool.len())];
            let filling = (step * 8 / steps).is_multiple_of(2);
            let member = (rng.below(8) != 0) == filling;
            let expected = if !member {
                Ok(model.remove(key))
            } else if !model.contains(key) && model.len() == set.capacity() {
                refused += 1;
                Err(Error::Capacity)
            } else {
                Ok(model.insert(key.clone()))
            };
            let actual = match rng.below(2) {
                0 => set.assign(key, member),
                _ if member => set.insert(key),
                _ => set.remove(key),
            };
            assert_eq!(actual, expected);
            assert_eq!(set.contains_bytes(key), Ok(model.contains(key)));
            let other = &pool[rng.below(pool.len())];
            assert_eq!(set.contains_bytes(other), Ok(model.contains(other)));
            if step % every == 0 {
                check(&set, &model);
            }
            if step == steps * 5 / 8 {
                set.clear();
                model.clear();
                check(&set, &model);
            }
        }
        check(&set, &model);
        assert!(refused > 0);
    }

    /// Replay on owned storage, then on borrowed buffers with stale contents.
    fn replay_both(domain: Domain, capacity: usize, pool: &[Vec<u8>], steps: usize, every: usize) {
        let mut rng = Rng(capacity as u64);
        let set = RegionalFixedSet::new(domain, capacity).unwrap();
        replay(set, pool, steps, every, &mut rng);
        let mut keys = vec![0xff; capacity * domain.byte_len()];
        let mut workspace = vec![u32::MAX; RegionalFixedSet::workspace_words(capacity).unwrap()];
        let set = RegionalFixedSet::from_buffers(domain, &mut keys, &mut workspace);
        replay(set.unwrap(), pool, steps, every, &mut rng);
    }

    /// `count` distinct keys whose varying bytes start at `offset`.
    fn spaced(stride: usize, offset: usize, count: usize) -> Vec<Vec<u8>> {
        (0..count as u16)
            .map(|i| {
                let mut key = vec![0x5a; stride];
                key[offset..offset + 2].copy_from_slice(&i.to_be_bytes());
                key
            })
            .collect()
    }

    /// Run a check for each listed argument as its own parallel test.
    macro_rules! cases {
        ($check:ident: $($name:ident $argument:expr;)*) => {
            mod $check {
                $(#[test]
                fn $name() {
                    super::$check($argument);
                })*
            }
        };
    }

    cases! { every_byte_length_matches_a_model:
        strides_1_to_40 1..=40;
        strides_41_to_70 41..=70;
        strides_71_to_100 71..=100;
        strides_101_to_128 101..=128;
    }

    fn every_byte_length_matches_a_model(strides: std::ops::RangeInclusive<usize>) {
        for stride in strides {
            // One live bit in the top byte exercises padding at each length.
            for width in [8 * stride - 7, 8 * stride] {
                let full = Domain::new(width).unwrap();
                let mask = u8::MAX >> (8 * stride - width);
                // Pairs differ only in their first or only in their last byte.
                let pool: Model = (0..24u8)
                    .map(|i| {
                        let mut key = vec![0x5a; stride];
                        key[stride - 1] = i;
                        key[0] = (key[0] ^ (i % 2)) & mask;
                        key
                    })
                    .collect();
                let pool: Vec<_> = pool.into_iter().collect();
                // End the clipped domain at the largest key of the pool.
                let (end, below) = pool.split_last().unwrap();
                let end = crate::Count::from_be_bytes(full, end).unwrap();
                let clipped = Domain::with_len(width, end).unwrap();
                for (domain, pool) in [(full, &pool[..]), (clipped, below)] {
                    if pool.len() > 1 {
                        replay_both(domain, pool.len() / 2, pool, 400, 1);
                    }
                }
            }
        }
    }

    // Key bytes and the offset of the two that vary.
    cases! { many_blocks_match_a_model:
        short_keys [(2, 0), (3, 0), (4, 0)];
        integer_keys [(5, 3), (8, 6), (16, 0)];
        seventeen_bytes [(17, 15)];
        wide_first_bytes [(128, 0)];
        wide_middle_bytes [(128, 60)];
        wide_last_bytes [(128, 126)];
    }

    fn many_blocks_match_a_model<const N: usize>(shapes: [(usize, usize); N]) {
        for (stride, offset) in shapes {
            let pool = spaced(stride, offset, 1_600);
            let domain = Domain::new(8 * stride).unwrap();
            for capacity in [257, 513, 1_200] {
                replay_both(domain, capacity, &pool, 24_000, 301);
            }
        }
    }

    #[test]
    fn outliers_shorten_the_shared_prefix_and_splits_restore_it() {
        let domain = Domain::new(1024).unwrap();
        let mut pool = spaced(128, 100, 1_500);
        let mut set = RegionalFixedSet::new(domain, 1_400).unwrap();
        let mut model = Model::new();
        for key in pool.drain(..600) {
            assert_eq!(set.insert(&key), Ok(true));
            model.insert(key);
        }
        check(&set, &model);
        assert!(set.prefix >= 100);
        for (outlier, prefix) in [
            ([&[0x5a; 99][..], &[0x5b; 29]].concat(), 99),
            ([&[0x5a; 40][..], &[0; 88]].concat(), 40),
            (vec![0xff; 128], 0),
            (vec![0; 128], 0),
        ] {
            assert_eq!(set.contains_bytes(&outlier), Ok(false));
            assert_eq!(set.remove(&outlier), Ok(false));
            assert_eq!(set.insert(&outlier), Ok(true));
            assert_eq!(set.prefix, prefix);
            model.insert(outlier);
            check(&set, &model);
        }
        for outlier in model.clone().iter().filter(|key| key[99] != 0x5a) {
            assert_eq!(set.remove(outlier), Ok(true));
            model.remove(outlier);
        }
        assert_eq!(set.prefix, 0);
        for key in pool.drain(..700) {
            assert_eq!(set.insert(&key), Ok(true));
            model.insert(key);
        }
        check(&set, &model);
        assert!(set.prefix >= 100);
    }

    #[test]
    fn heads_that_tie_fall_back_to_whole_keys() {
        // A pair at each end pins the prefix at zero. Every other key shares
        // its first 126 bytes, so nearly all heads are equal.
        let domain = Domain::new(1024).unwrap();
        let mut pool = spaced(128, 126, 1_500);
        pool.extend([vec![0; 128], vec![0xff; 128]]);
        Rng(3).shuffle(&mut pool);
        let mut set = RegionalFixedSet::new(domain, pool.len()).unwrap();
        let mut model = Model::new();
        for (step, key) in pool.iter().enumerate() {
            assert_eq!(set.insert(key), Ok(true));
            model.insert(key.clone());
            if step % 97 == 0 {
                check(&set, &model);
            }
        }
        assert_eq!(set.prefix, 0);
        assert!(
            set.index().heads[2..]
                .windows(2)
                .any(|pair| pair[0] == pair[1])
        );
        for (step, key) in pool.iter().enumerate() {
            assert_eq!(set.contains_bytes(key), Ok(true));
            assert_eq!(set.remove(key), Ok(true));
            assert_eq!(set.contains_bytes(key), Ok(false));
            model.remove(key);
            if step % 97 == 0 {
                check(&set, &model);
            }
        }
        check(&set, &model);
    }

    #[test]
    fn skewed_histories_always_reach_the_full_capacity() {
        let domain = Domain::new(32).unwrap();
        let key = |value: usize| (value as u32).to_be_bytes();
        let mut most = 0;
        for capacity in [1, 256, 257, 512, 513, 514, 673, 674, 2_000, 5_000] {
            for order in 0..4 {
                let mut set = RegionalFixedSet::new(domain, capacity).unwrap();
                let mut rng = Rng(order);
                for round in 0..3 {
                    // Refill what random removals left sparse in one region
                    // after another, without reusing any earlier key.
                    let mut next = capacity;
                    while set.len() < capacity {
                        next += 1;
                        let value = match order {
                            0 => next,
                            1 => usize::MAX - next,
                            2 => next.wrapping_mul(0x9e37_79b1),
                            // Aim at one gap, always filling the same region.
                            _ => (1usize << 31).wrapping_add(next ^ (next % 2).wrapping_neg()),
                        };
                        set.insert(&key(value)).unwrap();
                        most = most.max(set.blocks);
                    }
                    audit(&set);
                    let mut absent = 0;
                    while set.contains_bytes(&key(absent)).unwrap() {
                        absent += 1;
                    }
                    assert_eq!(set.insert(&key(absent)), Err(Error::Capacity));
                    let mut members: Vec<Vec<u8>> = set.keys().map(<[u8]>::to_vec).collect();
                    assert_eq!(set.insert(&members[0]), Ok(false));
                    rng.shuffle(&mut members);
                    let keep = [capacity / 2, capacity / 7, 0][round];
                    for member in &members[keep..] {
                        assert_eq!(set.remove(member), Ok(true));
                    }
                    audit(&set);
                    assert_eq!(set.len(), keep);
                }
            }
        }
        assert!(most > 20);
    }

    /// Fill the block bound exactly: split one region again and again while
    /// trimming every finished block to its minimum.
    #[test]
    fn the_block_bound_is_reachable_and_sufficient() {
        let domain = Domain::new(32).unwrap();
        for target in 3..12 {
            // The smallest capacity for which `target` blocks are reserved.
            let capacity = 2 * BLOCK + 1 + (target - 3) * LOW;
            assert_eq!(max_blocks(capacity), target);
            assert_eq!(max_blocks(capacity - 1), target - 1);
            let mut set = RegionalFixedSet::new(domain, capacity).unwrap();
            let mut next = 0u32;
            while set.blocks < target {
                // Trim every block but the last two, without an underflow.
                for position in 0..set.blocks.saturating_sub(2) {
                    while set.index().block(position).len() > LOW {
                        let slot = set.index().block(position)[1];
                        let key = at(&set.keys, 4, slot).to_vec();
                        assert_eq!(set.remove(&key), Ok(true));
                    }
                }
                next += 1;
                assert_eq!(set.insert(&next.to_be_bytes()), Ok(true), "{target}");
            }
            audit(&set);
        }
    }

    // Keep the event labels in the m24_events experiment honest. The front
    // two blocks are full before every cycle, regardless of directory depth.
    #[test]
    fn front_edit_events_match_the_latency_trace() {
        for extra in [0, 256] {
            let cap = 513 + 171 * extra;
            let key = |i: usize| {
                let mut bytes = [0; 128];
                bytes[124..].copy_from_slice(&(i as u32).to_be_bytes());
                bytes
            };
            let mut live = RegionalFixedSet::new(Domain::new(1024).unwrap(), cap).unwrap();
            for i in (1..cap).rev() {
                assert_eq!(live.insert(&key(i)), Ok(true));
            }
            for _ in 0..3 {
                assert_eq!(live.blocks, 2 + extra);
                assert_eq!(live.index().block(0).len(), 256);
                assert_eq!(live.index().block(1).len(), 256);
                assert_eq!(live.insert(&key(0)), Ok(true));
                assert_eq!(live.blocks, 3 + extra);
                assert_eq!(live.index().block(0).len(), 171);
                for i in 0..34 {
                    assert_eq!(live.remove(&key(i)), Ok(true));
                    match i {
                        0 => assert_eq!(live.index().block(0).len(), 170),
                        11 => assert_eq!(live.index().block(0).len(), 167),
                        32 => assert_eq!(live.blocks, 3 + extra),
                        33 => assert_eq!(live.blocks, 2 + extra),
                        _ => {}
                    }
                }
                for i in (1..34).rev() {
                    assert_eq!(live.insert(&key(i)), Ok(true));
                }
                audit(&live);
            }
        }
    }

    #[test]
    fn workspace_sizes_follow_the_documented_bounds() {
        let words = RegionalFixedSet::workspace_words;
        assert_eq!(words(0), Ok(0));
        for capacity in 1..=256 {
            assert_eq!(words(capacity), Ok(capacity + 3));
        }
        let mut last = 0;
        for capacity in 1..20_000 {
            let words = words(capacity).unwrap();
            assert!(words >= last);
            last = words;
            assert!(capacity <= 256 || 40 * words < 81 * capacity);
            assert!(max_blocks(capacity) <= capacity / LOW + 1);
        }
        let large = words(1 << 20).unwrap();
        assert!(large * 4 < (1 << 20) * 13 / 2);
        #[cfg(target_pointer_width = "64")]
        {
            assert!(words(u32::MAX as usize).is_ok());
            assert_eq!(words(u32::MAX as usize + 1), Err(Error::Capacity));
        }
        #[cfg(target_pointer_width = "32")]
        assert_eq!(words(u32::MAX as usize), Err(Error::Capacity));
    }

    #[test]
    fn free_links_fit_the_shortest_keys() {
        // Every address of a one-byte domain, with a capacity far above it.
        let domain = Domain::new(8).unwrap();
        let mut set = RegionalFixedSet::new(domain, 1_000).unwrap();
        let mut rng = Rng(9);
        let mut order: Vec<u8> = (0..=255).collect();
        for _ in 0..20 {
            rng.shuffle(&mut order);
            for &byte in &order {
                assert_eq!(set.insert(&[byte]), Ok(true));
            }
            audit(&set);
            assert!(set.keys().eq((0..=255u8).map(|byte| [byte])));
            assert_eq!(set.fresh, 256);
            rng.shuffle(&mut order);
            for &byte in &order {
                assert_eq!(set.remove(&[byte]), Ok(true));
            }
            audit(&set);
        }
    }

    #[test]
    fn invalid_keys_are_reported_before_capacity() {
        let domain = Domain::with_len(9, 300).unwrap();
        for capacity in [0, 1] {
            let mut set = RegionalFixedSet::new(domain, capacity).unwrap();
            let mut model = Model::new();
            if capacity == 1 {
                assert_eq!(set.insert(&[1, 43]), Ok(true)); // 299, the last key
                model.insert(vec![1, 43]);
            }
            for (key, error) in [
                (&[][..], Error::WrongLength),
                (&[7], Error::WrongLength),
                (&[0, 0, 7], Error::WrongLength),
                (&[2, 0], Error::NonzeroPadding),
                (&[1, 44], Error::OutOfDomain),
            ] {
                assert_eq!(set.contains_bytes(key), Err(error));
                assert_eq!(set.insert(key), Err(error));
                assert_eq!(set.remove(key), Err(error));
                assert_eq!(set.assign(key, true), Err(error));
                assert_eq!(set.assign(key, false), Err(error));
            }
            assert_eq!(set.insert(&[0, 7]), Err(Error::Capacity));
            assert_eq!(set.assign(&[0, 7], true), Err(Error::Capacity));
            assert_eq!(set.remove(&[0, 7]), Ok(false));
            set.clear();
            model.clear();
            check(&set, &model);
        }
    }

    #[test]
    fn buffers_must_match_the_capacity() {
        let domain = Domain::new(17).unwrap();
        for size in 0..10 {
            for words in 0..8 {
                let mut keys = vec![0xff; size];
                let mut workspace = vec![u32::MAX; words];
                let set = RegionalFixedSet::from_buffers(domain, &mut keys, &mut workspace);
                let capacity = size / 3;
                let want = if size == 0 { 0 } else { capacity + 3 };
                if size % 3 == 0 && words == want {
                    let set = set.unwrap();
                    assert_eq!(set.capacity(), capacity);
                    check(&set, &Model::new());
                } else {
                    assert_eq!(set.unwrap_err(), Error::WrongLength);
                    assert!(keys.iter().all(|&byte| byte == 0xff));
                    assert!(workspace.iter().all(|&word| word == u32::MAX));
                }
            }
        }
    }

    #[test]
    fn impossible_capacities_are_refused() {
        let domain = Domain::new(1024).unwrap();
        for capacity in [usize::MAX, usize::MAX / 128, usize::MAX / 128 + 1] {
            let set = RegionalFixedSet::new(domain, capacity);
            assert_eq!(set.unwrap_err(), Error::Capacity);
        }
    }

    #[test]
    fn buffers_have_independent_lifetimes() {
        let domain = Domain::new(16).unwrap();
        let mut keys = [0; 4];
        {
            let mut workspace = [0; 5];
            let mut set =
                RegionalFixedSet::from_buffers(domain, &mut keys, &mut workspace).unwrap();
            assert_eq!(set.insert(&[1, 2]), Ok(true));
        }
        assert_eq!(keys, [1, 2, 0, 0]);
    }

    #[test]
    fn edits_leave_other_keys_in_place() {
        let domain = Domain::new(1024).unwrap();
        let mut set = RegionalFixedSet::new(domain, 600).unwrap();
        let mut pool = spaced(128, 64, 600);
        Rng(1).shuffle(&mut pool);
        let (early, late) = pool.split_at(10);
        for key in early {
            assert_eq!(set.insert(key), Ok(true));
        }
        let places = |set: &RegionalFixedSet| -> Vec<_> {
            let keys = set.keys().filter(|key| early.iter().any(|e| e == key));
            keys.map(<[u8]>::as_ptr).collect()
        };
        let before = places(&set);
        for key in late {
            assert_eq!(set.insert(key), Ok(true));
        }
        assert!(set.blocks > 1);
        assert_eq!(places(&set), before);
        for key in late {
            assert_eq!(set.remove(key), Ok(true));
        }
        assert_eq!(places(&set), before);
    }
}

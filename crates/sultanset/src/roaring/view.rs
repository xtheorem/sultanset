//! Borrowed queries over checked portable payloads.
use super::body::Body;
use super::{ARRAY_LIMIT, Error, Header, Result, check, take};
use std::cmp::Ordering;
use std::fmt;

/// Search rather than merge once one side is this many times longer.
pub(super) const SKEW: usize = 16;

/// A checked portable 32-bit bitmap that answers queries from the wire bytes.
///
/// Construction reads the whole payload once, with the same checks as
/// [`decode32`](super::decode32), and allocates nothing. The view copies only
/// slices and up to three container positions. It never builds keys, so a few
/// bytes of runs can be queried whatever their cardinality. No alignment is
/// needed.
///
/// ```
/// use sultanset::{AdaptiveSet, Domain, roaring::{self, View32}};
/// let domain = Domain::new(32)?;
/// let stock = AdaptiveSet::from_u64(domain, [1, 2, 3, 70_000])?;
/// let order = AdaptiveSet::from_u64(domain, [2, 70_000, 80_000])?;
/// let (a, b) = (
///     roaring::encode32(&stock, 1000, 1 << 20)?,
///     roaring::encode32(&order, 1000, 1 << 20)?,
/// );
/// let a = View32::new(&a, 1000, 1 << 20)?;
/// let b = View32::new(&b, 1000, 1 << 20)?;
/// assert!(a.contains(70_000) && !a.contains(4));
/// assert_eq!(a.cardinality(), 4);
/// assert_eq!(a.intersection_count(&b), 2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy)]
pub struct View32<'a> {
    data: &'a [u8],
    header: Header<'a>,
    /// Container positions when the format omits its offset table.
    starts: [u32; 3],
    members: u64,
}

impl<'a> View32<'a> {
    /// Check one portable 32-bit bitmap that fills `data` exactly.
    ///
    /// Return [`Error::Limit`] for more than `max_bytes` input bytes or
    /// `max_members` members, and [`Error::InvalidData`] for a malformed
    /// payload. If both apply, either can be reported. The view allocates no
    /// member storage, so `u64::MAX` is a safe member limit. The byte limit
    /// bounds the work.
    pub fn new(data: &'a [u8], max_members: u64, max_bytes: usize) -> Result<Self> {
        if data.len() > max_bytes {
            return Err(Error::Limit);
        }
        let (mut rest, mut members) = (data, 0);
        check(&mut rest, &mut members, max_members)?;
        if !rest.is_empty() {
            return Err(Error::InvalidData);
        }
        Self::checked(&mut { data }, members)
    }

    /// Open the next bitmap in bytes accepted by [`check`], skipping container
    /// bodies through the offset table.
    fn checked(input: &mut &'a [u8], members: u64) -> Result<Self> {
        let data = *input;
        let header = Header::read(input)?;
        let mut starts = [0; 3];
        if let Some(&offset) = header.offsets.last() {
            *input = data
                .get(u32::from_le_bytes(offset) as usize..)
                .ok_or(Error::InvalidData)?;
            header.head(header.heads.len() - 1).body(input)?;
        } else {
            for (head, start) in header.containers().zip(&mut starts) {
                *start = (data.len() - input.len()) as u32;
                head.body(input)?;
            }
        }
        Ok(Self {
            data: &data[..data.len() - input.len()],
            header,
            starts,
            members,
        })
    }

    /// Exact number of members, computed during construction.
    pub fn cardinality(&self) -> u64 {
        self.members
    }

    /// Whether the bitmap has no members.
    pub fn is_empty(&self) -> bool {
        self.members == 0
    }

    /// The borrowed payload.
    pub fn as_bytes(&self) -> &'a [u8] {
        self.data
    }

    /// Test one key with two binary searches at most.
    pub fn contains(&self, key: u32) -> bool {
        let (high, low) = ((key >> 16) as u16, key as u16);
        self.header
            .heads
            .binary_search_by_key(&high, high_half)
            .is_ok_and(|i| self.body(i).contains(low))
    }

    /// Count common members from both compressed payloads.
    ///
    /// Matching containers are compared as stored, without converting arrays,
    /// runs or bitmaps to another kind. No memory is allocated.
    pub fn intersection_count(&self, other: &View32<'_>) -> u64 {
        let mut total = 0;
        let (a, b) = (self.header.heads, other.header.heads);
        matches(a, b, high_half, |i, j| {
            let n = self.header.head(i).members;
            let m = other.header.head(j).members;
            // A full container keeps every member of the other.
            total += if n == 1 << 16 {
                m
            } else if m == 1 << 16 {
                n
            } else {
                self.body(i).overlap(&other.body(j))
            } as u64;
        });
        total
    }

    fn body(&self, i: usize) -> Body<'a> {
        let start = match self.header.offsets.get(i) {
            Some(&offset) => u32::from_le_bytes(offset),
            None => self.starts[i],
        };
        let head = self.header.head(i);
        let body = head
            .body(&mut &self.data[start as usize..])
            .expect("checked at construction");
        if head.run {
            Body::Runs(body.as_chunks().0)
        } else if head.members <= ARRAY_LIMIT {
            Body::Array(body.as_chunks().0)
        } else {
            Body::Bitmap(body)
        }
    }
}

/// A checked portable 64-bit bitmap that answers queries from the wire bytes.
///
/// The format has no table of buckets, so construction allocates one entry
/// per high half after the payload passes the checks of
/// [`decode64`](super::decode64). An entry takes 24 bytes or fewer, and each
/// bucket takes at least 12 bytes of input. Nothing else is allocated.
///
/// ```
/// use sultanset::{AdaptiveSet, Domain, roaring::{self, View64}};
/// let ids = AdaptiveSet::from_u64(Domain::new(64)?, [7, 1 << 40, u64::MAX])?;
/// let wire = roaring::encode64(&ids, 1000, 1 << 20)?;
/// let view = View64::new(&wire, 1000, 1 << 20)?;
/// assert!(view.contains(1 << 40) && !view.contains(8));
/// assert_eq!(view.intersection_count(&view), 3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct View64<'a> {
    data: &'a [u8],
    buckets: Vec<Bucket>,
    members: u64,
}

#[derive(Clone, Copy)]
struct Bucket {
    high: u32,
    start: usize,
    members: u64,
}

impl<'a> View64<'a> {
    /// Check one portable 64-bit bitmap that fills `data` exactly.
    ///
    /// Limits and errors match [`View32::new`], and accepted payloads match
    /// [`decode64`](super::decode64). [`Error::Allocation`] means the bucket
    /// index could not be allocated.
    pub fn new(data: &'a [u8], max_members: u64, max_bytes: usize) -> Result<Self> {
        if data.len() > max_bytes {
            return Err(Error::Limit);
        }
        let (buckets, members) = index64(data, max_members)?;
        Ok(Self {
            data,
            buckets,
            members,
        })
    }

    /// Exact number of members, computed during construction.
    pub fn cardinality(&self) -> u64 {
        self.members
    }

    /// Whether the bitmap has no members.
    pub fn is_empty(&self) -> bool {
        self.members == 0
    }

    /// The borrowed payload.
    pub fn as_bytes(&self) -> &'a [u8] {
        self.data
    }

    /// The members sharing one high half, if the payload stores that bucket.
    pub fn bucket(&self, high: u32) -> Option<View32<'a>> {
        bucket64(self.data, &self.buckets, high)
    }

    /// Test one key.
    pub fn contains(&self, key: u64) -> bool {
        self.bucket((key >> 32) as u32)
            .is_some_and(|view| view.contains(key as u32))
    }

    /// Count common members from both compressed payloads, without allocating.
    pub fn intersection_count(&self, other: &View64<'_>) -> u64 {
        overlap64(self.data, &self.buckets, other.data, &other.buckets)
    }
}

/// Check a 64-bit payload and record where each bucket starts.
fn index64(data: &[u8], max_members: u64) -> Result<(Vec<Bucket>, u64)> {
    let (count, members) = super::check64(data, max_members)?;
    let mut buckets = super::reserve(count)?;
    let mut rest = &data[8..];
    while !rest.is_empty() {
        let high = u32::from_le_bytes(take(&mut rest)?);
        let start = data.len() - rest.len();
        let view = View32::checked(&mut rest, 0)?;
        let members = view
            .header
            .containers()
            .map(|head| head.members as u64)
            .sum();
        buckets.push(Bucket {
            high,
            start,
            members,
        });
    }
    Ok((buckets, members))
}

/// Reopen one indexed bucket. This parses its container table only.
fn open64<'a>(data: &'a [u8], bucket: &Bucket) -> View32<'a> {
    let mut rest = data.get(bucket.start..).expect(STABLE);
    View32::checked(&mut rest, bucket.members).expect(STABLE)
}

fn bucket64<'a>(data: &'a [u8], buckets: &[Bucket], high: u32) -> Option<View32<'a>> {
    let i = buckets
        .binary_search_by_key(&high, |bucket| bucket.high)
        .ok()?;
    Some(open64(data, &buckets[i]))
}

fn overlap64(a: &[u8], a_index: &[Bucket], b: &[u8], b_index: &[Bucket]) -> u64 {
    let mut total = 0;
    let high = |bucket: &Bucket| bucket.high;
    matches(a_index, b_index, high, |i, j| {
        total += open64(a, &a_index[i]).intersection_count(&open64(b, &b_index[j]));
    });
    total
}

const STABLE: &str = "a StableBytes owner returns the bytes checked at construction";

/// A buffer that hands out the same bytes for as long as it is owned.
///
/// [`OwnedView32`] and [`OwnedView64`] check a payload once and then trust
/// later calls to [`AsRef::as_ref`]. `AsRef<[u8]>` alone does not promise
/// that two calls agree, so owners opt in with this marker.
///
/// An implementation promises that every `as_ref` call on one value returns
/// the same length and contents, also after the value moves. Shared ownership
/// is fine while nothing can write to the bytes. The trait is safe to
/// implement, because nothing here relies on the promise for memory safety. A
/// type that breaks it gets a panic or an answer about the wrong bytes.
///
/// It is implemented for the standard immutable and uniquely owned buffers.
/// Wrap a foreign buffer, such as a memory map or an interpreter's immutable
/// byte string, in a local type and implement the trait for that.
pub trait StableBytes: AsRef<[u8]> {}

impl StableBytes for &[u8] {}
impl<const N: usize> StableBytes for [u8; N] {}
impl StableBytes for Vec<u8> {}
impl StableBytes for Box<[u8]> {}
impl StableBytes for std::sync::Arc<[u8]> {}
impl StableBytes for std::rc::Rc<[u8]> {}
impl StableBytes for std::borrow::Cow<'_, [u8]> {}

/// A checked portable 32-bit bitmap together with the bytes it was checked on.
///
/// [`View32`] borrows its payload, so it cannot be stored beside the buffer it
/// reads. This type owns the buffer instead: any [`StableBytes`] owner, such
/// as `Vec<u8>`, `Box<[u8]>`, `Arc<[u8]>` or a wrapper around a memory map or
/// a reference-counted foreign buffer. The payload is checked once, in
/// [`new`](Self::new). Each query reopens the container table, which costs a
/// few bounds checks whatever the payload size, and reads no container that
/// the query does not need.
///
/// The type holds no pointer into `B`, only the member count, so moving it is
/// free and sound. An owner that breaks the [`StableBytes`] promise can make
/// a query panic or answer for the wrong bytes. Memory stays safe: this
/// module contains no `unsafe`.
///
/// ```
/// use std::sync::Arc;
/// use sultanset::{AdaptiveSet, Domain, roaring::{self, OwnedView32}};
/// let ids = AdaptiveSet::from_u64(Domain::new(32)?, [1, 2, 70_000])?;
/// let wire: Arc<[u8]> = roaring::encode32(&ids, 1000, 1 << 20)?.into();
/// let view = OwnedView32::new(wire.clone(), 1000, 1 << 20)?;
/// drop(wire);
/// let moved = std::thread::spawn(move || view).join().unwrap();
/// assert!(moved.contains(70_000) && !moved.contains(3));
/// assert_eq!(moved.intersection_count(&moved), 3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct OwnedView32<B> {
    bytes: B,
    members: u64,
}

impl<B: StableBytes> OwnedView32<B> {
    /// Check one portable 32-bit bitmap that fills `bytes` exactly, then keep
    /// the buffer. Limits and errors match [`View32::new`]. A refused buffer
    /// is dropped.
    pub fn new(bytes: B, max_members: u64, max_bytes: usize) -> Result<Self> {
        let members = View32::new(bytes.as_ref(), max_members, max_bytes)?.members;
        Ok(Self { bytes, members })
    }

    /// Borrow the checked payload as a [`View32`] without checking it again.
    pub fn view(&self) -> View32<'_> {
        View32::checked(&mut self.bytes.as_ref(), self.members).expect(STABLE)
    }

    /// Exact number of members, computed during construction.
    pub fn cardinality(&self) -> u64 {
        self.members
    }

    /// Whether the bitmap has no members.
    pub fn is_empty(&self) -> bool {
        self.members == 0
    }

    /// The owned payload.
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.as_ref()
    }

    /// Give the buffer back.
    pub fn into_inner(self) -> B {
        self.bytes
    }

    /// Test one key. See [`View32::contains`].
    pub fn contains(&self, key: u32) -> bool {
        self.view().contains(key)
    }

    /// Count common members. See [`View32::intersection_count`].
    pub fn intersection_count<C: StableBytes>(&self, other: &OwnedView32<C>) -> u64 {
        self.view().intersection_count(&other.view())
    }
}

/// A checked portable 64-bit bitmap together with the bytes it was checked on.
///
/// This is [`View64`] with an owned buffer: the same bucket index, the same
/// checks and the same answers. See [`OwnedView32`] for what `B` must do. The
/// index stores offsets rather than borrows, so the value can move freely.
///
/// ```
/// use sultanset::{AdaptiveSet, Domain, roaring::{self, OwnedView64}};
/// let ids = AdaptiveSet::from_u64(Domain::new(64)?, [7, 1 << 40, u64::MAX])?;
/// let wire = roaring::encode64(&ids, 1000, 1 << 20)?;
/// let view = OwnedView64::new(wire, 1000, 1 << 20)?;
/// assert!(view.contains(u64::MAX) && !view.contains(8));
/// assert_eq!(view.cardinality(), 3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct OwnedView64<B> {
    bytes: B,
    buckets: Vec<Bucket>,
    members: u64,
}

impl<B: StableBytes> OwnedView64<B> {
    /// Check one portable 64-bit bitmap that fills `bytes` exactly, then keep
    /// the buffer. Limits and errors match [`View64::new`]. A refused buffer
    /// is dropped.
    pub fn new(bytes: B, max_members: u64, max_bytes: usize) -> Result<Self> {
        let data = bytes.as_ref();
        if data.len() > max_bytes {
            return Err(Error::Limit);
        }
        let (buckets, members) = index64(data, max_members)?;
        Ok(Self {
            bytes,
            buckets,
            members,
        })
    }

    /// Exact number of members, computed during construction.
    pub fn cardinality(&self) -> u64 {
        self.members
    }

    /// Whether the bitmap has no members.
    pub fn is_empty(&self) -> bool {
        self.members == 0
    }

    /// The owned payload.
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.as_ref()
    }

    /// Give the buffer back.
    pub fn into_inner(self) -> B {
        self.bytes
    }

    /// The members sharing one high half, if the payload stores that bucket.
    pub fn bucket(&self, high: u32) -> Option<View32<'_>> {
        bucket64(self.bytes.as_ref(), &self.buckets, high)
    }

    /// Test one key.
    pub fn contains(&self, key: u64) -> bool {
        self.bucket((key >> 32) as u32)
            .is_some_and(|view| view.contains(key as u32))
    }

    /// Count common members from both compressed payloads, without allocating.
    pub fn intersection_count<C: StableBytes>(&self, other: &OwnedView64<C>) -> u64 {
        let (a, b) = (self.bytes.as_ref(), other.bytes.as_ref());
        overlap64(a, &self.buckets, b, &other.buckets)
    }
}

macro_rules! owned_debug {
    ($name:ident) => {
        impl<B: StableBytes> fmt::Debug for $name<B> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name))
                    .field("cardinality", &self.members)
                    .field("bytes", &self.bytes.as_ref().len())
                    .finish()
            }
        }
    };
}
owned_debug!(OwnedView32);
owned_debug!(OwnedView64);

macro_rules! debug {
    ($name:ident) => {
        impl fmt::Debug for $name<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name))
                    .field("cardinality", &self.members)
                    .field("bytes", &self.data.len())
                    .finish()
            }
        }
    };
}
debug!(View32);
debug!(View64);

fn high_half(head: &[u8; 4]) -> u16 {
    u16::from_le_bytes([head[0], head[1]])
}

/// Visit index pairs with equal keys in two strictly increasing lists.
fn matches<T, U: Ord>(
    a: &[T],
    b: &[T],
    key: impl Fn(&T) -> U,
    mut visit: impl FnMut(usize, usize),
) {
    if a.len() < b.len() / SKEW {
        return search(a, b, key, visit);
    }
    if b.len() < a.len() / SKEW {
        return search(b, a, key, |j, i| visit(i, j));
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match key(&a[i]).cmp(&key(&b[j])) {
            Ordering::Less => i += 1,
            Ordering::Greater => j += 1,
            Ordering::Equal => {
                visit(i, j);
                (i, j) = (i + 1, j + 1);
            }
        }
    }
}

/// Look up each key of the short list in what remains of the long one.
fn search<T, U: Ord>(
    short: &[T],
    long: &[T],
    key: impl Fn(&T) -> U,
    mut visit: impl FnMut(usize, usize),
) {
    let mut j = 0;
    for (i, x) in short.iter().enumerate() {
        let x = key(x);
        j += long[j..].partition_point(|y| key(y) < x);
        if long.get(j).is_some_and(|y| key(y) == x) {
            visit(i, j);
        }
    }
}

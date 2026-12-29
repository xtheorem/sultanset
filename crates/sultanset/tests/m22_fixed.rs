//! M22 independent qualification of [`FixedSet`], written from its public
//! contract.
//!
//! Address universe: unsigned big-endian keys of [`Domain::byte_len`] bytes
//! in [0, length). A key is a member from an effective insert until an
//! effective remove or a clear. The model is a `BTreeSet` of key bytes with a
//! fixed member limit, and it validates keys with its own rule.
//!
//! Heap counts are the alloc, zeroed alloc, realloc and free calls that the
//! calling thread makes to the Rust global allocator of this test binary.
//! They exclude other threads, the stack and the operating system.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::thread::LocalKey;
use sultanset::{Count, Domain, Error, FixedSet};

struct Meter;

thread_local! {
    // Const cells without destructors, so counting never allocates.
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    static BYTES: Cell<usize> = const { Cell::new(0) };
    static REALLOCS: Cell<usize> = const { Cell::new(0) };
    static FREES: Cell<usize> = const { Cell::new(0) };
    /// Refuse this thread's next request of exactly this many bytes.
    static REFUSE: Cell<usize> = const { Cell::new(0) };
}

/// Requests this large are refused without asking the system.
const HUGE: usize = usize::MAX / 8;

fn bump(counter: &'static LocalKey<Cell<usize>>, by: usize) {
    let _ = counter.try_with(|n| n.set(n.get().wrapping_add(by)));
}

/// Count a request for `size` bytes and decide whether to refuse it.
fn refused(size: usize) -> bool {
    bump(&ALLOCS, 1);
    bump(&BYTES, size);
    size >= HUGE
        || REFUSE
            .try_with(|slot| {
                let hit = slot.get() == size;
                if hit {
                    slot.set(0);
                }
                hit
            })
            .unwrap_or(false)
}

// SAFETY: a refused request returns null and leaves any existing block alone.
// Every other call goes to System with the caller's own pointer and layout.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if refused(layout.size()) {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if refused(layout.size()) {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump(&REALLOCS, 1);
        if refused(new_size) {
            return std::ptr::null_mut();
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        bump(&FREES, 1);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static METER: Meter = Meter;

/// Allocator calls by this thread. `allocs` and `bytes` include reallocs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Heap {
    allocs: usize,
    bytes: usize,
    reallocs: usize,
    frees: usize,
}

const QUIET: Heap = Heap {
    allocs: 0,
    bytes: 0,
    reallocs: 0,
    frees: 0,
};

fn heap() -> Heap {
    Heap {
        allocs: ALLOCS.get(),
        bytes: BYTES.get(),
        reallocs: REALLOCS.get(),
        frees: FREES.get(),
    }
}

/// Run `work` and report the allocator calls it made on this thread.
fn measure<T>(work: impl FnOnce() -> T) -> (T, Heap) {
    let before = heap();
    let value = work();
    let after = heap();
    let spent = Heap {
        allocs: after.allocs.wrapping_sub(before.allocs),
        bytes: after.bytes.wrapping_sub(before.bytes),
        reallocs: after.reallocs.wrapping_sub(before.reallocs),
        frees: after.frees.wrapping_sub(before.frees),
    };
    (value, spent)
}

/// The contract under test, so one check runs on both kinds of storage.
trait Api {
    fn domain(&self) -> Domain;
    fn capacity(&self) -> usize;
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool;
    fn as_bytes(&self) -> &[u8];
    fn clear(&mut self);
    fn contains_bytes(&self, key: &[u8]) -> Result<bool, Error>;
    fn insert(&mut self, key: &[u8]) -> Result<bool, Error>;
    fn remove(&mut self, key: &[u8]) -> Result<bool, Error>;
    fn assign(&mut self, key: &[u8], present: bool) -> Result<bool, Error>;
}

macro_rules! api {
    ($($storage:ty),*) => {$(
        impl Api for FixedSet<$storage> {
            fn domain(&self) -> Domain {
                FixedSet::domain(self)
            }
            fn capacity(&self) -> usize {
                FixedSet::capacity(self)
            }
            fn len(&self) -> usize {
                FixedSet::len(self)
            }
            fn is_empty(&self) -> bool {
                FixedSet::is_empty(self)
            }
            fn as_bytes(&self) -> &[u8] {
                FixedSet::as_bytes(self)
            }
            fn clear(&mut self) {
                FixedSet::clear(self);
            }
            fn contains_bytes(&self, key: &[u8]) -> Result<bool, Error> {
                FixedSet::contains_bytes(self, key)
            }
            fn insert(&mut self, key: &[u8]) -> Result<bool, Error> {
                FixedSet::insert(self, key)
            }
            fn remove(&mut self, key: &[u8]) -> Result<bool, Error> {
                FixedSet::remove(self, key)
            }
            fn assign(&mut self, key: &[u8], present: bool) -> Result<bool, Error> {
                FixedSet::assign(self, key, present)
            }
        }
    )*};
}
api!(Vec<u8>, &mut [u8]);

fn owned(domain: Domain, capacity: usize) -> FixedSet {
    FixedSet::new(domain, capacity).unwrap_or_else(|error| panic!("new({capacity}): {error}"))
}

fn borrowed(domain: Domain, buffer: &mut [u8]) -> FixedSet<&mut [u8]> {
    let len = buffer.len();
    FixedSet::from_buffer(domain, buffer)
        .unwrap_or_else(|error| panic!("from_buffer({len} bytes): {error}"))
}

/// Run one case on owned storage and on a borrowed buffer of stale bytes.
fn on_both(domain: Domain, capacity: usize, case: impl Fn(&mut dyn Api, &str)) {
    case(&mut owned(domain, capacity), "owned");
    let mut buffer = vec![0xEE; capacity * domain.byte_len()];
    case(&mut borrowed(domain, &mut buffer), "borrowed");
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.below(i + 1));
        }
    }
}

/// `value` as a right-aligned big-endian key of `stride` bytes.
fn be(stride: usize, value: u128) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let n = stride.min(16);
    assert!(
        bytes[..16 - n].iter().all(|&b| b == 0),
        "{value} needs more than {stride} bytes"
    );
    let mut key = vec![0; stride];
    key[stride - n..].copy_from_slice(&bytes[16 - n..]);
    key
}

/// Add or subtract one in place. False if the value left the bytes.
fn step(bytes: &mut [u8], up: bool) -> bool {
    for byte in bytes.iter_mut().rev() {
        let (value, carry) = if up {
            byte.overflowing_add(1)
        } else {
            byte.overflowing_sub(1)
        };
        *byte = value;
        if !carry {
            return true;
        }
    }
    false
}

/// A domain together with this file's own statement of its rules.
struct Shape {
    domain: Domain,
    width: usize,
    stride: usize,
    /// Exclusive upper endpoint in `stride` bytes. None for the full width.
    end: Option<Vec<u8>>,
}

impl Shape {
    fn full(width: usize) -> Self {
        Self {
            domain: Domain::new(width).unwrap(),
            width,
            stride: width.div_ceil(8),
            end: None,
        }
    }

    fn clipped(width: usize, end: Vec<u8>) -> Self {
        let whole = Domain::new(width).unwrap();
        assert_eq!(end.len(), whole.byte_len());
        let length = Count::from_be_bytes(whole, &end).unwrap();
        let domain = Domain::with_len(width, length).unwrap();
        assert_ne!(domain, whole, "a clipped length must be below 2^width");
        Self {
            domain,
            width,
            stride: end.len(),
            end: Some(end),
        }
    }

    /// Live bits of the first key byte.
    fn top(&self) -> u8 {
        0xFF >> (8 * self.stride - self.width)
    }

    /// Length, then padding, then the declared length.
    fn classify(&self, key: &[u8]) -> Result<(), Error> {
        if key.len() != self.stride {
            return Err(Error::WrongLength);
        }
        if key[0] & !self.top() != 0 {
            return Err(Error::NonzeroPadding);
        }
        match &self.end {
            Some(end) if key >= end.as_slice() => Err(Error::OutOfDomain),
            _ => Ok(()),
        }
    }

    /// Largest address, or None in an empty domain.
    fn last(&self) -> Option<Vec<u8>> {
        let mut key = match &self.end {
            Some(end) => end.clone(),
            None => {
                let mut ones = vec![0xFF; self.stride];
                ones[0] = self.top();
                return Some(ones);
            }
        };
        step(&mut key, false).then_some(key)
    }

    fn label(&self) -> String {
        match &self.end {
            Some(end) => format!("width {} end {end:02x?}", self.width),
            None => format!("width {} full", self.width),
        }
    }
}

fn shapes() -> Vec<Shape> {
    let mut shapes: Vec<Shape> = [
        1, 2, 7, 8, 9, 15, 16, 17, 24, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 256, 257, 511,
        1023, 1024,
    ]
    .into_iter()
    .map(Shape::full)
    .collect();
    let small: [(usize, u128); 22] = [
        (1, 1),
        (8, 0),
        (8, 1),
        (8, 200),
        (8, 255),
        (9, 255),
        (9, 256),
        (9, 257),
        (16, 255),
        (16, 256),
        (16, 0xFF00),
        (16, 0xFFFF),
        (33, 1 << 32),
        (33, (1 << 32) + 1),
        (64, 1 << 63),
        (64, u64::MAX as u128),
        (65, (1 << 64) - 1),
        (65, 1 << 64),
        (128, (1 << 127) + 5),
        (128, u128::MAX),
        (129, u128::MAX),
        (136, 1 << 127),
    ];
    for (width, end) in small {
        shapes.push(Shape::clipped(width, be(width.div_ceil(8), end)));
    }
    // Endpoints wider than a u128. The byte set to nonzero is named.
    let wide = |width: usize, index: usize, byte: u8| {
        let mut end = vec![0; width.div_ceil(8)];
        end[index] = byte;
        Shape::clipped(width, end)
    };
    shapes.push(wide(129, 0, 1)); // 2^128
    shapes.push(wide(200, 24, 3)); // three addresses in 25-byte keys
    shapes.push(wide(1023, 0, 0x40)); // 2^1022
    shapes.push(wide(1024, 0, 0x80)); // 2^1023
    shapes.push(wide(1024, 64, 1)); // 2^504, the high half is always zero
    shapes.push(Shape::clipped(1024, vec![0xFF; 128])); // 2^1024 - 1
    shapes
}

/// Up to `want` distinct addresses: endpoints, powers of two and their
/// neighbours, keys sharing all but the last byte, and uniform draws.
fn pool(shape: &Shape, rng: &mut Rng, want: usize) -> Vec<Vec<u8>> {
    let (stride, width) = (shape.stride, shape.width);
    let mut edges = vec![vec![0; stride]];
    if let Some(last) = shape.last() {
        let mut near = last.clone();
        edges.push(last);
        if step(&mut near, false) {
            edges.push(near);
        }
    }
    let bits = [
        0, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129,
    ];
    for bit in bits.into_iter().chain([width.saturating_sub(2), width - 1]) {
        if bit >= width {
            continue;
        }
        let mut key = vec![0; stride];
        key[stride - 1 - bit / 8] = 1 << (bit % 8);
        let (mut under, mut over) = (key.clone(), key.clone());
        edges.push(key);
        if step(&mut under, false) {
            edges.push(under);
        }
        if step(&mut over, true) {
            edges.push(over);
        }
    }
    edges.retain(|key| shape.classify(key).is_ok());
    edges.sort();
    edges.dedup();
    rng.shuffle(&mut edges);
    edges.truncate(want / 2 + 1);
    let mut found: BTreeSet<Vec<u8>> = edges.into_iter().collect();
    for _ in 0..8 * want {
        if found.len() >= want {
            break;
        }
        let mut key: Vec<u8> = (0..stride).map(|_| rng.next() as u8).collect();
        key[0] &= shape.top();
        if !found.is_empty() && rng.below(3) == 0 {
            let at = rng.below(found.len());
            key.clone_from(found.iter().nth(at).unwrap());
            key[stride - 1] = rng.next() as u8;
        }
        if shape.classify(&key).is_err() {
            // Fold a draw past the endpoint to just below it.
            let Some(mut near) = shape.last() else { break };
            for _ in 0..rng.below(300) {
                if !step(&mut near, false) {
                    break;
                }
            }
            key = near;
        }
        if shape.classify(&key).is_ok() {
            found.insert(key);
        }
    }
    let mut keys: Vec<_> = found.into_iter().collect();
    rng.shuffle(&mut keys);
    keys
}

/// Keys that break exactly the rules this shape has. Never empty.
fn invalid(shape: &Shape) -> Vec<Vec<u8>> {
    let stride = shape.stride;
    let mut keys = vec![
        vec![],
        vec![0; stride - 1],
        vec![0; stride + 1],
        vec![0xFF; stride + 1],
        vec![0; 2 * stride],
        vec![0; 129],
    ];
    if shape.top() != 0xFF {
        for first in [shape.top() + 1, 0x80, 0xFF] {
            for rest in [0, 0xFF] {
                let mut key = vec![rest; stride];
                key[0] = first;
                keys.push(key);
            }
        }
    }
    if let Some(end) = &shape.end {
        keys.push(end.clone());
        let mut above = end.clone();
        if step(&mut above, true) {
            keys.push(above);
        }
        let mut ones = vec![0xFF; stride];
        ones[0] = shape.top();
        keys.push(ones);
    }
    keys.retain(|key| shape.classify(key).is_err());
    keys.sort();
    keys.dedup();
    keys
}

fn mix(hash: u64, word: u64) -> u64 {
    (hash.rotate_left(5) ^ word).wrapping_mul(0x517C_C1B7_2722_0A95)
}

/// Order-sensitive digest of a key sequence. It does not allocate.
fn digest<'a>(keys: impl Iterator<Item = &'a [u8]>) -> u64 {
    let mut hash = 0x9E37_79B9_7F4A_7C15;
    for key in keys {
        let (words, rest) = key.as_chunks::<8>();
        for &word in words {
            hash = mix(hash, u64::from_be_bytes(word));
        }
        let tail = rest
            .iter()
            .fold(key.len() as u64, |tail, &b| (tail << 8) | u64::from(b));
        hash = mix(hash, tail);
    }
    hash
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Op {
    Contains,
    Insert,
    Remove,
    AssignIn,
    AssignOut,
    Clear,
}

/// One call with everything the model expects to observe afterwards.
struct Step {
    op: Op,
    key: usize,
    want: Result<bool, Error>,
    /// What `contains_bytes` of the same key must return next.
    after: Result<bool, Error>,
    len: usize,
    hash: u64,
}

struct Script {
    capacity: usize,
    /// Addresses first, then `valid..` holds the invalid keys.
    keys: Vec<Vec<u8>>,
    valid: usize,
    steps: Vec<Step>,
    /// Calls refused for capacity, calls rejected for the key, effective edits.
    refused: usize,
    rejected: usize,
    changed: usize,
}

struct Writer<'a> {
    shape: &'a Shape,
    model: BTreeSet<Vec<u8>>,
    script: Script,
}

impl Writer<'_> {
    fn push(&mut self, op: Op, key: usize) {
        let bytes = &self.script.keys[key];
        let checked = self.shape.classify(bytes);
        let want = match (op, checked) {
            (Op::Clear, _) => {
                self.model.clear();
                Ok(false)
            }
            (_, Err(error)) => Err(error),
            (Op::Contains, _) => Ok(self.model.contains(bytes)),
            (Op::Insert | Op::AssignIn, _) => {
                if self.model.contains(bytes) {
                    Ok(false)
                } else if self.model.len() == self.script.capacity {
                    Err(Error::Capacity)
                } else {
                    self.model.insert(bytes.clone());
                    Ok(true)
                }
            }
            (Op::Remove | Op::AssignOut, _) => Ok(self.model.remove(bytes)),
        };
        match want {
            Err(Error::Capacity) => self.script.refused += 1,
            Err(_) => self.script.rejected += 1,
            Ok(true) => self.script.changed += 1,
            Ok(false) => {}
        }
        self.script.steps.push(Step {
            op,
            key,
            want,
            after: checked.map(|()| self.model.contains(bytes)),
            len: self.model.len(),
            hash: digest(self.model.iter().map(Vec::as_slice)),
        });
    }

    /// One random call. `grow` is the percentage of edits that insert.
    fn random(&mut self, rng: &mut Rng, grow: usize) {
        let (valid, total) = (self.script.valid, self.script.keys.len());
        let key = if valid == 0 || rng.below(12) == 0 {
            valid + rng.below(total - valid)
        } else {
            rng.below(valid)
        };
        let op = match rng.below(100) {
            0 if rng.below(8) == 0 => Op::Clear,
            0..15 => Op::Contains,
            _ => match (rng.below(100) < grow, rng.below(2) == 0) {
                (true, true) => Op::Insert,
                (true, false) => Op::AssignIn,
                (false, true) => Op::Remove,
                (false, false) => Op::AssignOut,
            },
        };
        self.push(op, key);
    }

    /// Insert addresses in a fresh order until the set or the pool runs out.
    fn fill(&mut self, rng: &mut Rng, order: &mut [usize]) {
        rng.shuffle(order);
        for (i, &key) in order.iter().enumerate() {
            if self.model.len() == self.script.capacity {
                break;
            }
            self.push(if i % 2 == 0 { Op::Insert } else { Op::AssignIn }, key);
        }
    }

    /// Every call on a few absent keys, a few members and every invalid key.
    /// On a full set none of these changes membership.
    fn probe(&mut self) {
        let (mut absent, mut present) = (0, 0);
        for key in 0..self.script.valid {
            let member = self.model.contains(&self.script.keys[key]);
            let seen = if member { &mut present } else { &mut absent };
            if *seen == 4 {
                continue;
            }
            *seen += 1;
            let ops: &[Op] = if member {
                &[Op::Insert, Op::AssignIn, Op::Contains]
            } else {
                &[
                    Op::Insert,
                    Op::AssignIn,
                    Op::Contains,
                    Op::Remove,
                    Op::AssignOut,
                ]
            };
            for &op in ops {
                self.push(op, key);
            }
        }
        for key in self.script.valid..self.script.keys.len() {
            for op in [
                Op::Contains,
                Op::Insert,
                Op::Remove,
                Op::AssignIn,
                Op::AssignOut,
            ] {
                self.push(op, key);
            }
        }
    }
}

/// Bytes of live keys that the random phases may hash per script.
const BUDGET: usize = 1 << 20;

/// Grow, fill, probe at the limit, shrink, clear, refill, probe and drain.
fn script(shape: &Shape, capacity: usize, seed: u64) -> Script {
    let mut rng = Rng(seed);
    let mut keys = pool(shape, &mut rng, capacity + capacity / 2 + 4);
    let valid = keys.len();
    keys.extend(invalid(shape));
    let free = (BUDGET / (capacity * shape.stride).max(1)).clamp(80, 500);
    let mut writer = Writer {
        shape,
        model: BTreeSet::new(),
        script: Script {
            capacity,
            keys,
            valid,
            steps: Vec::new(),
            refused: 0,
            rejected: 0,
            changed: 0,
        },
    };
    let mut order: Vec<usize> = (0..valid).collect();
    for _ in 0..free {
        writer.random(&mut rng, 65);
    }
    writer.fill(&mut rng, &mut order);
    writer.probe();
    for _ in 0..free {
        writer.random(&mut rng, 35);
    }
    writer.push(Op::Clear, 0);
    writer.probe();
    writer.fill(&mut rng, &mut order);
    writer.probe();
    rng.shuffle(&mut order);
    for (i, &key) in order.iter().enumerate() {
        writer.push(
            if i % 2 == 0 {
                Op::Remove
            } else {
                Op::AssignOut
            },
            key,
        );
    }
    for &key in &order {
        writer.push(Op::Contains, key);
    }
    writer.push(Op::Clear, 0);
    writer.script
}

/// Compare every observer with the model's record without allocating.
fn observe<S: Api + ?Sized>(
    set: &S,
    shape: &Shape,
    capacity: usize,
    len: usize,
    hash: u64,
) -> Result<(), &'static str> {
    if set.len() != len {
        return Err("len");
    }
    if set.is_empty() != (len == 0) {
        return Err("is_empty");
    }
    if set.capacity() != capacity {
        return Err("capacity");
    }
    if set.domain() != shape.domain {
        return Err("domain");
    }
    let bytes = set.as_bytes();
    if bytes.len() != len * shape.stride {
        return Err("as_bytes length");
    }
    let mut keys = bytes.chunks_exact(shape.stride);
    if let Some(mut low) = keys.next() {
        for key in keys {
            if low >= key {
                return Err("as_bytes order");
            }
            low = key;
        }
    }
    if digest(bytes.chunks_exact(shape.stride)) != hash {
        return Err("as_bytes content");
    }
    Ok(())
}

/// Replay a script without allocating. Reports the first step that differs.
fn replay<S: Api + ?Sized>(
    set: &mut S,
    script: &Script,
    shape: &Shape,
) -> Result<(), (usize, &'static str)> {
    observe(set, shape, script.capacity, 0, digest([].into_iter())).map_err(|what| (0, what))?;
    for (index, step) in script.steps.iter().enumerate() {
        let key = script.keys[step.key].as_slice();
        let got = match step.op {
            Op::Contains => set.contains_bytes(key),
            Op::Insert => set.insert(key),
            Op::Remove => set.remove(key),
            Op::AssignIn => set.assign(key, true),
            Op::AssignOut => set.assign(key, false),
            Op::Clear => {
                set.clear();
                Ok(false)
            }
        };
        if got != step.want {
            return Err((index, "result"));
        }
        if set.contains_bytes(key) != step.after {
            return Err((index, "membership afterwards"));
        }
        observe(set, shape, script.capacity, step.len, step.hash).map_err(|what| (index, what))?;
    }
    Ok(())
}

fn explain(script: &Script, outcome: Result<(), (usize, &'static str)>) -> String {
    match outcome {
        Ok(()) => "agrees".into(),
        Err((index, what)) => {
            let step = &script.steps[index];
            format!(
                "{what} differs at step {index} of {}: {:?} key {:02x?} want {:?} then len {}",
                script.steps.len(),
                step.op,
                script.keys[step.key],
                step.want,
                step.len
            )
        }
    }
}

const CAPACITIES: [usize; 7] = [0, 1, 2, 3, 8, 33, 150];
const GUARD: usize = 32;

#[test]
fn both_storages_match_the_model_without_touching_the_heap() {
    let (mut scripts, mut refused, mut rejected, mut changed) = (0, 0, 0, 0);
    for (number, shape) in shapes().iter().enumerate() {
        for capacity in CAPACITIES {
            let seed = 0x4D32_3200 + 97 * number as u64 + capacity as u64;
            let script = script(shape, capacity, seed);
            let label = format!("{} capacity {capacity} seed {seed:#x}", shape.label());
            for key in &script.keys {
                // The library's own validator agrees with this file's rule.
                let checked = shape.domain.address(key).map(|_| ());
                assert_eq!(checked, shape.classify(key), "{label} key {key:02x?}");
            }
            if script.valid > capacity {
                assert!(script.refused > 0, "{label} never reached the limit");
            }
            let bytes = capacity * shape.stride;

            let (made, spent): (Result<FixedSet, Error>, Heap) =
                measure(|| FixedSet::new(shape.domain, capacity));
            let mut set = made.unwrap_or_else(|error| panic!("{label} new: {error}"));
            let block = Heap {
                allocs: usize::from(bytes != 0),
                bytes,
                ..QUIET
            };
            assert_eq!(spent, block, "{label} owned construction");
            let (outcome, spent) = measure(|| replay(&mut set, &script, shape));
            assert!(
                outcome.is_ok(),
                "{label} owned {}",
                explain(&script, outcome)
            );
            assert_eq!(spent, QUIET, "{label} owned calls");
            let ((), spent) = measure(move || drop(set));
            let release = Heap {
                frees: usize::from(bytes != 0),
                ..QUIET
            };
            assert_eq!(spent, release, "{label} owned drop");

            // A borrowed buffer of stale bytes between two guards.
            let mut backing = vec![0xA5u8; bytes + 2 * GUARD];
            let (low, rest) = backing.split_at_mut(GUARD);
            let (buffer, high) = rest.split_at_mut(bytes);
            let (made, spent) = measure(move || FixedSet::from_buffer(shape.domain, buffer));
            let mut set = made.unwrap_or_else(|error| panic!("{label} from_buffer: {error}"));
            assert_eq!(spent, QUIET, "{label} borrowed construction");
            let (outcome, spent) = measure(|| replay(&mut set, &script, shape));
            assert!(
                outcome.is_ok(),
                "{label} borrowed {}",
                explain(&script, outcome)
            );
            assert_eq!(spent, QUIET, "{label} borrowed calls");
            let ((), spent) = measure(move || {
                let _released = set;
            });
            assert_eq!(spent, QUIET, "{label} borrowed drop");
            assert!(
                low.iter().chain(high.iter()).all(|&b| b == 0xA5),
                "{label} wrote outside its buffer"
            );

            scripts += 1;
            refused += script.refused;
            rejected += script.rejected;
            changed += script.changed;
        }
    }
    // The generator must keep exercising what this test claims to cover.
    assert_eq!(scripts, 52 * CAPACITIES.len());
    assert!(refused > 2_000 && rejected > 20_000 && changed > 40_000);
}

/// Keys in increasing numeric order by construction, so the expected bytes
/// do not depend on any byte comparison in this file.
fn ladder(width: usize) -> Vec<Vec<u8>> {
    let stride = width.div_ceil(8);
    let limit = if width >= 128 {
        u128::MAX
    } else {
        (1 << width) - 1
    };
    let mut values: Vec<u128> = [
        0,
        1,
        2,
        0x7F,
        0x80,
        0xFF,
        0x100,
        0x101,
        0x7FFF,
        0x8000,
        0xFFFF,
        0x1_0000,
        0x7FFF_FFFF,
        0x8000_0000,
        0xFFFF_FFFF,
        1 << 32,
        (1 << 63) - 1,
        1 << 63,
        u64::MAX as u128,
        1 << 64,
        (1 << 127) - 1,
        1 << 127,
        u128::MAX,
        limit,
    ]
    .into_iter()
    .filter(|&value| value <= limit)
    .collect();
    values.sort_unstable();
    values.dedup();
    let mut keys: Vec<Vec<u8>> = values.iter().map(|&value| be(stride, value)).collect();
    if stride >= 33 {
        // The same nonzero values just below the first byte. Each exceeds
        // 2^128 and they differ from one another only near the front.
        for &value in &values[1..] {
            let mut key = vec![0; stride];
            key[1..17].copy_from_slice(&value.to_be_bytes());
            keys.push(key);
        }
    }
    keys
}

fn orders(n: usize, rng: &mut Rng) -> Vec<Vec<usize>> {
    let up: Vec<usize> = (0..n).collect();
    let down: Vec<usize> = up.iter().rev().copied().collect();
    // Alternate between the two ends, then the same from the middle out.
    let pinch: Vec<usize> = (0..n)
        .map(|i| if i % 2 == 0 { i / 2 } else { n - 1 - i / 2 })
        .collect();
    let spread: Vec<usize> = pinch.iter().rev().copied().collect();
    let (mut first, mut second) = (up.clone(), up.clone());
    rng.shuffle(&mut first);
    rng.shuffle(&mut second);
    vec![up, down, pinch, spread, first, second]
}

#[test]
fn every_arrival_and_departure_order_keeps_the_keys_sorted() {
    let mut rng = Rng(0x4D32_32AA);
    for width in [8, 9, 16, 31, 32, 33, 64, 65, 128, 264, 1023, 1024] {
        let domain = Domain::new(width).unwrap();
        let rungs = ladder(width);
        let orders = orders(rungs.len(), &mut rng);
        on_both(domain, rungs.len(), |set, storage| {
            for (i, arrive) in orders.iter().enumerate() {
                for (j, depart) in orders.iter().enumerate() {
                    let label = format!("width {width} {storage} arrive {i} depart {j}");
                    let mut live = vec![false; rungs.len()];
                    let sorted = |live: &[bool]| -> Vec<u8> {
                        let members = rungs.iter().zip(live).filter(|(_, on)| **on);
                        members.flat_map(|(key, _)| key.iter().copied()).collect()
                    };
                    for &rank in arrive {
                        assert_eq!(set.insert(&rungs[rank]), Ok(true), "{label}");
                        live[rank] = true;
                        assert_eq!(set.as_bytes(), sorted(&live), "{label} after {rank}");
                    }
                    assert_eq!(set.len(), set.capacity(), "{label}");
                    for &rank in depart {
                        assert_eq!(set.remove(&rungs[rank]), Ok(true), "{label}");
                        live[rank] = false;
                        assert_eq!(set.as_bytes(), sorted(&live), "{label} after {rank}");
                    }
                    assert!(set.is_empty(), "{label}");
                }
            }
        });
    }
}

#[test]
fn zero_capacity_answers_every_call() -> Result<(), Error> {
    let nothing = Domain::with_len(8, 0u64)?;
    for domain in [
        Domain::new(1)?,
        Domain::new(8)?,
        Domain::with_len(9, 256u64)?,
        Domain::new(1024)?,
        nothing,
    ] {
        let zero = vec![0; domain.byte_len()];
        let long = vec![0; domain.byte_len() + 1];
        let admitted = domain != nothing;
        let ((), spent) = measure(|| {
            on_both(domain, 0, |set, storage| {
                let refuse = if admitted {
                    Err(Error::Capacity)
                } else {
                    Err(Error::OutOfDomain)
                };
                let absent = if admitted { Ok(false) } else { refuse };
                for _ in 0..2 {
                    assert_eq!(set.insert(&zero), refuse, "{storage}");
                    assert_eq!(set.assign(&zero, true), refuse, "{storage}");
                    assert_eq!(set.contains_bytes(&zero), absent, "{storage}");
                    assert_eq!(set.remove(&zero), absent, "{storage}");
                    assert_eq!(set.assign(&zero, false), absent, "{storage}");
                    // A malformed key is reported as such, full or not.
                    assert_eq!(set.insert(&long), Err(Error::WrongLength), "{storage}");
                    assert_eq!(set.assign(&[], true), Err(Error::WrongLength), "{storage}");
                    assert_eq!(set.remove(&long), Err(Error::WrongLength), "{storage}");
                    assert_eq!(set.contains_bytes(&[]), Err(Error::WrongLength));
                    assert_eq!((set.len(), set.capacity()), (0, 0), "{storage}");
                    assert!(set.is_empty() && set.as_bytes().is_empty(), "{storage}");
                    assert_eq!(set.domain(), domain, "{storage}");
                    set.clear();
                }
            });
        });
        // Neither constructor, call nor drop needs the heap. The only
        // request is this test's own zero-length buffer, which asks for none.
        assert_eq!(spent, QUIET, "width {}", domain.width());
    }
    Ok(())
}

#[test]
fn a_full_set_refuses_new_keys_and_nothing_else() -> Result<(), Error> {
    let domain = Domain::with_len(16, 45u64)?;
    let key = |value: u16| value.to_be_bytes();
    on_both(domain, 4, |set, storage| {
        for value in [30, 10, 40, 20] {
            assert_eq!(set.insert(&key(value)), Ok(true), "{storage}");
        }
        let full = [key(10), key(20), key(30), key(40)].concat();
        for _ in 0..2 {
            // Below, between and above the members, by both spellings.
            for value in [0, 5, 25, 35, 44] {
                assert_eq!(set.insert(&key(value)), Err(Error::Capacity), "{storage}");
                let assigned = set.assign(&key(value), true);
                assert_eq!(assigned, Err(Error::Capacity), "{storage}");
                assert_eq!(set.contains_bytes(&key(value)), Ok(false), "{storage}");
                assert_eq!(set.remove(&key(value)), Ok(false), "{storage}");
                assert_eq!(set.assign(&key(value), false), Ok(false), "{storage}");
            }
            for value in [10, 20, 30, 40] {
                assert_eq!(set.insert(&key(value)), Ok(false), "{storage}");
                assert_eq!(set.assign(&key(value), true), Ok(false), "{storage}");
                assert_eq!(set.contains_bytes(&key(value)), Ok(true), "{storage}");
            }
            // The key's own fault is reported before the lack of room.
            assert_eq!(set.insert(&key(45)), Err(Error::OutOfDomain), "{storage}");
            let outside = set.assign(&key(0xFFFF), true);
            assert_eq!(outside, Err(Error::OutOfDomain), "{storage}");
            assert_eq!(set.insert(&[10]), Err(Error::WrongLength), "{storage}");
            assert_eq!(
                set.insert(&[0, 0, 10]),
                Err(Error::WrongLength),
                "{storage}"
            );
            assert_eq!((set.len(), set.capacity()), (4, 4), "{storage}");
            assert_eq!(set.as_bytes(), full, "{storage}");
        }
        // One departure makes room for exactly one arrival.
        assert_eq!(set.remove(&key(20)), Ok(true), "{storage}");
        assert_eq!(set.assign(&key(25), true), Ok(true), "{storage}");
        assert_eq!(set.insert(&key(20)), Err(Error::Capacity), "{storage}");
        let swapped = [key(10), key(25), key(30), key(40)].concat();
        assert_eq!(set.as_bytes(), swapped, "{storage}");
        set.clear();
        assert_eq!((set.len(), set.capacity()), (0, 4), "{storage}");
        for value in [44, 43, 42, 41] {
            assert_eq!(set.insert(&key(value)), Ok(true), "{storage}");
        }
        assert_eq!(set.insert(&key(40)), Err(Error::Capacity), "{storage}");
        let top = [key(41), key(42), key(43), key(44)].concat();
        assert_eq!(set.as_bytes(), top, "{storage}");
    });
    Ok(())
}

#[test]
fn departed_keys_and_stale_buffer_bytes_are_not_members() -> Result<(), Error> {
    let domain = Domain::new(8)?;
    // Bytes that would read as four sorted members if they were live.
    let mut buffer = [1, 2, 3, 4];
    let mut set = borrowed(domain, &mut buffer);
    assert!(set.is_empty() && set.as_bytes().is_empty());
    for value in 0..=5 {
        assert_eq!(set.contains_bytes(&[value]), Ok(false));
        assert_eq!(set.remove(&[value]), Ok(false));
    }
    on_both(domain, 4, |set, storage| {
        for value in [1, 2, 3, 4] {
            assert_eq!(set.insert(&[value]), Ok(true), "{storage}");
        }
        // The last slot may still hold 4 once it has left.
        assert_eq!(set.remove(&[4]), Ok(true), "{storage}");
        assert_eq!(set.contains_bytes(&[4]), Ok(false), "{storage}");
        assert_eq!(set.remove(&[4]), Ok(false), "{storage}");
        assert_eq!(set.as_bytes(), [1, 2, 3], "{storage}");
        // Closing the gap at the front may leave a second copy of 3 behind.
        assert_eq!(set.remove(&[1]), Ok(true), "{storage}");
        assert_eq!(set.as_bytes(), [2, 3], "{storage}");
        assert_eq!(set.remove(&[3]), Ok(true), "{storage}");
        assert_eq!(set.contains_bytes(&[3]), Ok(false), "{storage}");
        assert_eq!(set.remove(&[3]), Ok(false), "{storage}");
        assert_eq!(set.insert(&[4]), Ok(true), "{storage}");
        assert_eq!(set.as_bytes(), [2, 4], "{storage}");
        set.clear();
        for value in 0..=5 {
            assert_eq!(set.contains_bytes(&[value]), Ok(false), "{storage}");
            assert_eq!(set.assign(&[value], false), Ok(false), "{storage}");
        }
        assert_eq!(set.insert(&[3]), Ok(true), "{storage}");
        assert_eq!(set.as_bytes(), [3], "{storage}");
    });
    Ok(())
}

#[test]
fn a_borrowed_buffer_must_hold_whole_keys_and_keeps_them() -> Result<(), Error> {
    for width in [1, 8, 9, 16, 24, 64, 65, 1024] {
        let domain = Domain::new(width)?;
        let stride = domain.byte_len();
        for len in (0..=3 * stride + 1).chain([7 * stride - 1, 7 * stride, 7 * stride + 1]) {
            let mut buffer = vec![0x5A; len];
            let (made, spent) =
                measure(|| FixedSet::from_buffer(domain, &mut buffer).map(|set| set.capacity()));
            assert_eq!(spent, QUIET, "width {width} buffer {len}");
            if len % stride == 0 {
                assert_eq!(made, Ok(len / stride), "width {width} buffer {len}");
            } else {
                assert_eq!(made, Err(Error::WrongLength), "width {width} buffer {len}");
                assert!(buffer.iter().all(|&b| b == 0x5A), "a refusal wrote bytes");
            }
        }
    }

    // The live keys are the caller's bytes, not a copy.
    let domain = Domain::with_len(24, 3u64)?;
    let mut buffer = [0xC3u8; 30];
    let range = buffer.as_ptr_range();
    {
        let mut set = borrowed(domain, &mut buffer);
        assert_eq!((set.len(), set.capacity()), (0, 10));
        for value in [2u8, 0, 1] {
            assert_eq!(set.insert(&[0, 0, value]), Ok(true));
            let live = set.as_bytes().as_ptr_range();
            assert!(range.start <= live.start && live.end <= range.end);
        }
        // Room remains, but the domain has no fourth address.
        assert_eq!(set.insert(&[0, 0, 3]), Err(Error::OutOfDomain));
        assert_eq!(set.as_bytes(), [0, 0, 0, 0, 0, 1, 0, 0, 2]);
    }
    // The same buffer serves a second set, which starts empty.
    {
        let mut again = borrowed(domain, &mut buffer);
        assert!(again.is_empty());
        assert_eq!(again.contains_bytes(&[0, 0, 1]), Ok(false));
        assert_eq!(again.insert(&[0, 0, 1]), Ok(true));
        assert_eq!(again.as_bytes(), [0, 0, 1]);
    }
    // The borrow has ended and the caller owns the bytes again.
    buffer.fill(0);
    Ok(())
}

#[test]
fn impossible_and_refused_sizes_report_capacity() -> Result<(), Error> {
    let (narrow, pair, wide) = (Domain::new(8)?, Domain::new(16)?, Domain::new(1024)?);
    let most = isize::MAX as usize;
    // The byte count overflows or exceeds what any allocation may hold.
    for (domain, capacity) in [
        (pair, usize::MAX),
        (pair, usize::MAX / 2 + 1),
        (pair, most / 2 + 1),
        (wide, usize::MAX),
        (wide, usize::MAX / 128 + 1),
        (wide, most / 128 + 1),
        (narrow, usize::MAX),
        (narrow, most + 1),
    ] {
        let (made, spent) = measure(|| FixedSet::new(domain, capacity).map(|_| ()));
        let label = format!("width {} capacity {capacity}", domain.width());
        assert_eq!(made, Err(Error::Capacity), "{label}");
        assert_eq!(spent, QUIET, "{label}");
    }
    // A representable size the allocator cannot supply. The meter returns
    // null for it, as a real allocator would.
    for (domain, capacity) in [(narrow, most), (pair, most / 2), (wide, most / 128)] {
        let (made, spent) = measure(|| FixedSet::new(domain, capacity).map(|_| ()));
        let label = format!("width {} capacity {capacity}", domain.width());
        assert_eq!(made, Err(Error::Capacity), "{label}");
        assert_eq!((spent.reallocs, spent.frees), (0, 0), "{label}");
    }
    // An ordinary size refused once, then granted.
    REFUSE.set(48);
    let made = FixedSet::new(pair, 24).map(|_| ());
    assert_eq!(
        REFUSE.replace(0),
        0,
        "24 two-byte keys were not one 48-byte request"
    );
    assert_eq!(made, Err(Error::Capacity));
    assert_eq!(FixedSet::new(pair, 24).map(|set| set.capacity()), Ok(24));
    Ok(())
}

/// Fill, drain to one member, refill, drain to a quarter and refill, as in
/// the Decision 0004 evidence trace, then clear and fill from the top down.
fn churn(set: &mut dyn Api, keys: &[Vec<u8>]) -> usize {
    /// One for an edit that failed or changed nothing.
    fn edit(set: &mut dyn Api, key: &[u8], present: bool) -> usize {
        usize::from(set.assign(key, present) != Ok(true))
    }
    let n = keys.len();
    let mut wrong = 0;
    for key in keys {
        wrong += edit(set, key, true);
    }
    for key in keys[1..].iter().rev() {
        wrong += edit(set, key, false);
    }
    for key in &keys[1..] {
        wrong += edit(set, key, true);
    }
    for key in keys[n / 4..].iter().rev() {
        wrong += edit(set, key, false);
    }
    for key in &keys[n / 4..] {
        wrong += edit(set, key, true);
    }
    wrong += usize::from(set.len() != n || set.capacity() != n);
    wrong += usize::from(set.insert(&keys[0]) != Ok(false));
    set.clear();
    wrong += usize::from(!set.is_empty() || set.capacity() != n);
    // Each arrival now lands in front of every member.
    for key in keys.iter().rev() {
        wrong += edit(set, key, true);
    }
    wrong += usize::from(set.as_bytes().len() != n * keys[0].len());
    wrong
}

#[test]
fn churn_refill_and_clear_reuse_the_original_storage() -> Result<(), Error> {
    let cases: [(usize, usize); 4] = [(32, 1024), (16, 4096), (64, 513), (1024, 96)];
    for (width, n) in cases {
        let domain = Domain::new(width)?;
        let stride = domain.byte_len();
        let keys: Vec<Vec<u8>> = (0..n).map(|i| be(stride, 3 * i as u128)).collect();
        let sorted = keys.concat();

        let mut set = owned(domain, n);
        let (wrong, spent) = measure(|| churn(&mut set, &keys));
        assert_eq!((wrong, spent), (0, QUIET), "width {width} owned");
        assert_eq!(set.as_bytes(), sorted, "width {width} owned");

        let mut buffer = vec![0x77; n * stride];
        let mut set = borrowed(domain, &mut buffer);
        let (wrong, spent) = measure(|| churn(&mut set, &keys));
        assert_eq!((wrong, spent), (0, QUIET), "width {width} borrowed");
        assert_eq!(set.as_bytes(), sorted, "width {width} borrowed");
    }
    Ok(())
}

#[test]
fn clipped_lengths_bound_membership_before_capacity() -> Result<(), Error> {
    // 256 addresses in nine bits: the endpoint sits on a byte boundary.
    let domain = Domain::with_len(9, 256u64)?;
    on_both(domain, 2, |set, storage| {
        assert_eq!(set.insert(&[0, 255]), Ok(true), "{storage}");
        assert_eq!(set.insert(&[1, 0]), Err(Error::OutOfDomain), "{storage}");
        assert_eq!(set.insert(&[1, 255]), Err(Error::OutOfDomain), "{storage}");
        assert_eq!(set.insert(&[2, 0]), Err(Error::NonzeroPadding), "{storage}");
        let ones = set.contains_bytes(&[255, 255]);
        assert_eq!(ones, Err(Error::NonzeroPadding), "{storage}");
        assert_eq!(set.remove(&[255]), Err(Error::WrongLength), "{storage}");
        assert_eq!(set.insert(&[0, 0]), Ok(true), "{storage}");
        assert_eq!(set.insert(&[0, 1]), Err(Error::Capacity), "{storage}");
        assert_eq!(set.insert(&[1, 0]), Err(Error::OutOfDomain), "{storage}");
        assert_eq!(set.as_bytes(), [0, 0, 0, 255], "{storage}");
    });

    // One address in 64 bits, with room for more than the domain holds.
    let domain = Domain::with_len(64, 1u64)?;
    on_both(domain, 3, |set, storage| {
        assert_eq!(set.insert(&[0; 8]), Ok(true), "{storage}");
        assert_eq!(set.insert(&[0; 8]), Ok(false), "{storage}");
        let one = 1u64.to_be_bytes();
        assert_eq!(set.insert(&one), Err(Error::OutOfDomain), "{storage}");
        assert_eq!(
            set.contains_bytes(&one),
            Err(Error::OutOfDomain),
            "{storage}"
        );
        assert_eq!(
            set.assign(&one, false),
            Err(Error::OutOfDomain),
            "{storage}"
        );
        assert_eq!((set.len(), set.capacity()), (1, 3), "{storage}");
    });

    // No address at all.
    let domain = Domain::with_len(8, 0u64)?;
    on_both(domain, 4, |set, storage| {
        for value in [0, 1, 255] {
            assert_eq!(set.insert(&[value]), Err(Error::OutOfDomain), "{storage}");
            let probe = set.contains_bytes(&[value]);
            assert_eq!(probe, Err(Error::OutOfDomain), "{storage}");
            assert_eq!(set.remove(&[value]), Err(Error::OutOfDomain), "{storage}");
        }
        assert!(set.is_empty(), "{storage}");
    });

    // Half of the 1,024-bit universe: the endpoint differs in the top bit.
    let mut end = [0u8; 128];
    end[0] = 0x80;
    let whole = Domain::new(1024)?;
    let domain = Domain::with_len(1024, Count::from_be_bytes(whole, &end)?)?;
    let mut last = [0xFFu8; 128];
    last[0] = 0x7F;
    on_both(domain, 2, |set, storage| {
        assert_eq!(set.insert(&last), Ok(true), "{storage}");
        assert_eq!(set.insert(&end), Err(Error::OutOfDomain), "{storage}");
        assert_eq!(
            set.insert(&[0xFF; 128]),
            Err(Error::OutOfDomain),
            "{storage}"
        );
        assert_eq!(set.insert(&[0; 128]), Ok(true), "{storage}");
        assert_eq!(set.as_bytes(), [[0; 128], last].concat(), "{storage}");
    });
    Ok(())
}

#[test]
fn the_default_storage_parameter_is_an_owned_vector() -> Result<(), Error> {
    fn explicit(set: &FixedSet<Vec<u8>>) -> usize {
        set.capacity()
    }
    let set: FixedSet = FixedSet::new(Domain::new(12)?, 5)?;
    assert_eq!(explicit(&set), 5);
    assert_eq!(set.domain(), Domain::new(12)?);
    Ok(())
}

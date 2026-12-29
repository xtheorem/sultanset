//! Word access to big-endian keys and portable bit gather and scatter.
//! Word 0 holds the least significant 64 bits. Within each word, `Step`
//! moves the selected bits in six halving shifts, after the parallel suffix
//! method in Hacker's Delight, section 7-4.

/// Words in the widest key, 1,024 bits.
pub const WORDS: usize = 16;
pub type Words = [u64; WORDS];

/// Read word `i` of a big-endian number. Missing high bytes are zero.
#[inline]
pub fn load(key: &[u8], i: usize) -> u64 {
    let end = key.len() - 8 * i;
    if let Some(chunk) = key[..end].last_chunk() {
        return u64::from_be_bytes(*chunk);
    }
    match end {
        0 => 0,
        1 => u64::from(key[0]),
        2 => u64::from(u16::from_be_bytes([key[0], key[1]])),
        3 => u64::from(u32::from_be_bytes([0, key[0], key[1], key[2]])),
        4 => u64::from(u32::from_be_bytes([key[0], key[1], key[2], key[3]])),
        _ => {
            let mut word = [0; 8];
            word[8 - end..].copy_from_slice(&key[..end]);
            u64::from_be_bytes(word)
        }
    }
}

/// Write word `i` of a big-endian number, dropping bytes above its end.
#[inline]
pub fn store(key: &mut [u8], i: usize, value: u64) {
    let end = key.len() - 8 * i;
    let word = value.to_be_bytes();
    if let Some(chunk) = key[..end].last_chunk_mut() {
        *chunk = word;
    } else {
        key[..end].copy_from_slice(&word[8 - end..]);
    }
}

/// Read a whole number of at most 128 bytes.
#[inline]
pub fn words(key: &[u8]) -> Words {
    let mut out = [0; WORDS];
    for (i, word) in out[..key.len().div_ceil(8)].iter_mut().enumerate() {
        *word = load(key, i);
    }
    out
}

/// Moves for one key word with at least one selected bit.
pub struct Step {
    pub mask: u64,
    /// Bits to shift right by 1, 2, 4, 8, 16 and 32 when gathering.
    moves: [u64; 6],
    /// Selected bits in all lower words.
    pub at: u16,
    pub word: u8,
    /// Trailing zeros when `mask` is one contiguous run of bits, else `u8::MAX`.
    shift: u8,
}

const _: () = assert!(size_of::<Step>() == size_of::<[u64; 7]>() + align_of::<u64>());

fn contiguous_shift(mask: u64) -> u8 {
    debug_assert_ne!(mask, 0);
    let shift = mask.trailing_zeros();
    let shifted = mask >> shift;
    if shifted & shifted.wrapping_add(1) == 0 {
        shift as u8
    } else {
        u8::MAX
    }
}

/// One step per nonzero mask word, in increasing significance.
pub fn plan(masks: &Words) -> impl Iterator<Item = Step> + '_ {
    let mut at = 0;
    let active = masks.iter().enumerate().filter(|(_, mask)| **mask != 0);
    active.map(move |(word, &mask)| {
        let step = Step {
            mask,
            moves: moves(mask),
            at,
            word: word as u8,
            shift: contiguous_shift(mask),
        };
        at += mask.count_ones() as u16;
        step
    })
}

fn moves(mut mask: u64) -> [u64; 6] {
    // Each selected bit moves right by the number of clear bits below it.
    // Round i handles bit i of that distance.
    let mut clear = !mask << 1;
    std::array::from_fn(|i| {
        // Parity of the clear bits below each position.
        let odd = (0..6).fold(clear, |x, j| x ^ (x << (1 << j)));
        let moving = odd & mask;
        mask = (mask ^ moving) | (moving >> (1 << i));
        clear &= !odd;
        moving
    })
}

impl Step {
    #[inline]
    pub fn gather(&self, word: u64) -> u64 {
        if self.shift < 64 {
            return (word & self.mask) >> self.shift;
        }
        let mut x = word & self.mask;
        let m = self.moves;
        let t = x & m[0];
        x = (x ^ t) | (t >> 1);
        let t = x & m[1];
        x = (x ^ t) | (t >> 2);
        let t = x & m[2];
        x = (x ^ t) | (t >> 4);
        let t = x & m[3];
        x = (x ^ t) | (t >> 8);
        let t = x & m[4];
        x = (x ^ t) | (t >> 16);
        let t = x & m[5];
        (x ^ t) | (t >> 32)
    }

    #[inline]
    pub fn scatter(&self, mut x: u64) -> u64 {
        if self.shift < 64 {
            return (x << self.shift) & self.mask;
        }
        for (i, &moving) in self.moves.iter().enumerate().rev() {
            x = (x & !moving) | ((x << (1 << i)) & moving);
        }
        x & self.mask
    }

    /// The shift to the lowest selected bit if all selected bits are adjacent.
    pub fn contiguous(&self) -> Option<u32> {
        (self.shift < 64).then_some(self.shift.into())
    }

    /// [`Self::scatter`] for a mask in the low 32 bits. Nothing moves by 32
    /// there, and the branch-free half-width moves suit vector registers.
    pub fn scatter32(&self) -> impl Fn(u32) -> u32 + use<> {
        debug_assert!(u32::try_from(self.mask).is_ok());
        let mask = self.mask as u32;
        let [m0, m1, m2, m3, m4, _] = self.moves.map(|moving| moving as u32);
        move |mut x| {
            x = (x & !m4) | ((x << 16) & m4);
            x = (x & !m3) | ((x << 8) & m3);
            x = (x & !m2) | ((x << 4) & m2);
            x = (x & !m1) | ((x << 2) & m1);
            x = (x & !m0) | ((x << 1) & m0);
            x & mask
        }
    }
}

/// Collect the selected bits of a key into one number, keeping their order.
#[inline]
pub fn gather(steps: &[Step], key: &[u8]) -> Words {
    let mut out = [0; WORDS];
    for step in steps {
        let bits = step.gather(load(key, step.word.into()));
        let (i, shift) = (usize::from(step.at / 64), step.at % 64);
        out[i] |= bits << shift;
        // A carry into the next word implies that a next word exists.
        let carry = (bits >> 1) >> (63 - shift);
        if carry != 0 {
            out[i + 1] |= carry;
        }
    }
    out
}

/// Replace every active word of `key` with its template bits and the
/// matching bits of a gathered number.
#[inline]
pub fn scatter(steps: &[Step], gathered: &Words, template: &[u8], key: &mut [u8]) {
    for step in steps {
        let (i, shift) = (usize::from(step.at / 64), step.at % 64);
        let above = gathered.get(i + 1).copied().unwrap_or(0);
        let bits = (gathered[i] >> shift) | ((above << 1) << (63 - shift));
        let word = step.word.into();
        store(key, word, load(template, word) | step.scatter(bits));
    }
}

/// Scatter up to 64 gathered bits into the active words of `key`.
#[inline]
pub fn scatter_u64(steps: &[Step], gathered: u64, template: &[u8], key: &mut [u8]) {
    for step in steps {
        let bits = gathered >> step.at;
        let word = step.word.into();
        store(key, word, load(template, word) | step.scatter(bits));
    }
}

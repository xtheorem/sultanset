//! One bitmap has an extra low coordinate bit. Its even or odd positions
//! correspond in order to a contiguous block in the other bitmap.

/// Pack the even positions of a word, low to high. Each stage closes
/// half the gaps. The caller shifts odd positions into place if needed.
#[inline]
fn compact(word: u64) -> u32 {
    let x = word & 0x5555_5555_5555_5555;
    let x = (x | x >> 1) & 0x3333_3333_3333_3333;
    let x = (x | x >> 2) & 0x0f0f_0f0f_0f0f_0f0f;
    let x = (x | x >> 4) & 0x00ff_00ff_00ff_00ff;
    let x = (x | x >> 8) & 0x0000_ffff_0000_ffff;
    (x | x >> 16) as u32
}

pub(super) fn count(packed: &[u8], spread: &[u8], parity: u32) -> usize {
    debug_assert_eq!(packed.len() % 4, 0);
    debug_assert_eq!(packed.len() * 2, spread.len());
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    if packed.len() >= 32 {
        return crate::prepared32::x86::count_alternating::<true, true>(packed, spread, parity);
    }
    scalar(packed, spread, parity)
}

#[inline(always)]
pub(crate) fn scalar(packed: &[u8], spread: &[u8], parity: u32) -> usize {
    packed
        .as_chunks::<4>()
        .0
        .iter()
        .zip(spread.as_chunks::<8>().0)
        .map(|(&a, &b)| {
            let selected = compact(u64::from_le_bytes(b) >> parity);
            (u32::from_le_bytes(a) & selected).count_ones() as usize
        })
        .sum()
}

#[test]
fn each_source_bit_reaches_exactly_one_lane() {
    for bit in 0..64 {
        let spread = (1u64 << bit).to_le_bytes();
        for lane in 0..32 {
            let packed = (1u32 << lane).to_le_bytes();
            for parity in 0..=1 {
                assert_eq!(
                    count(&packed, &spread, parity),
                    usize::from(bit == 2 * lane + parity)
                );
            }
        }
    }
}

//! A limit on the codebooks in the header of a Vorbis stream, for damaged files.

/// How many entries the codebooks have at most, all together. libvorbis writes 19,413 of them at
/// most, for 5.1 at its highest quality.
const MAX_ENTRIES: u64 = 65_536;

/// Symphonia itself refuses a larger codebook.
const MAX_BOOK_ENTRIES: u64 = 128 * 1024;
const MAX_BOOK_DIMENSIONS: u64 = 32;

/// Whether the codebooks in the headers stay within the limit. They are found by the number that
/// each one starts with, whatever comes before them.
pub(crate) fn has_normal_codebooks(headers: &[u8]) -> bool {
    const SYNC: u64 = 0x56_4342;
    let bits = headers
        .iter()
        .flat_map(|byte| (0..8).map(move |bit| u64::from(byte >> bit & 1)));
    // The start of a codebook takes 64 bits, with the lowest bit first: 24 of the number, 16 of the
    // dimensions and 24 of the entries.
    let mut start = 0_u64;
    let mut entries = 0;
    for bit in bits {
        start = start >> 1 | bit << 63;
        let dimensions = start >> 24 & 0xFFFF;
        let book_entries = start >> 40;
        if start & 0xFF_FFFF == SYNC
            && dimensions <= MAX_BOOK_DIMENSIONS
            && book_entries <= MAX_BOOK_ENTRIES
        {
            entries += book_entries;
        }
    }
    entries <= MAX_ENTRIES
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The start of a codebook, after `shift` other bits.
    fn codebook(shift: u32, dimensions: u16, entries: u32) -> Vec<u8> {
        let start = 0x56_4342 | u128::from(dimensions) << 24 | u128::from(entries) << 40;
        (start << shift).to_le_bytes().to_vec()
    }

    #[test]
    fn the_entries_of_all_codebooks_together_are_limited() {
        let half = codebook(0, 1, 32_768);
        let other_half = codebook(0, 32, 32_768);
        assert!(has_normal_codebooks(
            &[half.clone(), other_half.clone()].concat()
        ));

        let one_more = codebook(0, 1, 1);
        assert!(!has_normal_codebooks(
            &[half, one_more, other_half].concat()
        ));
    }

    #[test]
    fn a_codebook_is_found_at_any_bit() {
        for shift in 0..64 {
            assert!(!has_normal_codebooks(&codebook(shift, 1, 65_537)));
        }
    }

    #[test]
    fn a_codebook_that_the_decoder_refuses_does_not_count() {
        for (dimensions, entries) in [(33, 100_000), (1, 128 * 1024 + 1)] {
            assert!(has_normal_codebooks(&codebook(0, dimensions, entries)));
        }
    }
}

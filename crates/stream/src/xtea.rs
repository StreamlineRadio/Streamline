//! XTEA, the cipher that Ultravox puts over a password. It hides nothing from somebody who reads
//! the network, because the server sends the key along. It is here because the server wants it.

use std::fmt::Write as _;

use secrecy::zeroize::Zeroizing;

const BLOCK_BYTES: usize = 8;
const KEY_BYTES: usize = 16;
const CYCLES: usize = 32;
const DELTA: u32 = 0x9E37_79B9;

/// The encrypted text in hexadecimal digits, as Ultravox sends it. The key is cut or filled with
/// zeros to 16 bytes, and the text is filled with zeros to a whole number of blocks. Every block is
/// encrypted by itself.
pub(crate) fn encrypt_to_hex(text: &str, key: &[u8]) -> Zeroizing<String> {
    let mut key_bytes = [0; KEY_BYTES];
    let used = key.len().min(KEY_BYTES);
    key_bytes[..used].copy_from_slice(&key[..used]);
    let key = key_words(&key_bytes);

    let blocks = text.len().div_ceil(BLOCK_BYTES);
    // Never grows, so no copy stays behind in memory.
    let mut encrypted = Zeroizing::new(String::with_capacity(2 * BLOCK_BYTES * blocks));
    for part in text.as_bytes().chunks(BLOCK_BYTES) {
        let mut block = Zeroizing::new([0; BLOCK_BYTES]);
        block[..part.len()].copy_from_slice(part);
        for byte in encrypt_block(*block, &key) {
            let _ = write!(encrypted, "{byte:02x}");
        }
    }
    encrypted
}

fn key_words(key: &[u8; KEY_BYTES]) -> [u32; 4] {
    let (words, _) = key.as_chunks();
    std::array::from_fn(|index| u32::from_be_bytes(words[index]))
}

fn encrypt_block(block: [u8; BLOCK_BYTES], key: &[u32; 4]) -> [u8; BLOCK_BYTES] {
    let mixed = |half: u32| ((half << 4) ^ (half >> 5)).wrapping_add(half);
    let whole = u64::from_be_bytes(block);
    let (mut left, mut right) = ((whole >> 32) as u32, whole as u32);
    let mut sum = 0_u32;
    for _ in 0..CYCLES {
        let round_key = sum.wrapping_add(key[(sum & 3) as usize]);
        left = left.wrapping_add(mixed(right) ^ round_key);
        sum = sum.wrapping_add(DELTA);
        let round_key = sum.wrapping_add(key[(sum >> 11 & 3) as usize]);
        right = right.wrapping_add(mixed(left) ^ round_key);
    }
    (u64::from(left) << 32 | u64::from(right)).to_be_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    const COUNTING_KEY: [u8; KEY_BYTES] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

    /// The published test vectors of XTEA with 32 cycles.
    #[test]
    fn encrypts_the_published_test_vectors() {
        for (key, block, encrypted) in [
            (
                COUNTING_KEY,
                0x4142_4344_4546_4748_u64,
                0x497D_F3D0_7261_2CB5_u64,
            ),
            (COUNTING_KEY, 0x4141_4141_4141_4141, 0xE78F_2D13_7443_41D8),
            (COUNTING_KEY, 0x5A5B_6E27_8948_D77F, 0x4141_4141_4141_4141),
            ([0; KEY_BYTES], 0x4142_4344_4546_4748, 0xA039_0589_F8B8_EFA5),
            ([0; KEY_BYTES], 0x4141_4141_4141_4141, 0xED23_375A_821A_8C2D),
            ([0; KEY_BYTES], 0x70E1_225D_6E4E_7655, 0x4141_4141_4141_4141),
        ] {
            assert_eq!(
                encrypt_block(block.to_be_bytes(), &key_words(&key)),
                encrypted.to_be_bytes(),
                "{block:x}"
            );
        }
    }

    /// The DNAS 2.6 took these for the same passwords, also with a key of more than 16 bytes.
    #[test]
    fn the_text_goes_out_in_blocks_of_hexadecimal_digits() {
        for (text, key, encrypted) in [
            ("hackme", "foobar", "4b81147712db23fb"),
            (
                "s3cret-pass-1234",
                "foobar",
                "492c25bdc67407cc7516a75f925b2e50",
            ),
            ("p\u{e9}", "a-key-of-more-than-sixteen", "3bb3b8ac1f8056df"),
            ("", "foobar", ""),
        ] {
            assert_eq!(*encrypt_to_hex(text, key.as_bytes()), encrypted, "{text}");
        }
    }

    /// A buffer that grows leaves a copy behind that nobody wipes.
    #[test]
    fn the_encrypted_text_is_never_in_a_buffer_that_grew() {
        let encrypted = encrypt_to_hex(&"p".repeat(1_001), b"foobar");

        assert_eq!(encrypted.len(), 2_016);
        assert_eq!(encrypted.capacity(), 2_016);
    }
}

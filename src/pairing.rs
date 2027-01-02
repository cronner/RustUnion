//! Pairing codes and the pre-shared key they protect.
//!
//! The host shows a random 80-bit code as four groups of four characters. Both sides turn it
//! into a 256-bit pre-shared key for the Noise handshake. Older 120-bit codes (24 characters,
//! six groups of four) are still accepted so saved codes keep working.

use sha2::{Digest, Sha256};
use thiserror::Error;

/// Random bytes behind a new pairing code (80 bits).
const CODE_BYTES: usize = 10;
/// Base32 characters in a normalized new code (10 bytes * 8 / 5).
const CODE_CHARS: usize = 16;
/// Base32 characters in a normalized older code (15 bytes * 8 / 5).
const LEGACY_CODE_CHARS: usize = 24;
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const PSK_DOMAIN: &[u8] = b"rustunion pairing psk v1\0";
/// Fixed pre-shared key for first contact with a host that asks its user to approve a new PC.
const PAIRING_DOMAIN: &[u8] = b"rustunion pairing first contact v1\0";
/// Longest pairing code in display form accepted from the other PC (`Paired` message).
pub const MAX_DISPLAY_LEN: usize = 32;

/// Errors from parsing or generating a pairing code.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PairingError {
    /// A normalized code must be 16 characters, or 24 for an older code.
    #[error(
        "pairing code must contain 16 characters (or 24 for an older code) from A-Z and 2-7 (got {0})"
    )]
    InvalidLength(usize),
    /// The code contains a character outside the base32 alphabet.
    #[error("pairing code contains an invalid character: {0:?}")]
    InvalidCharacter(char),
    /// The operating system did not give random bytes.
    #[error("could not get random bytes: {0}")]
    Random(String),
}

fn encode_base32(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 8 / 5);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in bytes {
        acc = (acc << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((acc >> bits) & 0x1f) as usize] as char);
        }
    }
    out
}

/// Canonicalizes a user-typed code: ignores dashes and whitespace, folds ASCII case, and
/// validates the base32 alphabet. Both the current 16-character form and the older
/// 24-character form are accepted. Returns the form without dashes.
pub fn normalize_code(input: &str) -> Result<String, PairingError> {
    let cleaned: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let length = cleaned.chars().count();
    if length != CODE_CHARS && length != LEGACY_CODE_CHARS {
        return Err(PairingError::InvalidLength(length));
    }
    for ch in cleaned.chars() {
        if !ch.is_ascii() || !ALPHABET.contains(&(ch as u8)) {
            return Err(PairingError::InvalidCharacter(ch));
        }
    }
    Ok(cleaned)
}

/// Formats a normalized code in groups of four characters (four groups for a new code, six
/// groups for an older 24-character code).
pub fn display_code(canonical: &str) -> String {
    let bytes = canonical.as_bytes();
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 4);
    for (index, chunk) in bytes.chunks(4).enumerate() {
        if index > 0 {
            out.push('-');
        }
        out.push_str(&String::from_utf8_lossy(chunk));
    }
    out
}

/// Makes a fresh random pairing code in display form (16 characters, four groups of four).
pub fn generate_code() -> Result<String, PairingError> {
    let mut bytes = [0u8; CODE_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| PairingError::Random(e.to_string()))?;
    let code = encode_base32(&bytes);
    debug_assert_eq!(code.len(), CODE_CHARS);
    Ok(display_code(&code))
}

/// Fixed pre-shared key for the first contact between two PCs. The host only accepts it while
/// it shows an approval prompt, and the user on the host approves the connection only when the
/// confirmation code on both PCs matches.
pub fn pairing_psk() -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(PAIRING_DOMAIN);
    hasher.finalize().into()
}

/// Six digits in two groups of three (for example `482 913`) derived from the Noise handshake
/// hash. Both PCs see the same hash, so both show the same code while the user there approves
/// an incoming connection.
pub fn confirmation_code_from_hash(hash: &[u8]) -> String {
    let value = hash
        .first_chunk::<4>()
        .map(|bytes| u32::from_be_bytes(*bytes))
        .unwrap_or(0)
        % 1_000_000;
    format!("{:03} {:03}", value / 1_000, value % 1_000)
}

/// Derives the 32-byte Noise pre-shared key from an already normalized code.
pub fn psk_from_normalized(canonical: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(PSK_DOMAIN);
    hasher.update(canonical.as_bytes());
    hasher.finalize().into()
}

/// Normalizes `input` and derives the 32-byte Noise pre-shared key.
pub fn psk_from_code(input: &str) -> Result<[u8; 32], PairingError> {
    let canonical = normalize_code(input)?;
    Ok(psk_from_normalized(&canonical))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base32_roundtrip_edge_patterns() {
        let zeros = [0u8; CODE_BYTES];
        assert_eq!(encode_base32(&zeros), "A".repeat(CODE_CHARS));
        let ones = [0xffu8; CODE_BYTES];
        assert_eq!(encode_base32(&ones), "7".repeat(CODE_CHARS));

        let mut seq = [0u8; CODE_BYTES];
        for (i, b) in seq.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(37).wrapping_add(11);
        }
        let encoded = encode_base32(&seq);
        assert_eq!(encoded.len(), CODE_CHARS);
        assert_eq!(normalize_code(&encoded).unwrap(), encoded);

        let mut legacy = [0u8; 15];
        for (i, b) in legacy.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(53).wrapping_add(7);
        }
        let encoded = encode_base32(&legacy);
        assert_eq!(encoded.len(), LEGACY_CODE_CHARS);
        assert_eq!(normalize_code(&encoded).unwrap(), encoded);
    }

    #[test]
    fn normalize_accepts_case_spaces_and_dashes_for_new_and_old_codes() {
        let canonical = normalize_code("abcd efgh ijkl mnop").unwrap();
        assert_eq!(canonical, "ABCDEFGHIJKLMNOP");
        assert_eq!(normalize_code("ABCD-EFGH-IJKL-MNOP").unwrap(), canonical);
        assert_eq!(
            normalize_code("  ab-cd-ef-gh-ij-kl-mn-op ").unwrap(),
            canonical
        );
        assert_eq!(display_code(&canonical), "ABCD-EFGH-IJKL-MNOP");

        // Older 24-character codes still connect to hosts that already saved one.
        let legacy = normalize_code("ABCD-EFGH-IJKL-MNOP-QRST-UVWX").unwrap();
        assert_eq!(legacy, "ABCDEFGHIJKLMNOPQRSTUVWX");
        assert_eq!(
            normalize_code("abcd efgh ijkl mnop qrst uvwx").unwrap(),
            legacy
        );
        assert_eq!(display_code(&legacy), "ABCD-EFGH-IJKL-MNOP-QRST-UVWX");
    }

    #[test]
    fn normalize_rejects_bad_codes() {
        assert_eq!(normalize_code("ABC"), Err(PairingError::InvalidLength(3)));
        assert_eq!(
            normalize_code("ABCD-EFGH-IJKL-MNOP-EX"),
            Err(PairingError::InvalidLength(18))
        );
        assert_eq!(
            normalize_code("ABCD-EFGH-IJKL-MNOP-QRST-UVWX-EX"),
            Err(PairingError::InvalidLength(26))
        );
        assert_eq!(
            normalize_code("ABCD-EFGH-IJKL-MNOP-QRST-UVW0"),
            Err(PairingError::InvalidCharacter('0'))
        );
        assert_eq!(
            normalize_code("ABCD-EFGH-IJKL-MNOP-QRST-UVW1"),
            Err(PairingError::InvalidCharacter('1'))
        );
        assert_eq!(
            normalize_code("ABCD-EFGH-IJKL-MNOP-QRST-UVWØ"),
            Err(PairingError::InvalidCharacter('Ø'))
        );
    }

    #[test]
    fn generated_codes_are_shorter_valid_and_unique() {
        let a = generate_code().unwrap();
        let b = generate_code().unwrap();
        assert_ne!(a, b);
        assert_eq!(a.len(), 19); // 16 characters + 3 dashes
        let canonical = normalize_code(&a).unwrap();
        assert_eq!(canonical.len(), 16);
        assert_eq!(display_code(&canonical), a);
    }

    #[test]
    fn confirmation_codes_are_six_digits_in_two_groups() {
        let hash = Sha256::digest(b"rustunion handshake hash sample");
        let code = confirmation_code_from_hash(&hash);
        assert_eq!(code.len(), 7, "{code}");
        assert_eq!(code.as_bytes()[3], b' ');
        assert!(
            code.chars()
                .enumerate()
                .all(|(i, c)| i == 3 || c.is_ascii_digit()),
            "{code}"
        );
        // Same handshake hash on both PCs gives the same code; a different hash gives another.
        assert_eq!(confirmation_code_from_hash(&hash), code);
        let other = Sha256::digest(b"another handshake");
        assert_ne!(confirmation_code_from_hash(&other), code);
    }

    #[test]
    fn pairing_psk_is_fixed_and_distinct_from_code_keys() {
        assert_eq!(pairing_psk(), pairing_psk());
        assert_ne!(pairing_psk(), [0u8; 32]);
        assert_ne!(pairing_psk(), psk_from_code("ABCD-EFGH-IJKL-MNOP").unwrap());
    }

    #[test]
    fn psk_is_deterministic_and_code_bound() {
        let a = psk_from_code("abcd-efgh-ijkl-mnop").unwrap();
        let b = psk_from_code("ABCDEFGHIJKLMNOP").unwrap();
        let c = psk_from_code("ABCD-EFGH-IJKL-MNOQ").unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, [0u8; 32]);
        // An older 24-character code also derives a key.
        assert_ne!(
            psk_from_code("ABCD-EFGH-IJKL-MNOP-QRST-UVWX").unwrap(),
            [0u8; 32]
        );
    }
}

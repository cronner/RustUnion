//! Pairing codes and the pre-shared key they protect.
//!
//! The host shows a random 120-bit code as six groups of four characters. Both sides turn it
//! into a 256-bit pre-shared key for the Noise handshake. The code is meant to be read out
//! (or copied) once per session; it is not persisted.

use sha2::{Digest, Sha256};
use thiserror::Error;

/// Random bytes behind one pairing code (120 bits).
const CODE_BYTES: usize = 15;
/// Base32 characters in a normalized code (15 bytes * 8 / 5).
const CODE_CHARS: usize = 24;
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const PSK_DOMAIN: &[u8] = b"rustunion pairing psk v1\0";

/// Errors from parsing or generating a pairing code.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PairingError {
    /// A normalized code must be exactly 24 characters.
    #[error("pairing code must contain 24 characters from A-Z and 2-7 (got {0})")]
    InvalidLength(usize),
    /// The code contains a character outside the base32 alphabet.
    #[error("pairing code contains an invalid character: {0:?}")]
    InvalidCharacter(char),
    /// The operating system did not give random bytes.
    #[error("could not get random bytes: {0}")]
    Random(String),
}

fn encode_base32(bytes: &[u8; CODE_BYTES]) -> String {
    let mut out = String::with_capacity(CODE_CHARS);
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

fn decode_base32(code: &str) -> Result<[u8; CODE_BYTES], PairingError> {
    let chars: Vec<char> = code.chars().collect();
    if chars.len() != CODE_CHARS {
        return Err(PairingError::InvalidLength(chars.len()));
    }
    let mut out = [0u8; CODE_BYTES];
    let mut written = 0;
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &ch in &chars {
        let value = ALPHABET
            .iter()
            .position(|&b| b as char == ch)
            .ok_or(PairingError::InvalidCharacter(ch))? as u32;
        acc = (acc << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out[written] = ((acc >> bits) & 0xff) as u8;
            written += 1;
        }
    }
    if written != CODE_BYTES || bits != 0 {
        return Err(PairingError::InvalidLength(chars.len()));
    }
    Ok(out)
}

/// Canonicalizes a user-typed code: ignores dashes and whitespace, folds ASCII case, and
/// validates the base32 alphabet. Returns the 24-character form without dashes.
pub fn normalize_code(input: &str) -> Result<String, PairingError> {
    let cleaned: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let bytes = decode_base32(&cleaned)?;
    Ok(encode_base32(&bytes))
}

/// Formats a normalized code as six groups of four characters.
pub fn display_code(canonical: &str) -> String {
    canonical
        .as_bytes()
        .chunks(4)
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}

/// Makes a fresh random pairing code in display form.
pub fn generate_code() -> Result<String, PairingError> {
    let mut bytes = [0u8; CODE_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| PairingError::Random(e.to_string()))?;
    Ok(display_code(&encode_base32(&bytes)))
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
        assert_eq!(encode_base32(&zeros), "A".repeat(24));
        assert_eq!(decode_base32(&encode_base32(&zeros)).unwrap(), zeros);

        let ones = [0xffu8; CODE_BYTES];
        assert_eq!(encode_base32(&ones), "7".repeat(24));
        assert_eq!(decode_base32(&encode_base32(&ones)).unwrap(), ones);

        let mut seq = [0u8; CODE_BYTES];
        for (i, b) in seq.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(37).wrapping_add(11);
        }
        assert_eq!(decode_base32(&encode_base32(&seq)).unwrap(), seq);
    }

    #[test]
    fn normalize_accepts_case_spaces_and_dashes() {
        let canonical = normalize_code("abcd efgh ijkl mnop qrst uvwx").unwrap();
        assert_eq!(canonical, "ABCDEFGHIJKLMNOPQRSTUVWX");
        assert_eq!(
            normalize_code("ABCD-EFGH-IJKL-MNOP-QRST-UVWX").unwrap(),
            canonical
        );
        assert_eq!(
            normalize_code("  ab-cd-ef-gh-ij-kl-mn-op-qr-st-uv-wx ").unwrap(),
            canonical
        );
        assert_eq!(display_code(&canonical), "ABCD-EFGH-IJKL-MNOP-QRST-UVWX");
    }

    #[test]
    fn normalize_rejects_bad_codes() {
        assert_eq!(normalize_code("ABC"), Err(PairingError::InvalidLength(3)));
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
    fn generated_codes_are_valid_and_unique() {
        let a = generate_code().unwrap();
        let b = generate_code().unwrap();
        assert_ne!(a, b);
        assert_eq!(a.len(), 29); // 24 characters + 5 dashes
        let canonical = normalize_code(&a).unwrap();
        assert_eq!(display_code(&canonical), a);
    }

    #[test]
    fn psk_is_deterministic_and_code_bound() {
        let a = psk_from_code("abcd-efgh-ijkl-mnop-qrst-uvwx").unwrap();
        let b = psk_from_code("ABCDEFGHIJKLMNOPQRSTUVWX").unwrap();
        let c = psk_from_code("ABCD-EFGH-IJKL-MNOP-QRST-UVWY").unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, [0u8; 32]);
    }
}

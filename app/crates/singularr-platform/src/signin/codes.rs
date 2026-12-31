//! Random tokens and the codes a person types: the setup code, the reset code and the recovery
//! codes. Every random byte comes from the system's source (`ring`). A token or a code is
//! stored only as its SHA-256: each holds 50 bits or more and is tried a few times a minute at
//! most, so a fast hash is enough for it (only the password needs the slow one).

use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Crockford's base32 alphabet: no I, L, O or U, so a code read aloud or copied by hand
/// survives.
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// `n` random bytes. The system's source failing is no state the server can go on from.
pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; n];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("the system's random source answers");
    bytes
}

/// A token for a cookie: 256 random bits, as 64 hex characters.
pub fn token() -> String {
    hex::encode(random_bytes(32))
}

/// The SHA-256 of a token or a code, as 64 hex characters: the only form stored.
pub fn digest(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Whether a presented token's digest is the stored one, without saying where they differ.
pub fn digest_matches(presented: &str, stored: &str) -> bool {
    digest(presented).as_bytes().ct_eq(stored.as_bytes()).into()
}

/// A code of `groups` groups of `size` Crockford characters, joined by dashes: `K7QP-2M9X`.
/// Each character holds 5 random bits.
pub fn code(groups: usize, size: usize) -> String {
    let bytes = random_bytes(groups * size);
    let chars: Vec<char> = bytes
        .iter()
        .map(|b| CROCKFORD[(b & 31) as usize] as char)
        .collect();
    chars
        .chunks(size)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

/// A code as typed, in the one form it is hashed in: dashes and spaces dropped, upper case,
/// and the letters Crockford reads as digits (I and L as 1, O as 0) turned into them. `None`
/// when anything else is left: such a code was never made.
pub fn normalized(typed: &str) -> Option<String> {
    let mut out = String::with_capacity(typed.len());
    for c in typed.chars() {
        let c = match c.to_ascii_uppercase() {
            '-' | ' ' => continue,
            'I' | 'L' => '1',
            'O' => '0',
            c if c.is_ascii() && CROCKFORD.contains(&(c as u8)) => c,
            _ => return None,
        };
        out.push(c);
        if out.len() > 64 {
            return None;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// RFC 4648 base32 without padding: how an authenticator app is given its key.
pub fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for &b in bytes {
        buffer = (buffer << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_has_its_groups_and_reads_back_in_one_form() {
        let c = code(4, 4);
        assert_eq!(c.len(), 19, "{c}");
        assert_eq!(c.matches('-').count(), 3, "{c}");
        let plain = normalized(&c).unwrap();
        assert_eq!(plain.len(), 16);
        assert_eq!(
            normalized(&c.to_lowercase()).as_deref(),
            Some(plain.as_str())
        );
        assert_eq!(normalized(" ab-c d ").as_deref(), Some("ABCD"));
        // Crockford's look-alikes read as the digits they stand for.
        assert_eq!(normalized("iLo0").as_deref(), Some("1100"));
        assert_eq!(normalized("ab_cd"), None);
        assert_eq!(normalized("é"), None);
        assert_eq!(normalized("---"), None);
        assert_ne!(code(4, 4), code(4, 4));
    }

    #[test]
    fn a_digest_matches_its_token_only() {
        let t = token();
        assert_eq!(t.len(), 64);
        let stored = digest(&t);
        assert!(digest_matches(&t, &stored));
        assert!(!digest_matches(&t[1..], &stored));
        assert!(!digest_matches(&token(), &stored));
        assert!(!stored.contains(&t));
    }

    /// RFC 4648, section 10.
    #[test]
    fn base32_is_rfc_4648_without_padding() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "MY"),
            ("fo", "MZXQ"),
            ("foo", "MZXW6"),
            ("foob", "MZXW6YQ"),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI"),
        ] {
            assert_eq!(base32(plain.as_bytes()), encoded, "{plain}");
        }
    }
}

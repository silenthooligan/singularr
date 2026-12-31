//! The git blob id of a file's bytes.
//!
//! A listing of a git tree names each file by this id. A reader that downloads a file computes
//! the id of the bytes it got and compares: equal ids mean the same bytes.

use sha1::{Digest, Sha1};

/// The id git gives a file of these bytes: SHA-1 over `blob <length>\0` and the bytes, written
/// as forty hexadecimal digits in lower case.
pub fn id(bytes: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(b"blob ");
    hash.update(bytes.len().to_string().as_bytes());
    hash.update([0u8]);
    hash.update(bytes);
    hex(hash.finalize().as_slice())
}

/// The SHA-1 of these bytes as forty hexadecimal digits in lower case: no blob id, a plain
/// digest, as `sha1sum` prints it. The token of a path is cut from it ([`super::path_key`]).
pub fn sha1_hex(bytes: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(bytes);
    hex(hash.finalize().as_slice())
}

fn hex(digest: &[u8]) -> String {
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Whether a text is a blob id as a listing writes one: forty hexadecimal digits, lower case.
pub fn is_id(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

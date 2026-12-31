//! The password's hash: Argon2id (RFC 9106) with a salt of its own, stored as a PHC string
//! (`$argon2id$v=19$m=65536,t=3,p=4$<salt>$<hash>`, both in unpadded base64). The string carries
//! its parameters, so a hash made under other parameters still verifies and is made again at the
//! next sign-in ([`Hashing::outdated`]).

use super::codes::random_bytes;
use argon2::{Algorithm, Argon2, Block, Params, Version};
use base64ct::{Base64Unpadded, Encoding};
use subtle::ConstantTimeEq;

/// The shortest password taken, in characters.
pub const MIN_LEN: usize = 12;
/// The longest, in characters: a passphrase fits, a megabyte sent to tire the hash does not.
pub const MAX_LEN: usize = 1024;

const SALT_LEN: usize = 16;
const OUTPUT_LEN: usize = 32;

/// Argon2id's costs: memory in KiB, passes, lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hashing {
    pub memory_kib: u32,
    pub passes: u32,
    pub lanes: u32,
}

impl Hashing {
    /// RFC 9106's second recommended parameters: 64 MiB, 3 passes, 4 lanes.
    pub const RECOMMENDED: Hashing = Hashing {
        memory_kib: 64 * 1024,
        passes: 3,
        lanes: 4,
    };

    /// The cheapest Argon2 takes, for tests only: a debug build would spend seconds on each
    /// recommended hash.
    #[cfg(any(test, feature = "testkit"))]
    pub const FOR_TESTS: Hashing = Hashing {
        memory_kib: 8,
        passes: 1,
        lanes: 1,
    };

    /// The PHC string of a new hash of `password`, with a fresh salt.
    pub fn hash(self, password: &str) -> Option<String> {
        let salt = random_bytes(SALT_LEN);
        let mut out = [0u8; OUTPUT_LEN];
        self.fill(password, &salt, &mut out)?;
        Some(format!(
            "$argon2id$v=19$m={},t={},p={}${}${}",
            self.memory_kib,
            self.passes,
            self.lanes,
            Base64Unpadded::encode_string(&salt),
            Base64Unpadded::encode_string(&out)
        ))
    }

    /// Whether a stored hash was made under other parameters than these.
    pub fn outdated(self, stored: &str) -> bool {
        Phc::parse(stored).is_none_or(|phc| phc.hashing != self)
    }
}

/// A stored PHC string, read.
struct Phc {
    hashing: Hashing,
    salt: Vec<u8>,
    hash: Vec<u8>,
}

impl Phc {
    fn parse(stored: &str) -> Option<Phc> {
        let mut parts = stored.split('$');
        if !parts.next()?.is_empty() || parts.next()? != "argon2id" || parts.next()? != "v=19" {
            return None;
        }
        let mut hashing = Hashing {
            memory_kib: 0,
            passes: 0,
            lanes: 0,
        };
        for pair in parts.next()?.split(',') {
            let (name, value) = pair.split_once('=')?;
            let value: u32 = value.parse().ok()?;
            match name {
                "m" => hashing.memory_kib = value,
                "t" => hashing.passes = value,
                "p" => hashing.lanes = value,
                _ => return None,
            }
        }
        let salt = Base64Unpadded::decode_vec(parts.next()?).ok()?;
        let hash = Base64Unpadded::decode_vec(parts.next()?).ok()?;
        if parts.next().is_some() || hash.is_empty() {
            return None;
        }
        Some(Phc {
            hashing,
            salt,
            hash,
        })
    }
}

/// Whether `password` is the one `stored` was made from. A string that does not read, or
/// parameters Argon2 refuses, verify nothing.
pub fn verify(password: &str, stored: &str) -> bool {
    let Some(phc) = Phc::parse(stored) else {
        return false;
    };
    let mut out = vec![0u8; phc.hash.len()];
    if phc.hashing.fill(password, &phc.salt, &mut out).is_none() {
        return false;
    }
    out.ct_eq(&phc.hash).into()
}

impl Hashing {
    /// Hash `password` with `salt` into `out`, in memory allocated here as the parameters ask.
    /// (Without argon2's `alloc` feature, which would pull the password-hash crate into the lock.)
    fn fill(self, password: &str, salt: &[u8], out: &mut [u8]) -> Option<()> {
        let params = Params::new(self.memory_kib, self.passes, self.lanes, Some(out.len())).ok()?;
        let blocks = vec![Block::default(); params.block_count()];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into_with_memory(password.as_bytes(), salt, out, blocks)
            .ok()
    }
}

/// Why a new password is not taken, in the words the form shows.
pub fn refuse(password: &str) -> Option<&'static str> {
    let n = password.chars().count();
    if n < MIN_LEN {
        Some("Use at least 12 characters.")
    } else if n > MAX_LEN {
        Some("Use at most 1024 characters.")
    } else if password.chars().any(char::is_control) {
        Some("Use letters, digits, spaces and symbols only.")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_verifies_its_password_only_and_holds_no_part_of_it() {
        let h = Hashing::FOR_TESTS;
        let stored = h.hash("correct horse battery staple").unwrap();
        assert!(
            stored.starts_with("$argon2id$v=19$m=8,t=1,p=1$"),
            "{stored}"
        );
        assert!(!stored.contains("horse"));
        assert!(verify("correct horse battery staple", &stored));
        assert!(!verify("correct horse battery stapler", &stored));
        assert!(!verify("", &stored));
        // A salt of its own: the same password hashes differently each time.
        assert_ne!(stored, h.hash("correct horse battery staple").unwrap());
        assert!(!h.outdated(&stored));
        assert!(Hashing::RECOMMENDED.outdated(&stored));
        assert!(h.outdated("not a hash"));
        for broken in [
            "",
            "$argon2i$v=19$m=8,t=1,p=1$AAAA$AAAA",
            "$argon2id$v=19$m=8$AAAA$AAAA",
            "plain",
        ] {
            assert!(!verify("anything", broken), "{broken}");
        }
    }

    #[test]
    fn a_new_password_is_long_enough_and_plain_text() {
        assert!(refuse("short").is_some());
        assert!(refuse("eleven char").is_some());
        assert!(refuse("twelve chars").is_none());
        assert!(refuse(&"x".repeat(1025)).is_some());
        assert!(refuse("twelve chars\n").is_some());
        assert!(refuse("     twelve spaces ").is_none());
    }
}

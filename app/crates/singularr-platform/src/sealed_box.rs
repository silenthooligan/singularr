//! A value one side can only write and the other can read: sealed with a public key.
//!
//! The request site answers visitors from the internet. It writes a person's email address and
//! must not be able to read one back, its own or another's, so it holds the public key alone. The
//! private key is derived from the installation's key ([`crate::credentials`]).
//!
//! One box: a key pair of its own (X25519), the shared secret of that key and the reader's, and
//! from it with HKDF-SHA256 a key and a nonce for ChaCha20-Poly1305. The public keys and the
//! context are part of the derivation, and the context is authenticated: a box made for one
//! person does not open as another's.

use aws_lc_rs::agreement::{PrivateKey, UnparsedPublicKey, X25519, agree};
use ring::{aead, hkdf};

/// A public key, and the front of a box.
pub const KEY_LEN: usize = 32;
const VERSION: u8 = 1;
/// The version, the box's public key and the tag.
pub const OVERHEAD: usize = 1 + KEY_LEN + 16;
const SALT: &[u8] = b"singularr/sealed-box/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BoxError {
    #[error("the key cannot be used")]
    Key,
    #[error("the box does not open with this key and context")]
    Closed,
}

/// The key and the nonce, 44 bytes.
struct Material;

impl hkdf::KeyType for Material {
    fn len(&self) -> usize {
        32 + aead::NONCE_LEN
    }
}

fn material(
    shared: &[u8],
    front: &[u8],
    reader: &[u8],
) -> Result<(aead::LessSafeKey, aead::Nonce), BoxError> {
    let mut out = [0u8; 32 + aead::NONCE_LEN];
    hkdf::Salt::new(hkdf::HKDF_SHA256, SALT)
        .extract(shared)
        .expand(&[front, reader], Material)
        .and_then(|okm| okm.fill(&mut out))
        .map_err(|_| BoxError::Key)?;
    let (key, nonce) = out.split_at(32);
    let key = aead::UnboundKey::new(&aead::CHACHA20_POLY1305, key).map_err(|_| BoxError::Key)?;
    let nonce = aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| BoxError::Key)?;
    Ok((aead::LessSafeKey::new(key), nonce))
}

/// The public half of a private key of 32 bytes.
pub fn public_of(private: &[u8; 32]) -> Result<[u8; KEY_LEN], BoxError> {
    let key = PrivateKey::from_private_key(&X25519, private).map_err(|_| BoxError::Key)?;
    let public = key.compute_public_key().map_err(|_| BoxError::Key)?;
    public.as_ref().try_into().map_err(|_| BoxError::Key)
}

/// `value` sealed for the holder of `reader`'s private half.
pub fn seal(reader: &[u8], context: &[u8], value: &[u8]) -> Result<Vec<u8>, BoxError> {
    if reader.len() != KEY_LEN {
        return Err(BoxError::Key);
    }
    let own = PrivateKey::generate(&X25519).map_err(|_| BoxError::Key)?;
    let front = own.compute_public_key().map_err(|_| BoxError::Key)?;
    let (key, nonce) = agree(
        &own,
        UnparsedPublicKey::new(&X25519, reader),
        BoxError::Key,
        |shared| material(shared, front.as_ref(), reader),
    )?;
    let mut body = value.to_vec();
    key.seal_in_place_append_tag(nonce, aead::Aad::from(context), &mut body)
        .map_err(|_| BoxError::Key)?;
    let mut out = Vec::with_capacity(OVERHEAD + value.len());
    out.push(VERSION);
    out.extend_from_slice(front.as_ref());
    out.extend_from_slice(&body);
    Ok(out)
}

/// The value of a box made for `private`'s public half and this context.
pub fn open(private: &[u8; 32], context: &[u8], sealed: &[u8]) -> Result<Vec<u8>, BoxError> {
    let (version, rest) = sealed.split_first().ok_or(BoxError::Closed)?;
    if *version != VERSION || sealed.len() < OVERHEAD {
        return Err(BoxError::Closed);
    }
    let (front, body) = rest.split_at(KEY_LEN);
    let own = PrivateKey::from_private_key(&X25519, private).map_err(|_| BoxError::Key)?;
    let reader = public_of(private)?;
    let (key, nonce) = agree(
        &own,
        UnparsedPublicKey::new(&X25519, front),
        BoxError::Closed,
        |shared| material(shared, front, &reader),
    )?;
    let mut value = body.to_vec();
    let len = key
        .open_in_place(nonce, aead::Aad::from(context), &mut value)
        .map_err(|_| BoxError::Closed)?
        .len();
    value.truncate(len);
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_private_half_opens_a_box_and_only_for_its_context() {
        let mine = [7u8; 32];
        let public = public_of(&mine).unwrap();
        let one = seal(&public, b"person 1", b"sam@example.org").unwrap();
        assert_eq!(one.len(), OVERHEAD + 15);
        assert_eq!(open(&mine, b"person 1", &one).unwrap(), b"sam@example.org");
        assert_eq!(open(&mine, b"person 2", &one), Err(BoxError::Closed));
        assert_eq!(open(&[8u8; 32], b"person 1", &one), Err(BoxError::Closed));
        // The same value twice is two boxes: nobody sees that two are alike.
        assert_ne!(one, seal(&public, b"person 1", b"sam@example.org").unwrap());
        assert!(!one.windows(3).any(|w| w == b"sam"));
    }

    #[test]
    fn a_changed_or_cut_box_does_not_open() {
        let mine = [9u8; 32];
        let whole = seal(&public_of(&mine).unwrap(), b"c", b"value").unwrap();
        for at in 0..whole.len() {
            let mut changed = whole.clone();
            changed[at] ^= 1;
            assert!(open(&mine, b"c", &changed).is_err(), "byte {at}");
        }
        for len in 0..whole.len() {
            assert!(open(&mine, b"c", &whole[..len]).is_err(), "{len} bytes");
        }
        assert_eq!(seal(&[1u8; 31], b"c", b"v"), Err(BoxError::Key));
        // A public key with no secret of its own agrees on nothing.
        assert_eq!(seal(&[0u8; 32], b"c", b"v"), Err(BoxError::Key));
    }

    /// The key a private half gives (RFC 7748, 6.1): a change of the library or of the curve
    /// would leave every saved address closed.
    #[test]
    fn the_public_half_is_the_standard_s_own() {
        let private =
            hex::decode("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
        let private: [u8; 32] = private.unwrap().try_into().unwrap();
        assert_eq!(
            hex::encode(public_of(&private).unwrap()),
            "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
        );
    }
}

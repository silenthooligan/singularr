//! Web Push for one device: the notice encrypted for it (RFC 8291, the `aes128gcm` coding of
//! RFC 8188 with one record) and the token that names this installation to the device's push
//! service (VAPID, RFC 8292). No I/O: the caller sends what this module makes.
//!
//! - A device gives three things when it subscribes: its push service's address for it, its
//!   public key (P-256, 65 bytes uncompressed) and its secret (16 bytes).
//! - Each notice gets a key pair of its own and a random salt. The shared secret of that key and
//!   the device's, with the device's secret, gives the content key and the nonce. The push
//!   service carries the result and can read none of it.
//! - The installation has one signing key (P-256). Its public half is what a browser subscribes
//!   with (`applicationServerKey`), so only this installation can send to that subscription.
//! - Only the browsers' own push services are sent to ([`service_of`]). The address comes from
//!   the browser of whoever subscribes, so it is judged before it is kept and before each send.
//! - What a device shows ([`Shown`]) is a title, a line, a path of the installation's own pages
//!   and a tag. It never names an address.

use base64ct::{Base64UrlUnpadded, Encoding};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::KeyPair;
use ring::{aead, agreement, hkdf, signature};

/// The record size the header names. One record holds the whole notice.
const RECORD_SIZE: u32 = 4096;
/// The most a notice may hold: a push service takes 4096 bytes (RFC 8030, 7.2), less the header
/// (86), the delimiter (1) and the tag (16).
pub const NOTICE_MAX: usize = 3993;
/// A device's public key: an uncompressed P-256 point.
pub const KEY_LEN: usize = 65;
/// A device's secret.
pub const SECRET_LEN: usize = 16;
/// The longest a token may be valid (RFC 8292, 2).
pub const TOKEN_MAX_SECS: i64 = 24 * 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PushError {
    #[error("the device's key is not a P-256 public key")]
    DeviceKey,
    #[error("the device's secret is not 16 bytes")]
    DeviceSecret,
    #[error("the notice is longer than a push service takes")]
    TooLong,
    #[error("the signing key cannot be read")]
    SigningKey,
    #[error("the address is not one of a browser's push service")]
    Service,
    #[error("the random source failed")]
    Random,
    #[error("the notice names a page or a tag a device is not given")]
    Shown,
}

/// The most characters of a notice's title and of its line. More is cut: a device shows less.
const TITLE_CHARS: usize = 120;
const BODY_CHARS: usize = 480;
/// The most bytes of a notice's path and of its tag. Neither is ever cut.
const PATH_MAX: usize = 512;
const TAG_MAX: usize = 64;

/// What a device shows for one notice. Its service worker gets it as JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown<'a> {
    pub title: &'a str,
    pub body: &'a str,
    /// The page a tap opens: a path below the installation's own address, with a query and a
    /// fragment. Never an address, so a notice opens nothing but a page of the installation it came from.
    pub path: &'a str,
    /// One tag for one notice: a second send of it replaces the first on the device.
    pub tag: &'a str,
}

/// Words on one line, without control characters, cut at a character.
fn cut(text: &str, chars: usize) -> String {
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= chars {
        return line;
    }
    let mut kept: String = line.chars().take(chars.saturating_sub(1)).collect();
    kept.truncate(kept.trim_end().len());
    kept.push('\u{2026}');
    kept
}

/// A path of the installation's own pages: no scheme, no host, no step upward, and no character
/// a browser would read as one of them.
fn own_path(path: &str) -> bool {
    path.len() <= PATH_MAX
        && !path.starts_with('/')
        && !path.contains("//")
        && !path.contains("..")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~/?&=%+#".contains(&b))
}

impl Shown<'_> {
    /// The notice as the bytes [`encrypt`] takes. Long words are cut, so what is left always
    /// fits. A path that is not a page of the installation, or a tag of other than letters,
    /// digits, `-`, `.` and `_`, is refused.
    pub fn bytes(&self) -> Result<Vec<u8>, PushError> {
        let tagged = self.tag.len() <= TAG_MAX
            && self
                .tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b));
        if !tagged || !own_path(self.path) {
            return Err(PushError::Shown);
        }
        let bytes = serde_json::json!({
            "title": cut(self.title, TITLE_CHARS),
            "body": cut(self.body, BODY_CHARS),
            "path": self.path,
            "tag": self.tag,
        })
        .to_string()
        .into_bytes();
        if bytes.len() > NOTICE_MAX {
            return Err(PushError::TooLong);
        }
        Ok(bytes)
    }
}

/// What a device gave when it subscribed, as bytes.
#[derive(Debug, Clone, Copy)]
pub struct DeviceKeys<'a> {
    pub public: &'a [u8],
    pub secret: &'a [u8],
}

impl<'a> DeviceKeys<'a> {
    /// The keys when they have the right shape and the public key is a point of the curve.
    pub fn checked(public: &'a [u8], secret: &'a [u8]) -> Result<Self, PushError> {
        let keys = Self { public, secret };
        keys.shaped()?;
        // The curve check is the key agreement's own: one with a key that is thrown away.
        let rng = SystemRandom::new();
        let own = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)
            .map_err(|_| PushError::Random)?;
        let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, public);
        agreement::agree_ephemeral(own, &peer, |_| ()).map_err(|_| PushError::DeviceKey)?;
        Ok(keys)
    }

    fn shaped(&self) -> Result<(), PushError> {
        if self.public.len() != KEY_LEN || self.public[0] != 4 {
            return Err(PushError::DeviceKey);
        }
        if self.secret.len() != SECRET_LEN {
            return Err(PushError::DeviceSecret);
        }
        Ok(())
    }
}

/// The bytes of a key as a browser writes it: base64url, with or without its padding.
fn key_bytes(text: &str) -> Option<Vec<u8>> {
    Base64UrlUnpadded::decode_vec(text.trim().trim_end_matches('=')).ok()
}

/// A device as its browser's subscription names it, checked.
#[derive(Clone, PartialEq, Eq)]
pub struct Device {
    endpoint: String,
    /// The origin of its push service.
    service: String,
    public: Vec<u8>,
    secret: Vec<u8>,
}

/// The address is a secret of its own: whoever has it can reach the device's push service.
impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Device")
            .field("service", &self.service)
            .finish_non_exhaustive()
    }
}

/// One push message, ready to be sent: a POST of `body` to `endpoint` with these headers.
#[derive(Clone, PartialEq, Eq)]
pub struct Message {
    pub endpoint: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

/// The type of a push message's body.
pub const CONTENT_TYPE: &str = "application/octet-stream";
/// The longest address a push service gives a device.
const ENDPOINT_MAX: usize = 2048;

impl Device {
    /// A subscription's address and keys (base64url). The address must be one of a browser's
    /// push service.
    pub fn read(endpoint: &str, p256dh: &str, auth: &str) -> Result<Device, PushError> {
        if endpoint.len() > ENDPOINT_MAX {
            return Err(PushError::Service);
        }
        let service = service_of(endpoint)?;
        let public = key_bytes(p256dh).ok_or(PushError::DeviceKey)?;
        let secret = key_bytes(auth).ok_or(PushError::DeviceSecret)?;
        DeviceKeys::checked(&public, &secret)?;
        Ok(Device {
            endpoint: endpoint.to_string(),
            service,
            public,
            secret,
        })
    }

    /// The message that brings `notice` to this device. The push service keeps it `kept`
    /// seconds for a device that is off. The token is good until `expires` (seconds since 1970).
    pub fn message(
        &self,
        key: &SigningKey,
        notice: &[u8],
        urgent: bool,
        kept: u32,
        contact: Option<&str>,
        expires: i64,
    ) -> Result<Message, PushError> {
        let device = DeviceKeys {
            public: &self.public,
            secret: &self.secret,
        };
        Ok(Message {
            endpoint: self.endpoint.clone(),
            headers: vec![
                ("content-encoding", "aes128gcm".to_string()),
                ("ttl", kept.to_string()),
                (
                    "urgency",
                    if urgent { "high" } else { "normal" }.to_string(),
                ),
                (
                    "authorization",
                    key.authorization(&self.service, contact, expires)?,
                ),
            ],
            body: encrypt(device, notice)?,
        })
    }
}

/// The body of a push message for a device: `Content-Encoding: aes128gcm`, one record.
pub fn encrypt(device: DeviceKeys<'_>, notice: &[u8]) -> Result<Vec<u8>, PushError> {
    if notice.len() > NOTICE_MAX {
        return Err(PushError::TooLong);
    }
    device.shaped()?;
    let rng = SystemRandom::new();
    let mut salt = [0u8; 16];
    rng.fill(&mut salt).map_err(|_| PushError::Random)?;
    let own = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)
        .map_err(|_| PushError::Random)?;
    let own_public = own.compute_public_key().map_err(|_| PushError::Random)?;
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, device.public);
    agreement::agree_ephemeral(own, &peer, |shared| {
        seal(shared, own_public.as_ref(), device, &salt, notice)
    })
    .map_err(|_| PushError::DeviceKey)?
}

struct Len(usize);

impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn expand(prk: &hkdf::Prk, info: &[&[u8]], out: &mut [u8]) -> Result<(), PushError> {
    prk.expand(info, Len(out.len()))
        .and_then(|okm| okm.fill(out))
        .map_err(|_| PushError::Random)
}

/// The message once the shared secret is known.
fn seal(
    shared: &[u8],
    own_public: &[u8],
    device: DeviceKeys<'_>,
    salt: &[u8; 16],
    notice: &[u8],
) -> Result<Vec<u8>, PushError> {
    // RFC 8291, 3.3: the shared secret and the device's secret give the input key.
    let combining = hkdf::Salt::new(hkdf::HKDF_SHA256, device.secret).extract(shared);
    let mut input = [0u8; 32];
    expand(
        &combining,
        &[b"WebPush: info\0", device.public, own_public],
        &mut input,
    )?;
    // RFC 8188, 2.2 and 2.3: the content key and the nonce of the first record, the only one.
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(&input);
    let mut key = [0u8; 16];
    let mut nonce = [0u8; 12];
    expand(&prk, &[b"Content-Encoding: aes128gcm\0"], &mut key)?;
    expand(&prk, &[b"Content-Encoding: nonce\0"], &mut nonce)?;
    // The last record ends with the delimiter 2; no padding follows it.
    let mut record = Vec::with_capacity(notice.len() + 1 + aead::AES_128_GCM.tag_len());
    record.extend_from_slice(notice);
    record.push(2);
    let sealing = aead::UnboundKey::new(&aead::AES_128_GCM, &key)
        .map(aead::LessSafeKey::new)
        .map_err(|_| PushError::Random)?;
    sealing
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::empty(),
            &mut record,
        )
        .map_err(|_| PushError::Random)?;
    // RFC 8188, 2.1: salt, record size, the length of the key id and the key id, which RFC 8291
    // makes this message's public key.
    let mut body = Vec::with_capacity(salt.len() + 5 + own_public.len() + record.len());
    body.extend_from_slice(salt);
    body.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    body.push(u8::try_from(own_public.len()).map_err(|_| PushError::Random)?);
    body.extend_from_slice(own_public);
    body.extend_from_slice(&record);
    Ok(body)
}

/// The installation's signing key for push.
pub struct SigningKey {
    pair: signature::EcdsaKeyPair,
}

impl SigningKey {
    /// A new key as a PKCS#8 document, to be kept sealed.
    pub fn generate() -> Result<Vec<u8>, PushError> {
        signature::EcdsaKeyPair::generate_pkcs8(
            &signature::ECDSA_P256_SHA256_FIXED_SIGNING,
            &SystemRandom::new(),
        )
        .map(|document| document.as_ref().to_vec())
        .map_err(|_| PushError::Random)
    }

    /// The key of a document [`SigningKey::generate`] made.
    pub fn read(pkcs8: &[u8]) -> Result<Self, PushError> {
        signature::EcdsaKeyPair::from_pkcs8(
            &signature::ECDSA_P256_SHA256_FIXED_SIGNING,
            pkcs8,
            &SystemRandom::new(),
        )
        .map(|pair| Self { pair })
        .map_err(|_| PushError::SigningKey)
    }

    /// The public half as a browser takes it (`applicationServerKey`) and as the `k` of
    /// [`SigningKey::authorization`]: the uncompressed point in unpadded base64url.
    pub fn public(&self) -> String {
        Base64UrlUnpadded::encode_string(self.pair.public_key().as_ref())
    }

    /// The `Authorization` of one push message: `vapid t=<token>, k=<public key>`. The token is
    /// good for every address of the push service `audience` ([`service_of`]) until `expires`
    /// (seconds since 1970, at most [`TOKEN_MAX_SECS`] from now). `contact` is where the push
    /// service's operator finds this installation: its `https:` address, when it has one.
    pub fn authorization(
        &self,
        audience: &str,
        contact: Option<&str>,
        expires: i64,
    ) -> Result<String, PushError> {
        let head = Base64UrlUnpadded::encode_string(br#"{"typ":"JWT","alg":"ES256"}"#);
        let mut claims = serde_json::json!({"aud": audience, "exp": expires});
        if let Some(contact) = contact {
            claims["sub"] = contact.into();
        }
        let claims = Base64UrlUnpadded::encode_string(claims.to_string().as_bytes());
        let signed = format!("{head}.{claims}");
        let signature = self
            .pair
            .sign(&SystemRandom::new(), signed.as_bytes())
            .map_err(|_| PushError::Random)?;
        Ok(format!(
            "vapid t={signed}.{}, k={}",
            Base64UrlUnpadded::encode_string(signature.as_ref()),
            self.public()
        ))
    }
}

/// The push services Singularr sends to, by the host of a device's address: Chrome, Edge and the
/// other Chromium browsers, Firefox, Safari, and Edge on Windows through its notification
/// service.
const SERVICES: [(&str, bool); 4] = [
    ("fcm.googleapis.com", false),
    ("updates.push.services.mozilla.com", false),
    ("push.apple.com", true),
    ("notify.windows.com", true),
];

/// The push service a device's address belongs to, as the origin a token names (`aud`): `https`
/// on its own port, one of the browsers' services, no user and no password in it. An address
/// from a browser is whatever the browser's user says it is, so nothing else is ever sent to.
pub fn service_of(address: &str) -> Result<String, PushError> {
    let url = reqwest::Url::parse(address).map_err(|_| PushError::Service)?;
    let host = url.host_str().ok_or(PushError::Service)?;
    let known = SERVICES.iter().any(|(name, below)| {
        host == *name
            || (*below
                && host
                    .strip_suffix(name)
                    .is_some_and(|rest| rest.ends_with('.') && rest.len() > 1))
    });
    if url.scheme() != "https"
        || !known
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(PushError::Service);
    }
    Ok(format!("https://{host}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(text: &str) -> Vec<u8> {
        let joined: String = text.split_whitespace().collect();
        Base64UrlUnpadded::decode_vec(&joined).unwrap()
    }

    /// RFC 8291, section 5 and appendix A: the same keys, salt and words give the same bytes.
    #[test]
    fn the_standard_s_example_is_sealed_byte_for_byte() {
        let device_public = bytes(
            "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcx
             aOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
        );
        let device_secret = bytes("BTBZMqHH6r4Tts7J_aSIgg");
        let own_public = bytes(
            "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIg
             Dll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8",
        );
        let shared = bytes("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs");
        let salt: [u8; 16] = bytes("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let device = DeviceKeys {
            public: &device_public,
            secret: &device_secret,
        };
        let body = seal(
            &shared,
            &own_public,
            device,
            &salt,
            b"When I grow up, I want to be a watermelon",
        )
        .unwrap();
        assert_eq!(
            Base64UrlUnpadded::encode_string(&body),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml\
             mlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPT\
             pK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    /// A device's key as a browser would make one.
    fn device_key() -> Vec<u8> {
        agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &SystemRandom::new())
            .unwrap()
            .compute_public_key()
            .unwrap()
            .as_ref()
            .to_vec()
    }

    #[test]
    fn a_notice_for_a_device_has_the_header_and_never_the_same_bytes_twice() {
        let public = device_key();
        let device = DeviceKeys::checked(&public, &[7; 16]).unwrap();
        let one = encrypt(device, b"ready").unwrap();
        let two = encrypt(device, b"ready").unwrap();
        assert_eq!(one.len(), 86 + 5 + 1 + 16);
        assert_eq!(one[16..20], RECORD_SIZE.to_be_bytes());
        assert_eq!((one[20], one[21]), (65, 4), "a key id of 65 bytes, a point");
        assert_ne!(one[..16], two[..16], "a salt of its own");
        assert_ne!(one[21..86], two[21..86], "a key of its own");
        assert_ne!(one[86..], two[86..]);
        assert!(!one.windows(5).any(|w| w == b"ready"));
        // The longest notice fills a push service's limit exactly.
        let most = encrypt(device, &[b'x'; NOTICE_MAX]).unwrap();
        assert_eq!(most.len(), 4096);
        assert_eq!(
            encrypt(device, &[b'x'; NOTICE_MAX + 1]),
            Err(PushError::TooLong)
        );
    }

    #[test]
    fn a_key_that_is_no_point_of_the_curve_and_a_short_secret_are_refused() {
        let public = device_key();
        let checked =
            |public: &[u8], secret: &[u8]| DeviceKeys::checked(public, secret).map(|_| ());
        assert_eq!(checked(&public, &[7; 16]), Ok(()));
        assert_eq!(checked(&public[..64], &[7; 16]), Err(PushError::DeviceKey));
        let mut compressed = public.clone();
        compressed[0] = 2;
        assert_eq!(checked(&compressed, &[7; 16]), Err(PushError::DeviceKey));
        let mut off = vec![0u8; KEY_LEN];
        off[0] = 4;
        assert_eq!(checked(&off, &[7; 16]), Err(PushError::DeviceKey));
        assert_eq!(checked(&public, &[7; 15]), Err(PushError::DeviceSecret));
        // The same when a notice is encrypted for keys nobody checked.
        let unchecked = DeviceKeys {
            public: &off,
            secret: &[7; 16],
        };
        assert_eq!(encrypt(unchecked, b"ready"), Err(PushError::DeviceKey));
    }

    #[test]
    fn the_token_verifies_with_the_public_key_and_names_the_service() {
        let document = SigningKey::generate().unwrap();
        let key = SigningKey::read(&document).unwrap();
        // The same document reads as the same key.
        assert_eq!(SigningKey::read(&document).unwrap().public(), key.public());
        assert!(SigningKey::read(&document[..document.len() - 1]).is_err());
        let public = Base64UrlUnpadded::decode_vec(&key.public()).unwrap();
        assert_eq!((public.len(), public[0]), (65, 4));

        let said = key
            .authorization(
                "https://fcm.googleapis.com",
                Some("https://singularr.example"),
                1_800_000_000,
            )
            .unwrap();
        let (token, k) = said
            .strip_prefix("vapid t=")
            .and_then(|rest| rest.split_once(", k="))
            .unwrap();
        assert_eq!(k, key.public());
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        let json = |part: &str| -> serde_json::Value {
            serde_json::from_slice(&Base64UrlUnpadded::decode_vec(part).unwrap()).unwrap()
        };
        assert_eq!(
            json(parts[0]),
            serde_json::json!({"typ": "JWT", "alg": "ES256"})
        );
        assert_eq!(
            json(parts[1]),
            serde_json::json!({"aud": "https://fcm.googleapis.com", "exp": 1_800_000_000,
                               "sub": "https://singularr.example"})
        );
        let signature = Base64UrlUnpadded::decode_vec(parts[2]).unwrap();
        assert_eq!(signature.len(), 64, "r and s, as ES256 writes them");
        let signed = format!("{}.{}", parts[0], parts[1]);
        let verifier =
            ring::signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, &public);
        verifier.verify(signed.as_bytes(), &signature).unwrap();
        assert!(verifier.verify(b"another.token", &signature).is_err());
    }

    #[test]
    fn a_message_goes_to_the_device_s_own_service_with_its_token() {
        let public = Base64UrlUnpadded::encode_string(&device_key());
        let secret = Base64UrlUnpadded::encode_string(&[7; 16]);
        let endpoint = "https://web.push.apple.com/QGe1";
        let device = Device::read(endpoint, &public, &secret).unwrap();
        // Padding is accepted, another address and a cut key are not.
        assert!(Device::read(endpoint, &format!("{public}="), &format!("{secret}==")).is_ok());
        assert_eq!(
            Device::read("https://example.org/x", &public, &secret),
            Err(PushError::Service)
        );
        let long = format!("{endpoint}{}", "a".repeat(ENDPOINT_MAX));
        assert_eq!(
            Device::read(&long, &public, &secret),
            Err(PushError::Service)
        );
        assert_eq!(
            Device::read(endpoint, &public[1..], &secret),
            Err(PushError::DeviceKey)
        );
        assert!(!format!("{device:?}").contains("QGe1"));

        let key = SigningKey::read(&SigningKey::generate().unwrap()).unwrap();
        let sent = device
            .message(&key, b"ready", true, 60, None, 1_800_000_000)
            .unwrap();
        assert_eq!(sent.endpoint, endpoint);
        assert_eq!(sent.body.len(), 86 + 5 + 1 + 16);
        let header = |name: &str| {
            let found = sent.headers.iter().find(|(n, _)| *n == name);
            found.map(|(_, value)| value.as_str()).unwrap()
        };
        assert_eq!(
            (header("content-encoding"), header("ttl"), header("urgency")),
            ("aes128gcm", "60", "high")
        );
        let claims = header("authorization").split('.').nth(1).unwrap();
        let claims: serde_json::Value =
            serde_json::from_slice(&Base64UrlUnpadded::decode_vec(claims).unwrap()).unwrap();
        assert_eq!(
            claims,
            serde_json::json!({"aud": "https://web.push.apple.com", "exp": 1_800_000_000})
        );
    }

    #[test]
    fn what_a_device_shows_is_cut_to_fit_and_opens_only_a_page_of_the_installation() {
        let json = |shown: Shown<'_>| -> serde_json::Value {
            serde_json::from_slice(&shown.bytes().unwrap()).unwrap()
        };
        let ready = Shown {
            title: "Ready to watch",
            body: "Dune: Part Two is in the library",
            path: "title?id=movie-693134",
            tag: "e-812",
        };
        assert_eq!(
            json(ready),
            serde_json::json!({"title": "Ready to watch",
                "body": "Dune: Part Two is in the library",
                "path": "title?id=movie-693134", "tag": "e-812"})
        );
        // The longest words still fit a push message, cut at a character.
        let long = "\u{1F3AC}".repeat(2000);
        let (path, tag) = ("a".repeat(PATH_MAX), "t".repeat(TAG_MAX));
        let most = Shown {
            title: &long,
            body: &long,
            path: &path,
            tag: &tag,
        };
        assert!(most.bytes().unwrap().len() <= NOTICE_MAX);
        let cut = json(most);
        let (title, body) = (
            cut["title"].as_str().unwrap(),
            cut["body"].as_str().unwrap(),
        );
        assert_eq!((title.chars().count(), body.chars().count()), (120, 480));
        assert!(title.ends_with('\u{2026}') && body.ends_with('\u{2026}'));
        // A line break or another control character never reaches a device.
        let lines = json(Shown {
            title: "One\ntwo ",
            body: "a\u{0}b\tc",
            path: "",
            tag: "",
        });
        assert_eq!(
            (lines["title"].as_str(), lines["body"].as_str()),
            (Some("One two"), Some("a b c"))
        );
        // A tap opens only a page of the installation.
        let longer = "a".repeat(PATH_MAX + 1);
        for path in [
            "https://example.org/",
            "//example.org/",
            "/title",
            "javascript:alert(1)",
            "a/../../b",
            "title id",
            "a\\b",
            longer.as_str(),
        ] {
            let shown = Shown {
                title: "t",
                body: "b",
                path,
                tag: "",
            };
            assert_eq!(shown.bytes(), Err(PushError::Shown), "{path}");
        }
        let longer = "t".repeat(TAG_MAX + 1);
        for tag in ["a b", "a\"b", longer.as_str()] {
            let shown = Shown {
                title: "t",
                body: "b",
                path: "",
                tag,
            };
            assert_eq!(shown.bytes(), Err(PushError::Shown), "{tag}");
        }
    }

    #[test]
    fn only_a_browser_s_push_service_is_an_address() {
        for (address, origin) in [
            (
                "https://fcm.googleapis.com/fcm/send/abc:def",
                "https://fcm.googleapis.com",
            ),
            (
                "https://updates.push.services.mozilla.com/wpush/v2/gAAA",
                "https://updates.push.services.mozilla.com",
            ),
            (
                "https://web.push.apple.com/QGe1",
                "https://web.push.apple.com",
            ),
            (
                "https://wns2-by3p.notify.windows.com/w/?token=BQYA",
                "https://wns2-by3p.notify.windows.com",
            ),
        ] {
            assert_eq!(service_of(address).as_deref(), Ok(origin), "{address}");
        }
        for address in [
            "http://fcm.googleapis.com/fcm/send/abc",
            "https://fcm.googleapis.com:8443/fcm/send/abc",
            // Written in two parts: the public export takes the whole for a mail address.
            concat!("https://user", "@fcm.googleapis.com/fcm/send/abc"),
            concat!("https://user:word", "@web.push.apple.com/QGe1"),
            "https://fcm.googleapis.com.example.org/fcm/send/abc",
            "https://notfcm.googleapis.com/fcm/send/abc",
            "https://x.fcm.googleapis.com/fcm/send/abc",
            "https://evilpush.apple.com/QGe1",
            "https://push.apple.com.example.org/QGe1",
            "https://.push.apple.com/QGe1",
            "https://10.0.0.61/push",
            "https://localhost/push",
            "fcm.googleapis.com/fcm/send/abc",
            "",
        ] {
            assert_eq!(service_of(address), Err(PushError::Service), "{address}");
        }
    }
}

//! Authenticated encryption for credentials owned by this installation, and the seal of a
//! backup's manifest under a key derived from the same connection key.
use crate::sealed_box;
use ring::{
    aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey},
    hkdf, hmac,
    rand::{SecureRandom, SystemRandom},
};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

/// No error contains a key, ciphertext, endpoint or token.
#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("The connection encryption key is invalid or inaccessible")]
    Key,
    #[error("The stored connection could not be authenticated")]
    Authentication,
    #[error("Secure random bytes are unavailable")]
    Random,
}

pub struct CredentialKey {
    aead: LessSafeKey,
    /// The key of a backup's manifest seal: HMAC-SHA256 under a key derived with HKDF-SHA256
    /// from the connection key's bytes ([`MANIFEST_KEY_INFO`]). A key for another purpose than
    /// the credentials' AEAD, so a manifest's seal opens nothing and a credential signs nothing.
    manifest: hmac::Key,
    /// The request site's session secret when the deployment gives none: 32 bytes derived with
    /// HKDF-SHA256 from the connection key's bytes ([`REQUESTS_SESSION_INFO`]). A secret for
    /// that one purpose: it opens no credential and seals no manifest.
    requests_session: [u8; 32],
    /// The private half of the box the request site seals people's addresses in
    /// ([`crate::sealed_box`]): 32 bytes derived with HKDF-SHA256 from the connection key's bytes
    /// ([`REQUEST_ADDRESS_INFO`]). The site is given the public half alone.
    request_address: [u8; 32],
}

/// HKDF's salt and info for the manifest's key. A new purpose takes a new info.
const MANIFEST_KEY_SALT: &[u8] = b"singularr/connection-key/v1";
const MANIFEST_KEY_INFO: &[u8] = b"singularr/backup-manifest/v1";

/// HKDF's info for the request site's session secret, under the same salt.
const REQUESTS_SESSION_INFO: &[u8] = b"singularr/requests-session/v1";
/// HKDF's info for the box of the people's addresses, under the same salt.
const REQUEST_ADDRESS_INFO: &[u8] = b"singularr/request-address/v1";

/// 32 bytes of HKDF output.
struct Bytes32;

impl hkdf::KeyType for Bytes32 {
    fn len(&self) -> usize {
        32
    }
}

fn derived(bytes: &[u8; 32], info: &[u8]) -> [u8; 32] {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, MANIFEST_KEY_SALT).extract(bytes);
    let mut out = [0u8; 32];
    prk.expand(&[info], Bytes32)
        .and_then(|okm| okm.fill(&mut out))
        .expect("HKDF-SHA256 gives 32 bytes");
    out
}

fn manifest_key(bytes: &[u8; 32]) -> hmac::Key {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, MANIFEST_KEY_SALT).extract(bytes);
    let okm = prk
        .expand(&[MANIFEST_KEY_INFO], hmac::HMAC_SHA256)
        .expect("HKDF-SHA256 gives the 32 bytes of an HMAC-SHA256 key");
    hmac::Key::from(okm)
}

impl CredentialKey {
    /// A missing local key may only be created on enrollment. A damaged or missing key for
    /// existing ciphertext must be restored. An explicit deployment key always takes precedence.
    pub fn load(
        dir: &Path,
        deployment_hex: Option<&str>,
        create: bool,
    ) -> Result<Self, CredentialError> {
        let mut bytes = [0u8; 32];
        match deployment_hex {
            Some(value) => {
                hex::decode_to_slice(value, &mut bytes).map_err(|_| CredentialError::Key)?
            }
            None => {
                let path = dir.join("connection.key");
                match read_key(&path) {
                    Ok(key) => bytes = key,
                    Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                        create_key(dir, &path)?;
                        bytes = read_key(&path).map_err(|_| CredentialError::Key)?;
                    }
                    Err(_) => return Err(CredentialError::Key),
                }
            }
        }
        let key = UnboundKey::new(&CHACHA20_POLY1305, &bytes).map_err(|_| CredentialError::Key)?;
        Ok(Self {
            aead: LessSafeKey::new(key),
            manifest: manifest_key(&bytes),
            requests_session: derived(&bytes, REQUESTS_SESSION_INFO),
            request_address: derived(&bytes, REQUEST_ADDRESS_INFO),
        })
    }

    /// The request site's session secret when the deployment gives none
    /// (`SINGULARR_REQUESTS_SESSION_SECRET`): 64 hex characters, the same for one connection
    /// key, so a sign-in a person started outlasts a restart.
    pub fn requests_session_secret(&self) -> String {
        hex::encode(self.requests_session)
    }

    /// The public half of the box people's addresses are sealed in: all the request site needs to
    /// write one, and nothing it could read one with.
    pub fn request_address_public(&self) -> Result<[u8; 32], CredentialError> {
        sealed_box::public_of(&self.request_address).map_err(|_| CredentialError::Key)
    }

    /// A person's address out of its box. `context` names whose it is.
    pub fn open_request_address(
        &self,
        context: &[u8],
        sealed: &[u8],
    ) -> Result<Vec<u8>, CredentialError> {
        sealed_box::open(&self.request_address, context, sealed)
            .map_err(|_| CredentialError::Authentication)
    }

    /// A backup's manifest sealed: HMAC-SHA256 of its bytes under the manifest's key.
    pub fn seal_manifest(&self, manifest: &[u8]) -> [u8; 32] {
        let tag = hmac::sign(&self.manifest, manifest);
        let mut out = [0u8; 32];
        out.copy_from_slice(tag.as_ref());
        out
    }

    /// Whether `tag` is the seal of `manifest` under this key. The comparison takes the same
    /// time whatever the bytes.
    pub fn opens_manifest(&self, manifest: &[u8], tag: &[u8]) -> bool {
        hmac::verify(&self.manifest, manifest, tag).is_ok()
    }

    /// A fresh 96-bit nonce precedes the ciphertext and authentication tag. Context binds
    /// the installation, purpose, endpoint and revision; it must match exactly at read time.
    pub fn seal(&self, context: &[u8], value: &[u8]) -> Result<Vec<u8>, CredentialError> {
        let mut nonce = [0; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| CredentialError::Random)?;
        let mut body = value.to_vec();
        self.aead
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(context),
                &mut body,
            )
            .map_err(|_| CredentialError::Authentication)?;
        let mut envelope = Vec::with_capacity(12 + body.len());
        envelope.extend_from_slice(&nonce);
        envelope.extend_from_slice(&body);
        Ok(envelope)
    }

    pub fn open(&self, context: &[u8], envelope: &[u8]) -> Result<Vec<u8>, CredentialError> {
        let (nonce, body) = envelope
            .split_at_checked(12)
            .ok_or(CredentialError::Authentication)?;
        let nonce =
            Nonce::try_assume_unique_for_key(nonce).map_err(|_| CredentialError::Authentication)?;
        let mut sealed = body.to_vec();
        let plain = self
            .aead
            .open_in_place(nonce, Aad::from(context), &mut sealed)
            .map_err(|_| CredentialError::Authentication)?;
        let len = plain.len();
        sealed.truncate(len);
        Ok(sealed)
    }
}

/// Where the connection key is read: the deployment's own (`SINGULARR_CONNECTION_KEY`), else
/// `connection.key` in the data folder. Read at each use, as the other sealed values read it.
#[derive(Clone)]
pub struct KeyPlace {
    /// The data folder.
    pub dir: PathBuf,
    /// The deployment's key in hex, when it gives one.
    pub deployment: Option<String>,
}

/// The deployment's key is never shown.
impl std::fmt::Debug for KeyPlace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyPlace")
            .field("dir", &self.dir)
            .field("deployment", &self.deployment.as_ref().map(|_| "set"))
            .finish()
    }
}

impl KeyPlace {
    /// The key. `create`: a missing local key is made, as the first value sealed makes it.
    pub fn load(&self, create: bool) -> Result<CredentialKey, CredentialError> {
        CredentialKey::load(&self.dir, self.deployment.as_deref(), create)
    }
}

/// A file only this account may write, opened once to read: no link is followed (a FIFO does
/// not block the open), it is a regular file, it belongs to this process's user (on Linux) and
/// neither its group nor others may write it. What another account later renames to the path,
/// or writes, is not what the returned file reads.
pub fn open_owned(path: &Path) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options.open(path).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("{} cannot be opened: {e}", path.display()),
        )
    })?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    owned_by_this_user(path, &metadata)?;
    Ok(file)
}

/// A folder only this account may write: not a link, owned by this process's user (on Linux),
/// with no write bit for its group or others.
pub fn check_owned_dir(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|e| io::Error::new(e.kind(), format!("{} cannot be read: {e}", path.display())))?;
    if !metadata.is_dir() {
        return Err(io::Error::other(format!(
            "{} is not a folder",
            path.display()
        )));
    }
    owned_by_this_user(path, &metadata)
}

fn owned_by_this_user(path: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mode = metadata.mode() & 0o7777;
        if mode & 0o022 != 0 {
            return Err(io::Error::other(format!(
                "{} may be written by other accounts (mode {mode:04o})",
                path.display()
            )));
        }
        #[cfg(target_os = "linux")]
        {
            let me = rustix::process::geteuid().as_raw();
            if metadata.uid() != me {
                return Err(io::Error::other(format!(
                    "{} belongs to uid {}, not to this account (uid {me})",
                    path.display(),
                    metadata.uid()
                )));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (path, metadata);
    Ok(())
}

fn read_key(path: &Path) -> io::Result<[u8; 32]> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let mut file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != 32 {
        return Err(io::Error::other("Invalid key file"));
    }
    #[cfg(unix)]
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::other("Key file permits group or other access"));
    }
    let mut bytes = [0; 32];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

// Publish a complete, fsynced private file without replacing an existing key. With two
// simultaneous owners, exactly one link succeeds and both read the winner. A crash before
// linking leaves only an unused private temporary file.
fn create_key(dir: &Path, path: &Path) -> Result<(), CredentialError> {
    let mut random = [0u8; 32];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| CredentialError::Random)?;
    let tmp = dir.join(format!(".connection-{}.tmp", uuid::Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&tmp).map_err(|_| CredentialError::Key)?;
    let result = (|| -> io::Result<()> {
        file.write_all(&random)?;
        file.sync_all()?;
        match fs::hard_link(&tmp, path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    })();
    drop(file);
    let _ = fs::remove_file(tmp);
    result.map_err(|_| CredentialError::Key)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The manifest's key is HKDF-SHA256 (salt and info fixed) of the connection key, its seal
    /// HMAC-SHA256: a change of either would leave every backup made before unverified. The
    /// expected seal is computed apart (Python's hmac and hashlib).
    #[test]
    fn a_manifest_seal_is_the_connection_key_s_own_and_pinned() {
        let dir = Path::new(".");
        let one = CredentialKey::load(dir, Some("11".repeat(32).as_str()), false).unwrap();
        let other = CredentialKey::load(dir, Some("22".repeat(32).as_str()), false).unwrap();
        let tag = one.seal_manifest(b"manifest");
        assert_eq!(
            hex::encode(tag),
            "5f119450f624fe00d975e68173c71b6d15318cb2f276efb93926d43d1ef6c829"
        );
        assert!(one.opens_manifest(b"manifest", &tag));
        assert!(!one.opens_manifest(b"manifesT", &tag));
        assert!(!one.opens_manifest(b"manifest", &tag[..31]));
        assert!(!other.opens_manifest(b"manifest", &tag));
        // The seal is no credential: a value sealed under the key does not open as a manifest.
        let sealed = one.seal(b"singularr/plex/v1", b"manifest").unwrap();
        assert!(!one.opens_manifest(b"manifest", &sealed[sealed.len() - 16..]));
    }

    /// The request site's session secret is HKDF-SHA256 of the connection key under an info of
    /// its own: the same at every start, another for another key, and neither the key nor the
    /// manifest's. The expected value is computed apart (Python's hmac and hashlib).
    #[test]
    fn the_request_site_s_session_secret_is_derived_from_the_key_and_pinned() {
        let dir = Path::new(".");
        let one = CredentialKey::load(dir, Some("11".repeat(32).as_str()), false).unwrap();
        let again = CredentialKey::load(dir, Some("11".repeat(32).as_str()), false).unwrap();
        let other = CredentialKey::load(dir, Some("22".repeat(32).as_str()), false).unwrap();
        let secret = one.requests_session_secret();
        assert_eq!(
            secret,
            "ee8e491b41aa459dac546d44cdad487db94f2e0f06922e001baea5e48b8de557"
        );
        assert_eq!(secret, again.requests_session_secret());
        assert_ne!(secret, other.requests_session_secret());
        // The site's half of the address box: a change would leave every saved address closed.
        let public = one.request_address_public().unwrap();
        assert_eq!(public, again.request_address_public().unwrap());
        let sealed = sealed_box::seal(&public, b"7001", b"sam@example.org").unwrap();
        assert_eq!(
            again.open_request_address(b"7001", &sealed).unwrap(),
            b"sam@example.org"
        );
        assert!(one.open_request_address(b"7002", &sealed).is_err());
        assert!(other.open_request_address(b"7001", &sealed).is_err());
        assert_ne!(secret, "11".repeat(32));
        assert_ne!(secret, hex::encode(one.seal_manifest(b"")));
    }

    #[test]
    fn concurrent_enrollment_publishes_one_complete_private_key() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let results = std::thread::scope(|scope| {
            let writers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        CredentialKey::load(&dir, None, true)
                            .unwrap()
                            .seal(b"owner/1", b"sample")
                            .unwrap()
                    })
                })
                .collect();
            writers
                .into_iter()
                .map(|writer| writer.join().unwrap())
                .collect::<Vec<_>>()
        });
        let key = CredentialKey::load(&dir, None, false).unwrap();
        for sealed in &results {
            assert_eq!(key.open(b"owner/1", sealed).unwrap(), b"sample");
            assert!(key.open(b"owner/2", sealed).is_err());
        }
        assert_ne!(results[0], results[1]);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let file = dir.join("connection.key");
        #[cfg(unix)]
        {
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(CredentialKey::load(&dir, None, true).is_err());
        }
        #[cfg(unix)]
        {
            let backup = dir.join("backup");
            fs::rename(&file, &backup).unwrap();
            fs::set_permissions(&backup, fs::Permissions::from_mode(0o600)).unwrap();
            std::os::unix::fs::symlink(&backup, &file).unwrap();
            assert!(CredentialKey::load(&dir, None, true).is_err());
            fs::remove_file(&file).unwrap();
            fs::rename(backup, &file).unwrap();
            assert_eq!(
                CredentialKey::load(&dir, None, false)
                    .unwrap()
                    .open(b"owner/1", &results[0])
                    .unwrap(),
                b"sample"
            );
        }
        fs::remove_file(&file).unwrap();
        assert!(CredentialKey::load(&dir, None, false).is_err());
        assert!(CredentialKey::load(&dir, Some("bad"), true).is_err());
        fs::remove_dir(&dir).unwrap();
    }

    /// Review 2, finding 8: a file or a folder of another account is refused, whatever its mode.
    /// As root, a private file and folder made here are given to another uid; as any other
    /// account, root's own `/etc/passwd` and `/etc` (no write bit for others) are not its own.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_or_folder_of_another_account_is_refused() {
        let me = rustix::process::geteuid().as_raw();
        let made = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let (file, dir) = if me == 0 {
            fs::create_dir(&made).unwrap();
            fs::set_permissions(&made, fs::Permissions::from_mode(0o700)).unwrap();
            let file = made.join("database.dump");
            fs::write(&file, b"dump").unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
            std::os::unix::fs::chown(&file, Some(65_534), Some(65_534)).unwrap();
            std::os::unix::fs::chown(&made, Some(65_534), Some(65_534)).unwrap();
            (file, made.clone())
        } else {
            (
                std::path::PathBuf::from("/etc/passwd"),
                std::path::PathBuf::from("/etc"),
            )
        };
        let opened = open_owned(&file).map(|_| ());
        let checked = check_owned_dir(&dir);
        let _ = fs::remove_dir_all(&made);
        let e = opened.expect_err("a file of another account is refused");
        assert!(e.to_string().contains("belongs to uid"), "{e}");
        let e = checked.expect_err("a folder of another account is refused");
        assert!(e.to_string().contains("belongs to uid"), "{e}");
    }
}

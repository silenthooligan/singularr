//! Authenticated encryption for credentials owned by this installation.
use ring::{
    aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::Path,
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

pub struct CredentialKey(LessSafeKey);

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
        Ok(Self(LessSafeKey::new(key)))
    }

    /// A fresh 96-bit nonce precedes the ciphertext and authentication tag. Context binds
    /// the installation, purpose, endpoint and revision; it must match exactly at read time.
    pub fn seal(&self, context: &[u8], value: &[u8]) -> Result<Vec<u8>, CredentialError> {
        let mut nonce = [0; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| CredentialError::Random)?;
        let mut body = value.to_vec();
        self.0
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
            .0
            .open_in_place(nonce, Aad::from(context), &mut sealed)
            .map_err(|_| CredentialError::Authentication)?;
        let len = plain.len();
        sealed.truncate(len);
        Ok(sealed)
    }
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
}

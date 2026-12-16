#[cfg(test)]
use base64::{Engine, engine::general_purpose::STANDARD};
#[cfg(test)]
use ring::pbkdf2;
use ring::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
#[cfg(test)]
use serde::{Deserialize, Serialize};
use std::io;
#[cfg(test)]
use std::num::NonZeroU32;
use uuid::Uuid;

pub const ENVELOPE_FORMAT: u8 = 1;
pub const NONCE_SIZE: usize = 12;
pub const TAG_SIZE: usize = 16;
pub const HEADER_SIZE: usize = 17;
pub const KEY_SIZE: usize = 32;
#[cfg(test)]
pub const SALT_SIZE: usize = 16;
#[cfg(test)]
pub const MIN_PBKDF2_ITERATIONS: u32 = 600_000;

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WrappedKey {
    pub format: u8,
    pub key_id: String,
    pub iterations: u32,
    pub salt: String,
    pub cipher: String,
}

#[derive(Clone)]
pub struct ContentKey {
    pub space: String,
    pub key_id: Uuid,
    pub bytes: [u8; KEY_SIZE],
}

impl ContentKey {
    #[cfg(test)]
    pub fn generate(space: impl Into<String>) -> crate::storage::Result<Self> {
        let rng = SystemRandom::new();
        let mut bytes = [0u8; KEY_SIZE];
        rng.fill(&mut bytes)
            .map_err(|_| io::Error::other("System CSPRNG failed"))?;
        Ok(Self {
            space: space.into(),
            key_id: Uuid::new_v4(),
            bytes,
        })
    }

    pub fn encrypt(
        &self,
        plaintext: &[u8],
        kind: &str,
        entity: &str,
        field: &str,
    ) -> crate::storage::Result<Vec<u8>> {
        let aad = format!("{}\0{kind}\0{entity}\0{field}", self.space);
        let sealed = seal(&self.bytes, plaintext, aad.as_bytes())?;
        let mut envelope = Vec::with_capacity(HEADER_SIZE + sealed.len());
        envelope.push(ENVELOPE_FORMAT);
        envelope.extend_from_slice(self.key_id.as_bytes());
        envelope.extend_from_slice(&sealed);
        Ok(envelope)
    }

    pub fn decrypt(
        &self,
        envelope: &[u8],
        kind: &str,
        entity: &str,
        field: &str,
    ) -> crate::storage::Result<Vec<u8>> {
        if envelope.len() < HEADER_SIZE + NONCE_SIZE + TAG_SIZE
            || envelope[0] != ENVELOPE_FORMAT
            || &envelope[1..17] != self.key_id.as_bytes()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unsupported or mismatched sync envelope",
            )
            .into());
        }
        let aad = format!("{}\0{kind}\0{entity}\0{field}", self.space);
        open(&self.bytes, &envelope[HEADER_SIZE..], aad.as_bytes())
    }

    #[cfg(test)]
    pub fn wrap(&self, passphrase: &str, iterations: u32) -> crate::storage::Result<WrappedKey> {
        let iterations = iterations.max(MIN_PBKDF2_ITERATIONS);
        let rng = SystemRandom::new();
        let mut salt = [0u8; SALT_SIZE];
        rng.fill(&mut salt)
            .map_err(|_| io::Error::other("System CSPRNG failed"))?;
        let wrapping_key = derive_key(passphrase, &salt, iterations);
        let aad = format!("{}\0key\0{}", self.space, self.key_id);
        let cipher = seal(&wrapping_key, &self.bytes, aad.as_bytes())?;
        Ok(WrappedKey {
            format: ENVELOPE_FORMAT,
            key_id: self.key_id.to_string(),
            iterations,
            salt: STANDARD.encode(salt),
            cipher: STANDARD.encode(cipher),
        })
    }

    #[cfg(test)]
    pub fn unwrap(
        space: &str,
        passphrase: &str,
        wrapped: &WrappedKey,
    ) -> crate::storage::Result<Self> {
        if wrapped.format != ENVELOPE_FORMAT || wrapped.iterations < MIN_PBKDF2_ITERATIONS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unsupported wrapped sync key format or iteration count",
            )
            .into());
        }
        let key_id = Uuid::parse_str(&wrapped.key_id)?;
        let salt = STANDARD.decode(&wrapped.salt)?;
        let cipher = STANDARD.decode(&wrapped.cipher)?;
        if salt.len() != SALT_SIZE || cipher.len() != NONCE_SIZE + KEY_SIZE + TAG_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Malformed wrapped sync key lengths",
            )
            .into());
        }
        let wrapping_key = derive_key(passphrase, &salt, wrapped.iterations);
        let aad = format!("{space}\0key\0{key_id}");
        let plain = open(&wrapping_key, &cipher, aad.as_bytes())?;
        let bytes: [u8; KEY_SIZE] = plain
            .try_into()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid content key size"))?;
        Ok(Self {
            space: space.to_owned(),
            key_id,
            bytes,
        })
    }
}

#[cfg(test)]
fn derive_key(passphrase: &str, salt: &[u8], iterations: u32) -> [u8; KEY_SIZE] {
    let mut out = [0u8; KEY_SIZE];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(iterations).expect("non-zero pbkdf2 iterations"),
        salt,
        passphrase.as_bytes(),
        &mut out,
    );
    out
}

fn seal(
    key_bytes: &[u8; KEY_SIZE],
    plaintext: &[u8],
    aad: &[u8],
) -> crate::storage::Result<Vec<u8>> {
    let rng = SystemRandom::new();
    let mut nonce_bytes = [0u8; NONCE_SIZE];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| io::Error::other("System CSPRNG failed"))?;
    let unbound = UnboundKey::new(&AES_256_GCM, key_bytes)
        .map_err(|_| io::Error::other("Invalid AES-256-GCM key"))?;
    let key = LessSafeKey::new(unbound);
    let mut in_out = plaintext.to_vec();
    let tag = key
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(aad),
            &mut in_out,
        )
        .map_err(|_| io::Error::other("AES-256-GCM encryption failed"))?;
    let mut out = Vec::with_capacity(NONCE_SIZE + in_out.len() + TAG_SIZE);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&in_out);
    out.extend_from_slice(tag.as_ref());
    Ok(out)
}

fn open(key_bytes: &[u8; KEY_SIZE], cipher: &[u8], aad: &[u8]) -> crate::storage::Result<Vec<u8>> {
    if cipher.len() < NONCE_SIZE + TAG_SIZE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Ciphertext too short").into());
    }
    let nonce_bytes: [u8; NONCE_SIZE] = cipher[..NONCE_SIZE].try_into().unwrap();
    let unbound = UnboundKey::new(&AES_256_GCM, key_bytes)
        .map_err(|_| io::Error::other("Invalid AES-256-GCM key"))?;
    let key = LessSafeKey::new(unbound);
    let mut buf = cipher[NONCE_SIZE..].to_vec();
    let plain = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(aad),
            &mut buf,
        )
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Authentication failed"))?;
    Ok(plain.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_and_key_wrapping_roundtrip_and_reject_tampering() {
        let key = ContentKey::generate("pane").unwrap();
        let wrapped = key
            .wrap("correct-horse-battery", MIN_PBKDF2_ITERATIONS)
            .unwrap();
        assert_eq!(STANDARD.decode(&wrapped.cipher).unwrap().len(), 60);
        let unwrapped = ContentKey::unwrap("pane", "correct-horse-battery", &wrapped).unwrap();
        assert_eq!(unwrapped.key_id, key.key_id);
        assert_eq!(unwrapped.bytes, key.bytes);
        assert!(ContentKey::unwrap("pane", "wrong-pass", &wrapped).is_err());

        let env = key
            .encrypt(
                b"hello pane sync",
                "note",
                "11111111-1111-1111-1111-111111111111",
                "content",
            )
            .unwrap();
        let plain = unwrapped
            .decrypt(
                &env,
                "note",
                "11111111-1111-1111-1111-111111111111",
                "content",
            )
            .unwrap();
        assert_eq!(plain, b"hello pane sync");
        // Wrong AAD must fail authentication.
        assert!(
            unwrapped
                .decrypt(
                    &env,
                    "note",
                    "11111111-1111-1111-1111-111111111111",
                    "category"
                )
                .is_err()
        );
    }
}

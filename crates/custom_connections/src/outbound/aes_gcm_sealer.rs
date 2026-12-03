//! Tests and local runs only: production seals under a KMS envelope
//! (`kms_sealer`). Logins sealed with AES-256-GCM under a host key: a version byte, the
//! 12-byte nonce, then the ciphertext, with the connection's context as
//! associated data so a sealed login copied to another row never opens.

#[cfg(test)]
mod test;

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};

use crate::domain::ports::SecretSealer;

/// The sealed format this sealer writes; another version needs another
/// sealer (such as a KMS envelope) to open.
const FORMAT_V1: u8 = 1;
const NONCE_LEN: usize = 12;

/// [`SecretSealer`] over one AES-256 key.
pub struct AesGcmSealer {
    cipher: Aes256Gcm,
}

impl AesGcmSealer {
    /// A sealer over the 32-byte `key`.
    pub fn new(key: &[u8; 32]) -> Self {
        Self {
            cipher: Aes256Gcm::new(key.into()),
        }
    }
}

#[async_trait::async_trait]
impl SecretSealer for AesGcmSealer {
    async fn seal(&self, context: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, rootcause::Report> {
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let ciphertext = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: context,
                },
            )
            .map_err(|_| rootcause::report!("sealing a login failed").into_dynamic())?;
        let mut sealed = Vec::with_capacity(1 + NONCE_LEN + ciphertext.len());
        sealed.push(FORMAT_V1);
        sealed.extend_from_slice(&nonce);
        sealed.extend(ciphertext);
        Ok(sealed)
    }

    async fn open(&self, context: &[u8], sealed: &[u8]) -> Result<Vec<u8>, rootcause::Report> {
        let Some((&FORMAT_V1, rest)) = sealed.split_first() else {
            return Err(rootcause::report!("a sealed login has an unknown format").into_dynamic());
        };
        if rest.len() <= NONCE_LEN {
            return Err(rootcause::report!("a sealed login is too short").into_dynamic());
        }
        let (nonce, ciphertext) = rest.split_at(NONCE_LEN);
        let nonce: &[u8; NONCE_LEN] = nonce
            .try_into()
            .map_err(|_| rootcause::report!("a sealed login has a bad nonce").into_dynamic())?;
        self.cipher
            .decrypt(
                nonce.into(),
                Payload {
                    msg: ciphertext,
                    aad: context,
                },
            )
            .map_err(|_| rootcause::report!("a sealed login did not open").into_dynamic())
    }
}

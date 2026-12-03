//! Logins under a KMS envelope (repo rule CS-72): each seal asks KMS for a
//! fresh AES-256 data key bound to the connection, seals locally with
//! AES-256-GCM, and keeps only the KMS-encrypted data key beside the
//! ciphertext. Opening asks KMS to decrypt that data key under the same
//! context, so a sealed login copied to another row, team or key never
//! opens. Plaintext keys and logins are zeroized after use and never cached.
//!
//! Sealed format, version 2: `0x02`, the KMS key id (u16 length, then
//! bytes), the encrypted data key (u16 length, then bytes), the 12-byte
//! nonce, then the ciphertext.

#[cfg(test)]
mod test;

use std::collections::HashMap;

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use async_trait::async_trait;
use aws_sdk_kms::primitives::Blob;
use aws_sdk_kms::types::DataKeySpec;
use zeroize::Zeroizing;

use crate::domain::ports::SecretSealer;

/// The sealed format this sealer writes and opens.
pub const FORMAT_KMS_V2: u8 = 2;
/// The encryption context's purpose for custom connection logins, which
/// the key policy requires.
pub const KMS_PURPOSE: &str = "custom-connection";
/// The purpose for a worker webhook call's sealed body and headers.
pub const WEBHOOK_DELIVERY_PURPOSE: &str = "worker-webhook-delivery";
const NONCE_LEN: usize = 12;
const MAX_FIELD_BYTES: usize = 16 * 1024;

/// A data key from KMS: its plaintext, for one seal, and its encrypted
/// form, kept with the ciphertext.
pub struct DataKey {
    /// The AES-256 key; zeroized when dropped.
    pub plaintext: Zeroizing<Vec<u8>>,
    /// The key as KMS encrypted it.
    pub encrypted: Vec<u8>,
    /// The KMS key that encrypted it.
    pub key_id: String,
}

/// Data keys from KMS. Object-safe so tests can stand in for KMS.
#[async_trait]
pub trait DataKeys: Send + Sync + 'static {
    /// A fresh data key bound to `context`.
    async fn generate(
        &self,
        context: HashMap<String, String>,
    ) -> Result<DataKey, rootcause::Report>;

    /// The plaintext of a data key `key_id` encrypted under `context`.
    async fn decrypt(
        &self,
        key_id: &str,
        encrypted: &[u8],
        context: HashMap<String, String>,
    ) -> Result<Zeroizing<Vec<u8>>, rootcause::Report>;
}

/// [`DataKeys`] over AWS KMS with one customer master key.
pub struct KmsDataKeys {
    client: aws_sdk_kms::Client,
    key_id: String,
}

impl KmsDataKeys {
    /// Data keys under `key_id` (a key id, ARN or alias). Needs
    /// `kms:GenerateDataKey` and `kms:Decrypt` with purpose
    /// [`KMS_PURPOSE`].
    pub fn new(client: aws_sdk_kms::Client, key_id: String) -> Self {
        Self { client, key_id }
    }
}

#[async_trait]
impl DataKeys for KmsDataKeys {
    async fn generate(
        &self,
        context: HashMap<String, String>,
    ) -> Result<DataKey, rootcause::Report> {
        let output = self
            .client
            .generate_data_key()
            .key_id(&self.key_id)
            .key_spec(DataKeySpec::Aes256)
            .set_encryption_context(Some(context))
            .send()
            .await
            .map_err(|error| rootcause::Report::new(error).into_dynamic())?;
        let missing =
            || rootcause::report!("KMS answered a data key without a field").into_dynamic();
        Ok(DataKey {
            plaintext: Zeroizing::new(output.plaintext.ok_or_else(missing)?.into_inner()),
            encrypted: output.ciphertext_blob.ok_or_else(missing)?.into_inner(),
            key_id: output.key_id.ok_or_else(missing)?,
        })
    }

    async fn decrypt(
        &self,
        key_id: &str,
        encrypted: &[u8],
        context: HashMap<String, String>,
    ) -> Result<Zeroizing<Vec<u8>>, rootcause::Report> {
        let output = self
            .client
            .decrypt()
            .key_id(key_id)
            .ciphertext_blob(Blob::new(encrypted))
            .set_encryption_context(Some(context))
            .send()
            .await
            .map_err(|error| rootcause::Report::new(error).into_dynamic())?;
        Ok(Zeroizing::new(
            output
                .plaintext
                .ok_or_else(|| rootcause::report!("KMS answered no plaintext").into_dynamic())?
                .into_inner(),
        ))
    }
}

/// [`SecretSealer`] under a KMS envelope.
pub struct KmsEnvelopeSealer {
    keys: Box<dyn DataKeys>,
    purpose: &'static str,
}

impl KmsEnvelopeSealer {
    /// A sealer over AWS KMS with `key_id`, whose seals carry `purpose`
    /// ([`KMS_PURPOSE`] or [`WEBHOOK_DELIVERY_PURPOSE`]).
    pub fn new(client: aws_sdk_kms::Client, key_id: String, purpose: &'static str) -> Self {
        Self::with_keys(Box::new(KmsDataKeys::new(client, key_id)), purpose)
    }

    /// A sealer over any source of data keys.
    pub fn with_keys(keys: Box<dyn DataKeys>, purpose: &'static str) -> Self {
        Self { keys, purpose }
    }

    /// The KMS encryption context: the purpose the key policy checks, and
    /// what the sealed value belongs to.
    fn kms_context(&self, context: &[u8]) -> Result<HashMap<String, String>, rootcause::Report> {
        kms_context(self.purpose, context)
    }
}

fn kms_context(
    purpose: &str,
    context: &[u8],
) -> Result<HashMap<String, String>, rootcause::Report> {
    let owner = std::str::from_utf8(context)
        .map_err(|_| rootcause::report!("a seal context is not text").into_dynamic())?;
    Ok(HashMap::from([
        ("macro:purpose".to_owned(), purpose.to_owned()),
        ("macro:owner".to_owned(), owner.to_owned()),
        ("macro:version".to_owned(), FORMAT_KMS_V2.to_string()),
    ]))
}

fn malformed() -> rootcause::Report {
    rootcause::report!("a sealed login is malformed").into_dynamic()
}

fn push_field(sealed: &mut Vec<u8>, field: &[u8]) -> Result<(), rootcause::Report> {
    let length = u16::try_from(field.len()).map_err(|_| malformed())?;
    sealed.extend_from_slice(&length.to_be_bytes());
    sealed.extend_from_slice(field);
    Ok(())
}

fn take_field<'a>(rest: &mut &'a [u8]) -> Result<&'a [u8], rootcause::Report> {
    let (length, tail) = rest.split_first_chunk::<2>().ok_or_else(malformed)?;
    let length = usize::from(u16::from_be_bytes(*length));
    if length == 0 || length > MAX_FIELD_BYTES || tail.len() < length {
        return Err(malformed());
    }
    let (field, tail) = tail.split_at(length);
    *rest = tail;
    Ok(field)
}

#[async_trait]
impl SecretSealer for KmsEnvelopeSealer {
    async fn seal(&self, context: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, rootcause::Report> {
        let key = self.keys.generate(self.kms_context(context)?).await?;
        let cipher = Aes256Gcm::new_from_slice(&key.plaintext).map_err(|_| malformed())?;
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let ciphertext = cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: context,
                },
            )
            .map_err(|_| rootcause::report!("sealing a login failed").into_dynamic())?;
        let mut sealed = vec![FORMAT_KMS_V2];
        push_field(&mut sealed, key.key_id.as_bytes())?;
        push_field(&mut sealed, &key.encrypted)?;
        sealed.extend_from_slice(&nonce);
        sealed.extend(ciphertext);
        Ok(sealed)
    }

    async fn open(&self, context: &[u8], sealed: &[u8]) -> Result<Vec<u8>, rootcause::Report> {
        let Some((&FORMAT_KMS_V2, mut rest)) = sealed.split_first() else {
            return Err(
                rootcause::report!("a sealed login is not in the KMS format").into_dynamic(),
            );
        };
        let key_id = std::str::from_utf8(take_field(&mut rest)?).map_err(|_| malformed())?;
        let encrypted = take_field(&mut rest)?;
        if rest.len() <= NONCE_LEN {
            return Err(malformed());
        }
        let (nonce, ciphertext) = rest.split_at(NONCE_LEN);
        let nonce: &[u8; NONCE_LEN] = nonce.try_into().map_err(|_| malformed())?;
        let key = self
            .keys
            .decrypt(key_id, encrypted, self.kms_context(context)?)
            .await?;
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| malformed())?;
        cipher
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

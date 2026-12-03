//! The envelope with a stand-in for KMS that, like KMS, opens a data key
//! only under the context it was made with.

use std::sync::Mutex;

use super::*;

/// Data keys "encrypted" as their index; each remembers its context.
#[derive(Default)]
struct FakeKms {
    keys: Mutex<Vec<(Vec<u8>, HashMap<String, String>)>>,
    generated: Mutex<usize>,
}

#[async_trait]
impl DataKeys for FakeKms {
    async fn generate(
        &self,
        context: HashMap<String, String>,
    ) -> Result<DataKey, rootcause::Report> {
        let mut keys = self.keys.lock().unwrap();
        let plaintext: Vec<u8> = (0..32u8).map(|byte| byte ^ keys.len() as u8).collect();
        keys.push((plaintext.clone(), context));
        *self.generated.lock().unwrap() += 1;
        Ok(DataKey {
            plaintext: Zeroizing::new(plaintext),
            encrypted: format!("edk-{}", keys.len() - 1).into_bytes(),
            key_id: "alias/test-custom-connections".to_owned(),
        })
    }

    async fn decrypt(
        &self,
        key_id: &str,
        encrypted: &[u8],
        context: HashMap<String, String>,
    ) -> Result<Zeroizing<Vec<u8>>, rootcause::Report> {
        let index: usize = std::str::from_utf8(encrypted)
            .ok()
            .and_then(|text| text.strip_prefix("edk-"))
            .and_then(|index| index.parse().ok())
            .ok_or_else(|| rootcause::report!("unknown data key").into_dynamic())?;
        let keys = self.keys.lock().unwrap();
        let (key, made_with) = keys
            .get(index)
            .ok_or_else(|| rootcause::report!("unknown data key").into_dynamic())?;
        if key_id != "alias/test-custom-connections" || *made_with != context {
            return Err(rootcause::report!("context mismatch").into_dynamic());
        }
        Ok(Zeroizing::new(key.clone()))
    }
}

#[tokio::test]
async fn a_login_opens_only_under_its_connection_with_a_fresh_key_each_seal() {
    let kms = std::sync::Arc::new(FakeKms::default());
    struct Shared(std::sync::Arc<FakeKms>);
    #[async_trait]
    impl DataKeys for Shared {
        async fn generate(
            &self,
            context: HashMap<String, String>,
        ) -> Result<DataKey, rootcause::Report> {
            self.0.generate(context).await
        }
        async fn decrypt(
            &self,
            key_id: &str,
            encrypted: &[u8],
            context: HashMap<String, String>,
        ) -> Result<Zeroizing<Vec<u8>>, rootcause::Report> {
            self.0.decrypt(key_id, encrypted, context).await
        }
    }
    let sealer = KmsEnvelopeSealer::with_keys(Box::new(Shared(kms.clone())), KMS_PURPOSE);
    let context = b"custom-connection:v1:team-a:conn-1";

    let first = sealer.seal(context, b"login-SECRET").await.unwrap();
    let second = sealer.seal(context, b"login-SECRET").await.unwrap();

    assert_eq!(first[0], FORMAT_KMS_V2);
    assert_eq!(*kms.generated.lock().unwrap(), 2, "a data key per seal");
    assert_ne!(first, second);
    assert!(!first.windows(12).any(|window| window == b"login-SECRET"));
    assert_eq!(sealer.open(context, &first).await.unwrap(), b"login-SECRET");
    // Another connection's context opens neither the data key nor the login.
    assert!(
        sealer
            .open(b"custom-connection:v1:team-b:conn-1", &first)
            .await
            .is_err()
    );
    let (purpose, owner) = {
        let keys = kms.keys.lock().unwrap();
        (
            keys[0].1.get("macro:purpose").cloned(),
            keys[0].1.get("macro:owner").cloned(),
        )
    };
    assert_eq!(purpose.as_deref(), Some(KMS_PURPOSE));
    assert_eq!(owner.as_deref(), Some("custom-connection:v1:team-a:conn-1"));
}

#[tokio::test]
async fn a_tampered_or_older_format_login_never_opens() {
    let sealer = KmsEnvelopeSealer::with_keys(Box::new(FakeKms::default()), KMS_PURPOSE);
    let context = b"custom-connection:v1:team-a:conn-1";
    let sealed = sealer.seal(context, b"login-SECRET").await.unwrap();

    let mut tampered = sealed.clone();
    if let Some(last) = tampered.last_mut() {
        *last ^= 1;
    }
    assert!(sealer.open(context, &tampered).await.is_err());
    let mut version_one = sealed.clone();
    version_one[0] = 1;
    assert!(sealer.open(context, &version_one).await.is_err());
    assert!(sealer.open(context, &sealed[..5]).await.is_err());
    assert!(sealer.open(context, &[]).await.is_err());
}

#[tokio::test]
async fn a_value_sealed_for_one_purpose_never_opens_for_another() {
    let kms = std::sync::Arc::new(FakeKms::default());
    struct Shared(std::sync::Arc<FakeKms>);
    #[async_trait]
    impl DataKeys for Shared {
        async fn generate(
            &self,
            context: HashMap<String, String>,
        ) -> Result<DataKey, rootcause::Report> {
            self.0.generate(context).await
        }
        async fn decrypt(
            &self,
            key_id: &str,
            encrypted: &[u8],
            context: HashMap<String, String>,
        ) -> Result<Zeroizing<Vec<u8>>, rootcause::Report> {
            self.0.decrypt(key_id, encrypted, context).await
        }
    }
    let logins = KmsEnvelopeSealer::with_keys(Box::new(Shared(kms.clone())), KMS_PURPOSE);
    let deliveries =
        KmsEnvelopeSealer::with_keys(Box::new(Shared(kms.clone())), WEBHOOK_DELIVERY_PURPOSE);
    let context = b"team-a:id-1";
    let sealed = deliveries.seal(context, b"body").await.unwrap();
    assert_eq!(deliveries.open(context, &sealed).await.unwrap(), b"body");
    assert!(logins.open(context, &sealed).await.is_err());
}

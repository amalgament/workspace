use super::*;
use jsonwebtoken::{EncodingKey, Header};
use openssl::{
    ec::{EcGroup, EcKey},
    nid::Nid,
    pkey::PKey,
};
use std::sync::OnceLock;

struct TestKeys {
    private_pem: Vec<u8>,
    public_pem: Vec<u8>,
}

fn generate_keys() -> TestKeys {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    let ec_key = EcKey::generate(&group).unwrap();
    let key = PKey::from_ec_key(ec_key).unwrap();
    TestKeys {
        private_pem: key.private_key_to_pem_pkcs8().unwrap(),
        public_pem: key.public_key_to_pem().unwrap(),
    }
}

fn test_keys() -> &'static TestKeys {
    static KEYS: OnceLock<TestKeys> = OnceLock::new();
    KEYS.get_or_init(generate_keys)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn claims(overrides: impl FnOnce(&mut AmalgamentClaims)) -> AmalgamentClaims {
    let mut c = AmalgamentClaims {
        sub: "bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb".to_string(),
        org: "aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa".to_string(),
        role: PlatformRole::Member,
        epoch: 1,
        iss: "https://console.amalgament.test".to_string(),
        aud: MACRO_AUDIENCE.to_string(),
        exp: now() + 300,
        iat: now(),
        jti: "jti-0123456789abcdefghij".to_string(),
    };
    overrides(&mut c);
    c
}

fn sign(c: &impl serde::Serialize) -> String {
    let key = EncodingKey::from_ec_pem(&test_keys().private_pem).unwrap();
    jsonwebtoken::encode(&Header::new(Algorithm::ES256), c, &key).unwrap()
}

fn verify_with(c: &AmalgamentClaims) -> Result<VerifiedAmalgament, AmalgamentError> {
    let key = DecodingKey::from_ec_pem(&test_keys().public_pem).unwrap();
    verify(&sign(c), &key, "https://console.amalgament.test")
}

#[test]
fn accepts_a_valid_assertion() {
    let verified = verify_with(&claims(|_| {})).expect("valid");
    assert_eq!(verified.role, PlatformRole::Member);
    assert_eq!(verified.epoch, 1);
}

#[test]
fn refuses_another_products_audience() {
    let c = claims(|c| c.aud = "urn:amalgament:product:everyapp".to_string());
    assert!(matches!(verify_with(&c), Err(AmalgamentError::Invalid)));
}

#[test]
fn refuses_another_issuer() {
    let c = claims(|c| c.iss = "https://elsewhere.test".to_string());
    assert!(matches!(verify_with(&c), Err(AmalgamentError::Invalid)));
}

#[test]
fn refuses_an_expired_assertion() {
    let c = claims(|c| {
        c.iat = now() - 400;
        c.exp = now() - 100;
    });
    assert!(matches!(verify_with(&c), Err(AmalgamentError::Invalid)));
}

#[test]
fn refuses_a_just_expired_assertion() {
    let c = claims(|c| {
        c.iat = now() - 301;
        c.exp = now() - 1;
    });
    assert!(matches!(verify_with(&c), Err(AmalgamentError::Invalid)));
}

#[test]
fn refuses_a_token_signed_by_another_key() {
    let other = generate_keys();
    let c = claims(|_| {});
    let key = DecodingKey::from_ec_pem(&test_keys().public_pem).unwrap();
    let forged = jsonwebtoken::encode(
        &Header::new(Algorithm::ES256),
        &c,
        &EncodingKey::from_ec_pem(&other.private_pem).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        verify(&forged, &key, "https://console.amalgament.test"),
        Err(AmalgamentError::Invalid)
    ));
}

#[test]
fn refuses_a_missing_organizations_claim() {
    let c = claims(|c| c.org = "  ".to_string());
    assert!(matches!(verify_with(&c), Err(AmalgamentError::Malformed)));
}

#[test]
fn refuses_a_non_positive_epoch() {
    let c = claims(|c| c.epoch = 0);
    assert!(matches!(verify_with(&c), Err(AmalgamentError::Malformed)));
}

#[test]
fn refuses_an_assertion_with_a_long_lifetime() {
    let c = claims(|c| c.exp = c.iat + 301);
    assert!(matches!(verify_with(&c), Err(AmalgamentError::Malformed)));
}

#[test]
fn refuses_a_future_issue_time() {
    let c = claims(|c| {
        c.iat = now() + 30;
        c.exp = c.iat + 300;
    });
    assert!(matches!(verify_with(&c), Err(AmalgamentError::Malformed)));
}

#[test]
fn refuses_unknown_roles_and_non_uuid_subjects() {
    let mut unknown_role = serde_json::to_value(claims(|_| {})).unwrap();
    unknown_role["role"] = serde_json::json!("superadmin");
    let key = DecodingKey::from_ec_pem(&test_keys().public_pem).unwrap();
    assert!(matches!(
        verify(
            &sign(&unknown_role),
            &key,
            "https://console.amalgament.test"
        ),
        Err(AmalgamentError::Invalid)
    ));
    assert!(matches!(
        verify_with(&claims(|c| c.sub = "somebody".to_string())),
        Err(AmalgamentError::Malformed)
    ));
}

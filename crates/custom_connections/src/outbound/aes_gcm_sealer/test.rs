use super::*;

#[tokio::test]
async fn a_login_opens_only_under_its_own_context() {
    let sealer = AesGcmSealer::new(&[7; 32]);
    let sealed = sealer
        .seal(b"team-a:conn-1", b"secret-login")
        .await
        .unwrap();
    assert!(!sealed.windows(12).any(|window| window == b"secret-login"));
    assert_eq!(
        sealer.open(b"team-a:conn-1", &sealed).await.unwrap(),
        b"secret-login"
    );
    assert!(sealer.open(b"team-b:conn-1", &sealed).await.is_err());
    assert!(
        AesGcmSealer::new(&[8; 32])
            .open(b"team-a:conn-1", &sealed)
            .await
            .is_err()
    );
    let mut tampered = sealed.clone();
    if let Some(last) = tampered.last_mut() {
        *last ^= 1;
    }
    assert!(sealer.open(b"team-a:conn-1", &tampered).await.is_err());
}

use super::*;
use sqlx::PgPool;

#[test]
fn a_sealed_value_opens_only_for_its_purpose_and_id() {
    let key = FieldKey::for_tests();
    let id = Uuid::from_u128(1);
    let sealed = key.seal("whatsapp.token", id, b"secret").unwrap();
    assert_eq!(
        &**key.open("whatsapp.token", id, &sealed).unwrap(),
        b"secret"
    );
    assert!(key.open("whatsapp.phone", id, &sealed).is_err());
    assert!(
        key.open("whatsapp.token", Uuid::from_u128(2), &sealed)
            .is_err()
    );
}

#[test]
fn a_keyed_hash_is_stable_and_differs_by_purpose_and_input() {
    let key = FieldKey::for_tests();
    let a = key.hmac("marketing.identifier", b"447700900123");
    assert_eq!(a, key.hmac("marketing.identifier", b"447700900123"));
    assert_ne!(a, key.hmac("whatsapp.phone", b"447700900123"));
    assert_ne!(a, key.hmac("marketing.identifier", b"447700900124"));
}

#[sqlx::test(migrations = "../../migrations/core")]
async fn a_malformed_signature_is_refused_before_any_database_read(pool: PgPool) {
    let key = FieldKey::for_tests();
    pool.close().await;
    // With the pool closed, any query would fail with Storage; Denied proves none was made.
    for bad in ["", "zz", "abcd", &"ab".repeat(31), &"ab".repeat(33)] {
        let got = verify(&pool, &key, Uuid::from_u128(1), b"{}", bad).await;
        assert!(matches!(got, Err(ActionError::Denied)), "{bad}");
    }
}

#[test]
fn an_offer_verifies_only_for_its_own_id_and_secret() {
    let key = FieldKey::for_tests();
    let offer = new_secret(&key).unwrap();
    let tag = hex::decode(&offer.tag).unwrap();
    let bytes = offer_bytes(offer.id, &offer.secret);
    assert!(key.hmac_matches("intake.offer", &bytes, &tag));
    assert!(!key.hmac_matches(
        "intake.offer",
        &offer_bytes(offer.id, &"00".repeat(32)),
        &tag
    ));
    assert!(!key.hmac_matches(
        "intake.offer",
        &offer_bytes(Uuid::from_u128(1), &offer.secret),
        &tag
    ));
    assert!(!key.hmac_matches("whatsapp.phone", &bytes, &tag));
}

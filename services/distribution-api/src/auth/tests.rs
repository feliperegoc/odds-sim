use super::*;

const NOW: i64 = 1_800_000_000;

fn issuer() -> TokenIssuer {
    TokenIssuer::ephemeral(900).expect("key")
}

#[test]
fn a_token_verifies_until_it_expires() {
    let issuer = issuer();
    let token = issuer.issue("client-a", NOW).unwrap();
    assert_eq!(token.expires_in, 900);
    let claims = issuer.verify(&token.access_token, NOW + 899).unwrap();
    assert_eq!(claims.sub, "client-a");
    assert_eq!(
        issuer.verify(&token.access_token, NOW + 901),
        Err(TokenError::Expired)
    );
}

#[test]
fn a_token_signed_by_another_key_or_tampered_is_refused() {
    let token = issuer().issue("client-a", NOW).unwrap().access_token;
    assert_eq!(issuer().verify(&token, NOW), Err(TokenError::Invalid));
    // Same issuer, payload swapped for another client: the signature no longer matches.
    let issuer = issuer();
    let real = issuer.issue("client-a", NOW).unwrap().access_token;
    let forged = URL_SAFE_NO_PAD.encode(br#"{"sub":"client-b","iat":1800000000,"exp":1900000000}"#);
    let mut parts: Vec<&str> = real.split('.').collect();
    parts[1] = &forged;
    assert_eq!(
        issuer.verify(&parts.join("."), NOW),
        Err(TokenError::Invalid)
    );
    assert_eq!(issuer.verify("not-a-token", NOW), Err(TokenError::Invalid));
}

#[test]
fn the_published_jwks_verifies_issued_tokens() {
    let issuer = issuer();
    let token = issuer.issue("client-a", NOW).unwrap().access_token;
    let jwks = issuer.jwks();
    let key = &jwks["keys"][0];
    assert_eq!(
        (
            key["kty"].as_str(),
            key["crv"].as_str(),
            key["alg"].as_str()
        ),
        (Some("OKP"), Some("Ed25519"), Some("EdDSA"))
    );
    let jwk: jsonwebtoken::jwk::Jwk = serde_json::from_value(key.clone()).unwrap();
    let decoding = jsonwebtoken::DecodingKey::from_jwk(&jwk).unwrap();
    let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::EdDSA);
    validation.validate_exp = false;
    let data = jsonwebtoken::decode::<Claims>(&token, &decoding, &validation).unwrap();
    assert_eq!(data.claims.sub, "client-a");
}

#[test]
fn a_configured_key_survives_restarts() {
    let pem = TokenIssuer::generate_pem().unwrap();
    let first = TokenIssuer::from_pem(&pem, 900).unwrap();
    let token = first.issue("client-a", NOW).unwrap().access_token;
    let second = TokenIssuer::from_pem(&pem, 900).unwrap();
    assert_eq!(second.verify(&token, NOW).unwrap().sub, "client-a");
}

#[test]
fn secrets_are_checked_against_their_argon2id_hash() {
    let hash = hash_secret("s3cret-value").unwrap();
    assert!(hash.starts_with("$argon2id$"));
    assert!(verify_secret(&hash, "s3cret-value"));
    assert!(!verify_secret(&hash, "s3cret-valuE"));
    assert!(!verify_secret("not-a-phc-string", "s3cret-value"));
}

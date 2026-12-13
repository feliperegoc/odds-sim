//! OAuth2 client credentials (ADR 0011, item 8): client secrets are checked against their
//! Argon2id hash, and access tokens are JWTs signed with Ed25519 (EdDSA), valid for a few
//! minutes. The public key is published as a JWKS for Envoy (`jwt_authn`, step 6.5).
//!
//! The signing key comes from `API_JWT_PRIVATE_KEY` (PKCS#8 PEM, kept in `.env`). Without
//! it, the API makes an ephemeral key at start-up: nothing secret is ever in the repository,
//! and a restart only invalidates tokens that would expire within minutes anyway.

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::SigningKey;
use ed25519_dalek::pkcs8::spki::der::pem::LineEnding;
use ed25519_dalek::pkcs8::{DecodePrivateKey, EncodePrivateKey};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Claims of an access token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    /// Client id (UUID of `clients.id`).
    pub sub: String,
    pub iat: i64,
    pub exp: i64,
}

/// Body of a successful `POST /oauth/token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct AccessToken {
    pub access_token: String,
    /// Always `Bearer`.
    pub token_type: String,
    /// Seconds until the token expires.
    pub expires_in: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    #[error("token expired")]
    Expired,
    #[error("invalid token")]
    Invalid,
}

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("invalid Ed25519 PKCS#8 key: {0}")]
    Key(String),
    #[error(transparent)]
    Jwt(#[from] jsonwebtoken::errors::Error),
}

/// Signs and verifies access tokens.
pub struct TokenIssuer {
    encoding: EncodingKey,
    decoding: DecodingKey,
    public_x: String,
    key_id: String,
    ttl_s: i64,
}

impl TokenIssuer {
    /// A new random key (development, or when no key is configured).
    pub fn ephemeral(ttl_s: i64) -> Result<Self, KeyError> {
        Self::from_pem(&Self::generate_pem()?, ttl_s)
    }

    /// A new random key as PKCS#8 PEM, to store in `.env`.
    pub fn generate_pem() -> Result<String, KeyError> {
        let key = SigningKey::generate(&mut OsRng);
        Ok(key
            .to_pkcs8_pem(LineEnding::LF)
            .map_err(|e| KeyError::Key(e.to_string()))?
            .to_string())
    }

    pub fn from_pem(pem: &str, ttl_s: i64) -> Result<Self, KeyError> {
        let key = SigningKey::from_pkcs8_pem(pem).map_err(|e| KeyError::Key(e.to_string()))?;
        let public_x = URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes());
        Ok(Self {
            encoding: EncodingKey::from_ed_pem(pem.as_bytes())?,
            decoding: DecodingKey::from_ed_components(&public_x)?,
            key_id: public_x.chars().take(16).collect(),
            public_x,
            ttl_s,
        })
    }

    pub fn issue(&self, client_id: &str, now_s: i64) -> Result<AccessToken, KeyError> {
        let claims = Claims {
            sub: client_id.to_owned(),
            iat: now_s,
            exp: now_s + self.ttl_s,
        };
        let mut header = Header::new(Algorithm::EdDSA);
        header.kid = Some(self.key_id.clone());
        Ok(AccessToken {
            access_token: jsonwebtoken::encode(&header, &claims, &self.encoding)?,
            token_type: "Bearer".into(),
            expires_in: self.ttl_s,
        })
    }

    /// Checks the signature and the expiry against `now_s` (no clock leeway).
    pub fn verify(&self, token: &str, now_s: i64) -> Result<Claims, TokenError> {
        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.validate_exp = false; // checked below against the given clock
        validation.required_spec_claims = ["exp", "sub"].iter().map(|s| (*s).to_owned()).collect();
        let data = jsonwebtoken::decode::<Claims>(token, &self.decoding, &validation)
            .map_err(|_| TokenError::Invalid)?;
        if data.claims.exp <= now_s {
            return Err(TokenError::Expired);
        }
        Ok(data.claims)
    }

    /// The public key, for `GET /.well-known/jwks.json`.
    pub fn jwks(&self) -> Value {
        json!({ "keys": [{
            "kty": "OKP",
            "crv": "Ed25519",
            "alg": "EdDSA",
            "use": "sig",
            "kid": self.key_id,
            "x": self.public_x,
        }]})
    }
}

/// Argon2id PHC string of a secret (used to provision test and demo clients).
pub fn hash_secret(secret: &str) -> Result<String, argon2::password_hash::Error> {
    let salt = SaltString::generate(&mut OsRng);
    Ok(Argon2::default()
        .hash_password(secret.as_bytes(), &salt)?
        .to_string())
}

/// Whether `secret` matches the stored PHC string (constant-time comparison inside argon2).
pub fn verify_secret(phc: &str, secret: &str) -> bool {
    PasswordHash::new(phc).is_ok_and(|hash| {
        Argon2::default()
            .verify_password(secret.as_bytes(), &hash)
            .is_ok()
    })
}

#[cfg(test)]
mod tests;

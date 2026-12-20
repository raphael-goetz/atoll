//! Staff passwords use Argon2id v19 with 19 MiB, two passes, one lane and a
//! 32-byte output. One lane keeps CPU usage predictable on a shared game host.
//! Each PHC string includes its work factors and a fresh 16-byte random salt.

use argon2::{
    Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version,
    password_hash::SaltString,
};
use atoll_types::{ApiError, ErrorCode};

const MAX_BYTES: usize = 1024;

pub(crate) fn validate(password: &str) -> Result<(), ApiError> {
    if password.len() > MAX_BYTES || password.chars().count() < 12 {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Use at least 12 characters and at most 1024 bytes for the password",
        ));
    }
    Ok(())
}

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Password service unavailable")
}

fn hasher() -> Result<Argon2<'static>, ApiError> {
    let params = Params::new(19 * 1024, 2, 1, Some(32)).map_err(|_| unavailable())?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

pub(crate) fn hash(password: &str) -> Result<String, ApiError> {
    validate(password)?;
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|_| unavailable())?;
    let salt = SaltString::encode_b64(&random).map_err(|_| unavailable())?;
    Ok(hasher()?
        .hash_password(password.as_bytes(), &salt)
        .map_err(|_| unavailable())?
        .to_string())
}

pub(crate) fn verify(password: &str, encoded: Option<&str>) -> Result<(), ApiError> {
    let denied = || ApiError::new(ErrorCode::Unauthorized, "Invalid credentials");
    if password.len() > MAX_BYTES {
        return Err(denied());
    }
    let argon = hasher()?;
    let Some(stored) = encoded
        .and_then(|phc| PasswordHash::new(phc).ok())
        .filter(|hash| hash.algorithm == argon2::ARGON2ID_IDENT)
    else {
        // Missing and disabled accounts still pay for one full derivation.
        argon
            .hash_password_into(password.as_bytes(), &[0; 16], &mut [0; 32])
            .map_err(|_| unavailable())?;
        return Err(denied());
    };
    argon
        .verify_password(password.as_bytes(), &stored)
        .map_err(|_| denied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::OperationId;

    #[test]
    fn salts_are_unique_and_failures_are_indistinguishable() {
        let secret = OperationId::generate().to_string();
        let encoded = hash(&secret).unwrap();
        assert!(encoded.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert!(encoded != hash(&secret).unwrap());
        verify(&secret, Some(&encoded)).unwrap();
        let wrong = OperationId::generate().to_string();
        let error = verify(&wrong, Some(&encoded)).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unauthorized);
        assert_eq!(error, verify(&wrong, None).unwrap_err());
        assert_eq!(error, verify(&wrong, Some("")).unwrap_err());
    }

    #[test]
    fn creation_counts_characters_and_bounds_bytes() {
        assert!(validate(&"é".repeat(11)).is_err());
        assert!(validate(&"é".repeat(12)).is_ok());
        assert!(validate(&"é".repeat(MAX_BYTES / 2)).is_ok());
        assert!(validate(&"é".repeat(MAX_BYTES / 2 + 1)).is_err());
    }
}

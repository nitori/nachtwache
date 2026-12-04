//! Bearer token authentication.

use axum::extract::{Request, State};
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::Response;
use subtle::ConstantTimeEq;

use super::error::ApiError;
use crate::app::AppState;

/// Middleware that lets a request pass only with `Authorization: Bearer <token>`
/// carrying one of the configured tokens.
pub async fn require_token(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let presented = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(bearer_token)
        .ok_or(ApiError::Unauthorized)?;

    if !is_known_token(&state.config.api_tokens, presented) {
        return Err(ApiError::Unauthorized);
    }
    Ok(next.run(request).await)
}

/// The token of a `Bearer <token>` header value. The scheme is case-insensitive.
fn bearer_token(header: &str) -> Option<&str> {
    let (scheme, token) = header.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// Compares against every configured token in constant time, so the response
/// time doesn't reveal how much of a token was right.
fn is_known_token(tokens: &[String], presented: &str) -> bool {
    let mut known = false;
    for token in tokens {
        known |= bool::from(token.as_bytes().ct_eq(presented.as_bytes()));
    }
    known
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_the_token() {
        assert_eq!(bearer_token("Bearer abc"), Some("abc"));
        assert_eq!(bearer_token("bearer  abc "), Some("abc"));
    }

    #[test]
    fn rejects_other_schemes_and_empty_tokens() {
        assert_eq!(bearer_token("Basic dXNlcjpwdw=="), None);
        assert_eq!(bearer_token("Bearer "), None);
        assert_eq!(bearer_token("abc"), None);
    }

    #[test]
    fn matches_any_configured_token() {
        let tokens = vec!["first".to_owned(), "second".to_owned()];
        assert!(is_known_token(&tokens, "first"));
        assert!(is_known_token(&tokens, "second"));
        assert!(!is_known_token(&tokens, "third"));
        assert!(!is_known_token(&tokens, "firs"));
        assert!(!is_known_token(&[], "first"));
    }
}

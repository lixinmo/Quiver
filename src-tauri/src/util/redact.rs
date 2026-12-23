use once_cell::sync::Lazy;
use regex::Regex;

static RE_GO_KEYRING: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"go-keyring-base64:[A-Za-z0-9+/=_-]{8,}").unwrap());
static RE_QUIVER_B64: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"quiver-b64:[A-Za-z0-9+/=_-]{8,}").unwrap());
static RE_JWT: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{4,}").unwrap());
static RE_GOOGLE_ACCESS: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"ya29\.[A-Za-z0-9._-]{12,}").unwrap());
static RE_GOOGLE_REFRESH: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"1//[A-Za-z0-9._-]{12,}").unwrap());
static RE_OPENAI_OR_ANTHROPIC: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"sk-[A-Za-z0-9._-]{12,}").unwrap());
static RE_KV_SECRET: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r#"(?i)("(?:access_token|refresh_token|id_token|accessToken|refreshToken|api_key|apiKey|secret|password|authorization|token)"\s*:\s*")([^"]{8,})(")"#,
    )
    .unwrap()
});
static RE_BEARER: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)(Bearer\s+)[A-Za-z0-9._+/=-]{16,}").unwrap());

/// 脱敏所有日志和错误文案中的 Token / 密钥，确保绝不输出明文。
pub fn redact_secrets(input: &str) -> String {
    let s = RE_GO_KEYRING.replace_all(input, "go-keyring-base64:<REDACTED>");
    let s = RE_QUIVER_B64.replace_all(&s, "quiver-b64:<REDACTED>");
    let s = RE_JWT.replace_all(&s, "<REDACTED_JWT>");
    let s = RE_GOOGLE_ACCESS.replace_all(&s, "<REDACTED_TOKEN>");
    let s = RE_GOOGLE_REFRESH.replace_all(&s, "<REDACTED_REFRESH_TOKEN>");
    let s = RE_OPENAI_OR_ANTHROPIC.replace_all(&s, "<REDACTED_KEY>");
    let s = RE_KV_SECRET.replace_all(&s, "${1}<REDACTED>${3}");
    let s = RE_BEARER.replace_all(&s, "${1}<REDACTED>");
    s.into_owned()
}

/// 将邮箱脱敏为 `ab***@domain.com`，用于日志与自检输出。
pub fn mask_email(email: &str) -> String {
    let trimmed = email.trim();
    if let Some((local, domain)) = trimmed.split_once('@') {
        let prefix: String = local.chars().take(2).collect();
        if local.chars().count() > 2 {
            format!("{prefix}***@{domain}")
        } else {
            format!("***@{domain}")
        }
    } else if trimmed.len() > 6 {
        format!("{}***", &trimmed[..3])
    } else {
        "***".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_redact_tokens() {
        let sample = r#"err: {"access_token": "ya29.a0AfH6SMBxVeryLongAccessTokenValue12345", "refresh_token": "1//0gSuperSecretRefreshToken999"} jwt=eyJhbGciOiJSUzI1NiJ9.eyJlbWFpbCI6InRlc3RAZXhhbXBsZS5jb20ifQ.sig12345 key=sk-ant-api03-secretvalue123456"#;
        let out = redact_secrets(sample);
        assert!(!out.contains("ya29."));
        assert!(!out.contains("1//0g"));
        assert!(!out.contains("eyJhbGci"));
        assert!(!out.contains("sk-ant-"));
        assert!(out.contains("<REDACTED"));
    }

    #[test]
    fn test_mask_email() {
        assert_eq!(mask_email("alice@gmail.com"), "al***@gmail.com");
        assert_eq!(mask_email("a@b.com"), "***@b.com");
    }
}

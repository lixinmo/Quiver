use base64::{engine::general_purpose, Engine as _};
use serde_json::Value;

/// 仅对 JWT payload 进行 base64url 解码（不做网络校验，不打印原文）。
pub fn decode_jwt_payload(jwt: &str) -> Option<Value> {
    let mut parts = jwt.trim().split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let decoded = general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64.trim_end_matches('='))
        .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(payload_b64.trim_end_matches('=')))
        .ok()?;
    serde_json::from_slice::<Value>(&decoded).ok()
}

#[derive(Debug, Clone, Default)]
pub struct OpenAiJwtInfo {
    pub email: Option<String>,
    pub plan_type: Option<String>,
    pub account_id: Option<String>,
    pub exp: Option<i64>,
    pub iat: Option<i64>,
}

pub fn extract_openai_jwt_info(jwt: &str) -> OpenAiJwtInfo {
    let Some(payload) = decode_jwt_payload(jwt) else {
        return OpenAiJwtInfo::default();
    };
    let auth_claim = payload.get("https://api.openai.com/auth");
    let profile_claim = payload.get("https://api.openai.com/profile");

    let email = payload
        .get("email")
        .and_then(Value::as_str)
        .or_else(|| profile_claim.and_then(|c| c.get("email")).and_then(Value::as_str))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let plan_type = auth_claim
        .and_then(|c| c.get("chatgpt_plan_type"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let account_id = auth_claim
        .and_then(|c| c.get("chatgpt_account_id"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let exp = payload.get("exp").and_then(Value::as_i64);
    let iat = payload.get("iat").and_then(Value::as_i64);

    OpenAiJwtInfo {
        email,
        plan_type,
        account_id,
        exp,
        iat,
    }
}

pub fn extract_jwt_exp(jwt: &str) -> Option<i64> {
    decode_jwt_payload(jwt)?.get("exp")?.as_i64()
}

pub fn extract_google_jwt_email(jwt: &str) -> Option<String> {
    decode_jwt_payload(jwt)?
        .get("email")?
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 从 OpenAI 官方 `id_token` 中解析登录方式（仅做 base64url 解码，不做网络请求）。
pub fn extract_openai_login_method(id_token: &str) -> Option<String> {
    let payload = decode_jwt_payload(id_token)?;

    if let Some(provider) = payload
        .get("auth_provider")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
    {
        return Some(provider);
    }

    if let Some(amr_list) = payload.get("amr").and_then(Value::as_array) {
        let vals: Vec<String> = amr_list
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_lowercase())
            .collect();

        if vals.iter().any(|v| v == "urn:openai:amr:google") {
            return Some("google".to_string());
        }
        if vals.iter().any(|v| v == "urn:openai:amr:apple") {
            return Some("apple".to_string());
        }
        if vals.iter().any(|v| v == "urn:openai:amr:microsoft") {
            return Some("microsoft".to_string());
        }
        if vals
            .iter()
            .any(|v| v == "pwd" || v == "urn:openai:amr:password")
        {
            return Some("password".to_string());
        }
        if vals.iter().any(|v| v == "urn:openai:amr:otp_email") {
            return Some("passwordless".to_string());
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_jwt(payload: &serde_json::Value) -> String {
        let header = general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
        let body = general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string());
        format!("{header}.{body}.fakesig")
    }

    #[test]
    fn test_extract_openai_login_method() {
        let jwt_google = fake_jwt(&serde_json::json!({ "auth_provider": "Google" }));
        assert_eq!(
            extract_openai_login_method(&jwt_google).as_deref(),
            Some("google")
        );

        let jwt_amr_pwd = fake_jwt(&serde_json::json!({ "amr": ["pwd", "otp"] }));
        assert_eq!(
            extract_openai_login_method(&jwt_amr_pwd).as_deref(),
            Some("password")
        );

        let jwt_empty = fake_jwt(&serde_json::json!({ "email": "a@example.com" }));
        assert_eq!(extract_openai_login_method(&jwt_empty), None);
    }
}

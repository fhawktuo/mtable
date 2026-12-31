//! mt-auth：凭据的纯逻辑——密码哈希、随机令牌、令牌的摘要。零 IO、不碰库（库访问在 mt-db::auth）。
//!
//! - 密码：argon2id，库里存 PHC 字符串（自带盐和参数）。
//! - 令牌：32 字节随机数 → base64url（无填充，43 字符）。个人令牌前面加 `mt_`，一眼看得出是什么；
//!   库里只存 SHA-256 摘要，明文只在创建时出现一次。

pub mod directory;

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use mt_core::error::AppError;
use rand::{TryRng, rngs::SysRng};
use sha2::{Digest, Sha256};

/// 个人令牌明文的前缀（`Authorization: Bearer mt_…`）。
pub const TOKEN_PREFIX: &str = "mt_";
const TOKEN_BYTES: usize = 32;

/// 哈希一个密码，返回 PHC 字符串。
pub fn hash_password(password: &str) -> Result<String, AppError> {
    // argon2 0.6 由 PasswordHasher 为每次调用生成随机盐。
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| AppError::internal(format!("密码哈希失败：{e}")))
}

/// 校验密码。哈希为空、格式坏了、不匹配都是 false——调用方只区分「对 / 不对」。
pub fn verify_password(password: &str, hash: &str) -> bool {
    match PasswordHash::new(hash) {
        Ok(parsed) => Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok(),
        Err(_) => false,
    }
}

// 由 argon2 0.5.3 生成的公开测试向量，无对应账号。用它确保升级后仍执行完整校验。
const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$bXRhYmxlLXRlc3Qtc2FsdA$v1w07lpwo/oiKL4I8oskpSnOV3xPW3FYCanAOfOZDMM";

/// 账号不存在时也跑一次哈希校验，丢弃结果。
pub fn burn_a_hash(password: &str) {
    let _ = verify_password(password, DUMMY_HASH);
}

/// 生成一条令牌的明文（不带前缀）。
pub fn random_token() -> Result<String, AppError> {
    let mut bytes = [0u8; TOKEN_BYTES];
    SysRng.try_fill_bytes(&mut bytes).unwrap_or_else(|e| {
        // 取不到系统随机数就没法安全地发令牌，直接 panic：这台机器不该对外服务。
        panic!("系统随机数不可用：{e}");
    });
    Ok(base64url(&bytes))
}

/// 新的个人令牌明文：`mt_` + 43 字符。只在创建时出现一次。
pub fn new_api_token() -> Result<String, AppError> {
    Ok(format!("{TOKEN_PREFIX}{}", random_token()?))
}

/// 库里存的摘要：SHA-256 的十六进制。
pub fn token_hash(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// 从 `Authorization` 头里取出个人令牌明文：只认 `Bearer mt_…`，别的都是 None。
pub fn parse_bearer(value: &str) -> Option<&str> {
    let (scheme, rest) = value.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    token.starts_with(TOKEN_PREFIX).then_some(token)
}

/// base64url，无填充（RFC 4648 §5）。
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[n as usize & 63] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_pre_upgrade_password_hash() {
        // 固定样例盐为 mtable-test-salt，使用旧版的默认参数。
        assert!(verify_password("mtable-test-旧版", DUMMY_HASH));
        assert!(!verify_password("mtable-test-其他", DUMMY_HASH));
    }

    #[test]
    fn password_round_trip() {
        let hash = hash_password("correct horse 一匹马").unwrap();
        assert!(hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert_ne!(hash, hash_password("correct horse 一匹马").unwrap());
        assert!(verify_password("correct horse 一匹马", &hash));
        assert!(!verify_password("correct horse", &hash));
        assert!(!verify_password("x", ""));
        assert!(!verify_password("x", "not-a-hash"));
        burn_a_hash("x");
    }

    #[test]
    fn tokens_are_long_unique_and_prefixed() {
        let a = random_token().unwrap();
        let b = random_token().unwrap();
        assert_eq!(a.len(), 43, "{a}");
        assert_ne!(a, b);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        );
        let t = new_api_token().unwrap();
        assert!(t.starts_with("mt_") && t.len() == 46, "{t}");
        assert_eq!(token_hash("mt_abc").len(), 64);
        assert_ne!(token_hash("mt_abc"), token_hash("mt_abd"));
    }

    #[test]
    fn pre_upgrade_token_hash_and_share_grant_still_match() {
        use mt_core::share::{GrantClaims, issue_grant, verify_grant};

        // 用 sha2 0.10 和 hmac 0.12 生成的固定样例，同时验证旧授权和新签发结果。
        let hash = token_hash("mt_abc");
        assert_eq!(
            hash,
            "f916cee80d75587885fb6197f2a56b2e950ebd29ed5fa6d989af5079e68646db"
        );
        let claims = GrantClaims {
            share_id: uuid::Uuid::nil(),
            version: 3,
            exp: 1_700_000_000_000,
        };
        let grant = concat!(
            "ms1.eyJzaGFyZV9pZCI6IjAwMDAwMDAwLTAwMDAtMDAwMC0wMDAwLTAwMDAw",
            "MDAwMDAwMCIsInZlcnNpb24iOjMsImV4cCI6MTcwMDAwMDAwMDAwMH0",
            ".rvxSsZ2Ez9gJD8EfhX9wqG7zKK2Tdmp0WX3d-1kpNEA",
        );
        assert_eq!(verify_grant(&hash, grant).unwrap(), claims);
        assert_eq!(issue_grant(&hash, &claims), grant);
    }

    #[test]
    fn base64url_matches_the_standard_vectors() {
        // RFC 4648 §10 的测试向量，去掉填充
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(b"foob"), "Zm9vYg");
        assert_eq!(base64url(b"fooba"), "Zm9vYmE");
        assert_eq!(base64url(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn bearer_parsing() {
        assert_eq!(parse_bearer("Bearer mt_abc"), Some("mt_abc"));
        assert_eq!(parse_bearer("bearer   mt_abc  "), Some("mt_abc"));
        assert_eq!(parse_bearer("Basic mt_abc"), None);
        assert_eq!(parse_bearer("Bearer abc"), None);
        assert_eq!(parse_bearer("Bearer"), None);
    }
}

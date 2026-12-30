//! mt-auth：凭据的纯逻辑——密码哈希、随机令牌、令牌的摘要。零 IO、不碰库（库访问在 mt-db::auth）。
//!
//! - 密码：argon2id，库里存 PHC 字符串（自带盐和参数）。
//! - 令牌：32 字节随机数 → base64url（无填充，43 字符）。个人令牌前面加 `mt_`，一眼看得出是什么；
//!   库里只存 SHA-256 摘要，明文只在创建时出现一次。

pub mod directory;

use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{SaltString, rand_core::OsRng},
};
use mt_core::error::AppError;
use rand::RngCore;
use sha2::{Digest, Sha256};

/// 个人令牌明文的前缀（`Authorization: Bearer mt_…`）。
pub const TOKEN_PREFIX: &str = "mt_";
const TOKEN_BYTES: usize = 32;

/// 哈希一个密码，返回 PHC 字符串。
pub fn hash_password(password: &str) -> Result<String, AppError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        // password_hash::Error 没实现 std::error::Error，只能拼进消息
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

/// 账号不存在时也跑一次哈希校验，让「邮箱不存在」和「密码不对」耗时一样。
pub fn burn_a_hash(password: &str) {
    // 一个格式合法的 PHC 串（随便什么盐都行），只用来耗时。
    const DUMMY: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$UqJWZ0h6xFRlyl0l9d2Jq4t4x5c6v7b8n9m0a1b2c3d";
    let _ = verify_password(password, DUMMY);
}

/// 生成一条令牌的明文（不带前缀）。
pub fn random_token() -> Result<String, AppError> {
    let mut bytes = [0u8; TOKEN_BYTES];
    OsRng.try_fill_bytes(&mut bytes).unwrap_or_else(|e| {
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
    fn password_round_trip() {
        let hash = hash_password("correct horse 一匹马").unwrap();
        assert!(hash.starts_with("$argon2id$"), "{hash}");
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

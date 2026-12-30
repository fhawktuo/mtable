//! 无载荷 Web Push。标题正文由本地 service worker 固定生成。
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use reqwest::Url;
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};

pub struct Sender {
    pair: EcdsaKeyPair,
    contact: String,
}
pub fn endpoint(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    let allowed = matches!(
        host,
        "fcm.googleapis.com" | "updates.push.services.mozilla.com" | "web.push.apple.com"
    ) || host.ends_with(".notify.windows.com");
    (allowed
        && raw.len() <= 2048
        && url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.path().len() > 1)
        .then_some(url)
}
impl Sender {
    pub fn configured() -> Option<Self> {
        let bytes = STANDARD
            .decode(std::env::var("MT_PUSH_PKCS8").ok()?.trim())
            .ok()?;
        let pair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            &bytes,
            &SystemRandom::new(),
        )
        .ok()?;
        let contact = std::env::var("MT_PUSH_CONTACT").ok()?;
        if !contact.starts_with("mailto:") && !contact.starts_with("https://") {
            return None;
        }
        Some(Self { pair, contact })
    }
    pub fn key(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.pair.public_key().as_ref())
    }
    pub async fn send(&self, client: &reqwest::Client, raw: &str) -> Option<u16> {
        let url = endpoint(raw)?;
        let claims = serde_json::json!({"aud":url.origin().ascii_serialization(),"exp":chrono::Utc::now().timestamp()+3600,"sub":self.contact});
        let message = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(br#"{"typ":"JWT","alg":"ES256"}"#),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let sig = self
            .pair
            .sign(&SystemRandom::new(), message.as_bytes())
            .ok()?;
        let auth = format!(
            "vapid t={message}.{}, k={}",
            URL_SAFE_NO_PAD.encode(sig.as_ref()),
            self.key()
        );
        Some(
            client
                .post(url)
                .timeout(std::time::Duration::from_secs(6))
                .header("TTL", "600")
                .header("Authorization", auth)
                .body(Vec::new())
                .send()
                .await
                .ok()?
                .status()
                .as_u16(),
        )
    }
}
#[test]
fn only_browser_push_services() {
    assert!(endpoint("https://fcm.googleapis.com/fcm/send/abc").is_some());
    for bad in [
        "https://localhost/abc",
        "https://fcm.googleapis.com.invalid/abc",
        "http://web.push.apple.com/x",
        "https://web.push.apple.com:8081/x",
    ] {
        assert!(endpoint(bad).is_none())
    }
}

//! 附件（M5，合同 API-M5 §3）：文件头探测、名字清洗、单元格值的形状校验与显示文本。
//! 纯函数，不碰库和盘；文件登记与「挂在哪条记录上」的簿记在 mt-db 的 files 模块。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// 一个单元格最多放几个文件。
pub const MAX_FILES_PER_CELL: usize = 20;
/// 文件名上限（字符）。
pub const MAX_FILE_NAME_CHARS: usize = 255;
/// 表单品牌图（X2）的体积上限：2 MB。
pub const MAX_BRAND_IMAGE_BYTES: i64 = 2 * 1024 * 1024;
/// 表单品牌图（X2）的边长上限（像素）。
pub const MAX_BRAND_IMAGE_PIXELS: i32 = 4096;
/// 表单品牌图（X2）接受的类型。svg 不收：能带脚本，公开页不能直接内联。
pub const BRAND_IMAGE_MIMES: &[&str] = &["image/png", "image/jpeg", "image/webp", "image/gif"];

/// 这张图能不能当表单品牌图（X2）：类型、体积、像素三条。返回不能用的原因。
pub fn brand_image_rejection(
    mime_type: &str,
    size: i64,
    width: Option<i32>,
    height: Option<i32>,
) -> Option<&'static str> {
    if !BRAND_IMAGE_MIMES.contains(&mime_type) {
        return Some("品牌图只能是 PNG、JPEG、WebP 或 GIF");
    }
    if size > MAX_BRAND_IMAGE_BYTES {
        return Some("品牌图不能超过 2 MB");
    }
    match (width, height) {
        (Some(w), Some(h)) if w >= 1 && h >= 1 => {
            if w > MAX_BRAND_IMAGE_PIXELS || h > MAX_BRAND_IMAGE_PIXELS {
                Some("品牌图边长不能超过 4096 像素")
            } else {
                None
            }
        }
        _ => Some("品牌图尺寸无法识别，请换一张 PNG、JPEG、WebP 或 GIF"),
    }
}

/// 探测文件头用前多少字节：JPEG 的尺寸段一般紧跟在文件头之后，64 KB 足够；没有就当没有尺寸。
pub const SNIFF_BYTES: usize = 64 * 1024;

/// 后缀黑名单（不分大小写）：附件是给人下载的，不能变成点一下就执行。
pub const BLOCKED_EXTENSIONS: &[&str] = &[
    "exe", "bat", "cmd", "com", "msi", "scr", "pif", "jar", "sh", "php", "pl", "cgi", "dll", "so",
    "html", "htm", "xhtml",
];

/// 单元格里的一项（合同 §3.1）。服务端按 file 表重建，客户端写进来时只需要 id。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRef {
    pub id: Uuid,
    pub name: String,
    pub size: i64,
    pub mime_type: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub uploaded_by: Uuid,
    #[serde(with = "crate::time::ts_ms")]
    pub uploaded_at: DateTime<Utc>,
}

/// 边收边算的 SHA-256（上传时流过一遍，不整个读进内存）。
#[derive(Default)]
pub struct Digest(sha2::Sha256);

impl Digest {
    pub fn update(&mut self, bytes: &[u8]) {
        use sha2::Digest as _;
        self.0.update(bytes);
    }

    pub fn finish(self) -> Vec<u8> {
        use sha2::Digest as _;
        self.0.finalize().to_vec()
    }
}

/// 客户端的文件名：去掉路径（浏览器有时给完整路径）、截到 255 个字符、空了叫「未命名」。
pub fn clean_file_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let cut: String = base.chars().take(MAX_FILE_NAME_CHARS).collect();
    let cut = cut.trim();
    if cut.is_empty() {
        "未命名".to_string()
    } else {
        cut.to_string()
    }
}

/// 小写的后缀（没有点或以点开头 → None）。
pub fn extension(name: &str) -> Option<String> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    if ext.is_empty() || ext.contains(' ') {
        None
    } else {
        Some(ext)
    }
}

pub fn is_blocked_extension(name: &str) -> bool {
    extension(name).is_some_and(|e| BLOCKED_EXTENSIONS.contains(&e.as_str()))
}

/// 按文件头认出常见格式：（MIME，图片尺寸）。认不出 → None。
pub fn sniff(bytes: &[u8]) -> Option<(&'static str, Option<(u32, u32)>)> {
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(("image/jpeg", jpeg_size(bytes)));
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        let size = if bytes.len() >= 24 {
            let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            Some((w, h))
        } else {
            None
        };
        return Some(("image/png", size));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        let size = if bytes.len() >= 10 {
            Some((
                u16::from_le_bytes([bytes[6], bytes[7]]) as u32,
                u16::from_le_bytes([bytes[8], bytes[9]]) as u32,
            ))
        } else {
            None
        };
        return Some(("image/gif", size));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("image/webp", webp_size(bytes)));
    }
    if bytes.starts_with(b"%PDF-") {
        return Some(("application/pdf", None));
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return Some(("application/zip", None));
    }
    None
}

/// JPEG：找 SOF 段（C0–CF，去掉 C4 / C8 / CC 这三个不是 SOF 的），段里第 5–8 字节是高、宽。
fn jpeg_size(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i + 9 <= b.len() {
        if b[i] != 0xFF {
            return None;
        }
        let marker = b[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        let sof = matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if sof {
            let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
            let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
            return Some((w, h));
        }
        // 没有长度字节的段：SOI、RSTn、TEM
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            i += 2;
            continue;
        }
        if i + 4 > b.len() {
            return None;
        }
        // 到扫描数据还没有尺寸就算了
        if marker == 0xDA {
            return None;
        }
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        i += 2 + len;
    }
    None
}

/// WebP 三种：VP8（有损）、VP8L（无损）、VP8X（扩展，带画布尺寸）。
fn webp_size(b: &[u8]) -> Option<(u32, u32)> {
    match b.get(12..16)? {
        b"VP8 " if b.len() >= 30 => {
            let w = u16::from_le_bytes([b[26], b[27]]) as u32 & 0x3fff;
            let h = u16::from_le_bytes([b[28], b[29]]) as u32 & 0x3fff;
            Some((w, h))
        }
        b"VP8L" if b.len() >= 25 => {
            let bits = u32::from_le_bytes([b[21], b[22], b[23], b[24]]);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        b"VP8X" if b.len() >= 30 => {
            let w = u32::from(b[24]) | u32::from(b[25]) << 8 | u32::from(b[26]) << 16;
            let h = u32::from(b[27]) | u32::from(b[28]) << 8 | u32::from(b[29]) << 16;
            Some((w + 1, h + 1))
        }
        _ => None,
    }
}

/// 浏览器给的 MIME 合法就用；再按文件头纠正。两者都没有 → application/octet-stream。
/// 只认 token/subtoken 的形状，免得把乱七八糟的头原样回给浏览器。
pub fn resolve_mime(client: Option<&str>, bytes: &[u8]) -> String {
    if let Some((mime, _)) = sniff(bytes) {
        return mime.to_string();
    }
    client
        .and_then(|c| c.split(';').next())
        .map(str::trim)
        .filter(|c| {
            c.len() <= 100
                && c.contains('/')
                && c.chars().all(|ch| {
                    ch.is_ascii_alphanumeric() || matches!(ch, '.' | '+' | '-' | '/' | '_')
                })
        })
        .unwrap_or("application/octet-stream")
        .to_string()
}

/// 图片和 PDF 在浏览器里直接看，其它下载。SVG 算脚本载体，不 inline。
pub fn is_inline(mime: &str) -> bool {
    (mime.starts_with("image/") && mime != "image/svg+xml") || mime == "application/pdf"
}

/// 单元格值的形状：null / 数组，每项是带 UUID id 的对象。空数组按空值处理。
/// 每个文件是否属于这张表、是否挂在别的记录上，写库时再查。
pub fn normalize_file_list(value: &Value) -> Result<Option<Value>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                let Some(id) = item.get("id").and_then(Value::as_str) else {
                    return Err(format!("第 {} 个附件应为带 id 的对象", i + 1));
                };
                Uuid::parse_str(id).map_err(|_| format!("第 {} 个附件的 id 不是 UUID", i + 1))?;
            }
            Ok(if items.is_empty() {
                None
            } else {
                Some(value.clone())
            })
        }
        _ => Err("附件应为文件清单数组".into()),
    }
}

/// 值里引用的文件 id（顺序就是显示顺序）。
pub fn file_ids(value: &Value) -> Vec<Uuid> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.get("id").and_then(Value::as_str))
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// 清单里的文件名。
pub fn names(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|v| {
                    v.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("未命名")
                        .to_string()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 变更历史、Webhook 里用的摘要：「2 个文件：发票.jpg、合同.pdf」；一个文件就只写名字；空 = 空串。
pub fn summary(value: &Value) -> String {
    let names = names(value);
    if names.is_empty() {
        return String::new();
    }
    if names.len() == 1 {
        return names[0].clone();
    }
    format!("{} 个文件：{}", names.len(), names.join("、"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        v.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R']);
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 6, 0, 0, 0]);
        v
    }

    fn jpeg() -> Vec<u8> {
        // SOI + APP0（16 字节）+ SOF0：高 480、宽 640
        vec![
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0, 1, 1, 0, 0, 1, 0, 1, 0,
            0, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x01, 0xE0, 0x02, 0x80, 0x03, 0x01, 0x11, 0x00, 0x02,
            0x11, 0x00, 0x03, 0x11, 0x00,
        ]
    }

    #[test]
    fn sniffs_common_formats_and_sizes() {
        assert_eq!(sniff(&png(800, 600)), Some(("image/png", Some((800, 600)))));
        assert_eq!(sniff(&jpeg()), Some(("image/jpeg", Some((640, 480)))));
        assert_eq!(
            sniff(b"GIF89a\x10\x00\x20\x00"),
            Some(("image/gif", Some((16, 32))))
        );
        // RIFF + 大小 + WEBP + VP8X + 块大小(10) + 标志 + 宽-1 + 高-1
        let mut webp = b"RIFF\x00\x00\x00\x00WEBPVP8X".to_vec();
        webp.extend_from_slice(&[10, 0, 0, 0, 0, 0, 0, 0, 0x3F, 0x42, 0x0F, 0x3F, 0, 0, 0, 0]);
        assert_eq!(sniff(&webp), Some(("image/webp", Some((1_000_000, 64)))));
        assert_eq!(sniff(b"%PDF-1.7"), Some(("application/pdf", None)));
        assert_eq!(sniff(b"hello"), None);
    }

    #[test]
    fn resolves_mime_from_header_first() {
        assert_eq!(resolve_mime(Some("image/jpeg"), &png(1, 1)), "image/png");
        assert_eq!(
            resolve_mime(Some("text/plain; charset=utf-8"), b"abc"),
            "text/plain"
        );
        assert_eq!(
            resolve_mime(Some("weird mime with spaces"), b"abc"),
            "application/octet-stream"
        );
        assert_eq!(resolve_mime(None, b"abc"), "application/octet-stream");
    }

    #[test]
    fn cleans_names_and_blocks_extensions() {
        assert_eq!(clean_file_name("C:\\Users\\me\\发票.jpg"), "发票.jpg");
        assert_eq!(clean_file_name("  "), "未命名");
        assert_eq!(
            clean_file_name(&"a".repeat(300)).chars().count(),
            MAX_FILE_NAME_CHARS
        );
        assert!(is_blocked_extension("setup.EXE"));
        assert!(is_blocked_extension("page.html"));
        assert!(!is_blocked_extension("photo.jpeg"));
        assert!(!is_blocked_extension("noext"));
    }

    #[test]
    fn normalizes_file_lists() {
        assert_eq!(normalize_file_list(&Value::Null), Ok(None));
        assert_eq!(normalize_file_list(&serde_json::json!([])), Ok(None));
        let id = Uuid::new_v4();
        assert!(normalize_file_list(&serde_json::json!([{ "id": id }])).is_ok());
        let err =
            normalize_file_list(&serde_json::json!([{ "id": id }, { "name": "a" }])).unwrap_err();
        assert_eq!(err, "第 2 个附件应为带 id 的对象");
        assert!(
            normalize_file_list(&serde_json::json!([{ "id": "x" }]))
                .unwrap_err()
                .contains("不是 UUID")
        );
        assert!(normalize_file_list(&serde_json::json!("a.jpg")).is_err());
        assert_eq!(file_ids(&serde_json::json!([{ "id": id }])), vec![id]);
    }

    #[test]
    fn summarizes_lists() {
        assert_eq!(summary(&Value::Null), "");
        assert_eq!(
            summary(&serde_json::json!([{ "name": "发票.jpg" }])),
            "发票.jpg"
        );
        assert_eq!(
            summary(&serde_json::json!([{ "name": "发票.jpg" }, { "name": "合同.pdf" }])),
            "2 个文件：发票.jpg、合同.pdf"
        );
    }

    /// X2-1：品牌图只收 PNG / JPEG / WebP / GIF，限体积与像素。
    #[test]
    fn brand_image_rules() {
        assert_eq!(
            brand_image_rejection("image/png", 1024, Some(64), Some(64)),
            None
        );
        assert_eq!(
            brand_image_rejection("image/webp", 1024, Some(4096), Some(1)),
            None
        );
        assert_eq!(
            brand_image_rejection("image/svg+xml", 10, None, None),
            Some("品牌图只能是 PNG、JPEG、WebP 或 GIF")
        );
        assert_eq!(
            brand_image_rejection("application/pdf", 10, None, None),
            Some("品牌图只能是 PNG、JPEG、WebP 或 GIF")
        );
        assert_eq!(
            brand_image_rejection("image/png", MAX_BRAND_IMAGE_BYTES + 1, Some(1), Some(1)),
            Some("品牌图不能超过 2 MB")
        );
        assert_eq!(
            brand_image_rejection("image/png", 10, Some(4097), Some(10)),
            Some("品牌图边长不能超过 4096 像素")
        );
        assert_eq!(
            brand_image_rejection("image/png", 10, None, None),
            Some("品牌图尺寸无法识别，请换一张 PNG、JPEG、WebP 或 GIF")
        );
        assert_eq!(
            brand_image_rejection("image/gif", 10, Some(0), Some(10)),
            Some("品牌图尺寸无法识别，请换一张 PNG、JPEG、WebP 或 GIF")
        );
    }
}

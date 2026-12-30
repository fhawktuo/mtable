//! 全局 ID：UUIDv7（技术方案 D6）。
//!
//! 时间有序 → 单列主键索引不会像 UUIDv4 那样随机分裂 B-tree；无中心发号器。
//! 代价：ID 泄漏创建时间——我们接受（`created_at` 本来就可见）；**无权访问的记录连 ID 都不返回**。

use crate::error::{AppError, ErrorCode};
use uuid::Uuid;

pub fn new_id() -> Uuid {
    Uuid::now_v7()
}

/// 解析路径 / 查询串里的 ID。格式不对 → `VALIDATION_FAILED`。
pub fn parse_id(raw: &str) -> Result<Uuid, AppError> {
    Uuid::parse_str(raw).map_err(|_| {
        AppError::new(ErrorCode::ValidationFailed, "id 格式不合法，应为 UUID")
            .with_details(serde_json::json!({ "field": "id", "value": raw }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_time_ordered() {
        let ids: Vec<Uuid> = (0..200).map(|_| new_id()).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(ids, sorted, "UUIDv7 按时间生成，字典序应与生成序一致");
        assert_eq!(ids[0].get_version_num(), 7);
    }

    #[test]
    fn parse_rejects_garbage() {
        assert!(parse_id("not-a-uuid").is_err());
        assert_eq!(
            parse_id(&new_id().to_string()).unwrap().get_version_num(),
            7
        );
    }
}

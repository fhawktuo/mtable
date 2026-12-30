//! sqlx 错误 → 应用错误。对外只给错误码 + 可读信息，不带内部细节（技术方案 §5）。

use mt_core::error::{AppError, ErrorCode};
use sqlx::Error;

/// sqlx 错误 → 应用错误。按 PG 的 SQLSTATE 细分，其余一律 `DATABASE_UNAVAILABLE`。
pub fn db_error(e: Error) -> AppError {
    if let Error::Database(ref d) = e {
        match d.code().as_deref() {
            // 23505 unique_violation
            Some("23505") => {
                let constraint = d.constraint().unwrap_or_default().to_string();
                let field_id = constraint
                    .strip_prefix("ix_field_unique_")
                    .and_then(|raw| uuid::Uuid::parse_str(raw).ok());
                if let Some(field_id) = field_id {
                    return AppError::new(ErrorCode::DuplicateValue, "值重复：字段要求唯一")
                        .with_details(serde_json::json!({ "fieldId": field_id }));
                }
                // 一些路径（如邀请注册）直接依赖这个通用映射，再由 API 层转成领域错误。
                // 索引名不进对外的 details；挂在 source 上，让调用方按约束名判断
                // （如 worker 用 record_source_event_unique 认出来源事件重复，见 is_unique_constraint）。
                return AppError::new(ErrorCode::DuplicateValue, "值重复").with_source(e);
            }
            // 23503 foreign_key_violation
            Some("23503") => {
                return AppError::new(ErrorCode::LinkOrphanValues, "关联的目标记录不存在");
            }
            // 40P01 deadlock_detected：两个并发事务互相等锁，PG 回滚其中一个——不是数据错，重发即可
            Some("40P01") => {
                return AppError::new(ErrorCode::DatabaseUnavailable, "数据库检测到死锁，请重试")
                    .with_source(e)
                    .retryable();
            }
            // 55P01 admin_shutdown / 57P01 连接被管理命令终止：实例在重启或被运维打断，稍后再来
            Some("55P01") | Some("57P01") => {
                return AppError::new(
                    ErrorCode::DatabaseUnavailable,
                    "数据库正在重启或被维护，请稍后重试",
                )
                .with_source(e)
                .retryable();
            }
            _ => {}
        }
    }
    if matches!(e, Error::PoolTimedOut | Error::Io(_) | Error::Protocol(_)) {
        return AppError::new(ErrorCode::DatabaseUnavailable, "数据库暂时不可用")
            .with_source(e)
            .retryable();
    }
    AppError::new(ErrorCode::DatabaseUnavailable, "数据库查询失败").with_source(e)
}

/// 重名类写入：撞唯一索引（23505）→ `DUPLICATE_VALUE`，并说明是哪个字段；其它错误照常翻译。
///
/// 重名不靠「先查再插」判断——并发下会漏，唯一索引才是底。
pub fn duplicate<T>(field: &str, message: &str, r: Result<T, Error>) -> Result<T, AppError> {
    match r {
        Ok(v) => Ok(v),
        Err(e) => match unique_violation(&e) {
            true => Err(AppError::new(ErrorCode::DuplicateValue, message)
                .with_details(serde_json::json!({ "field": field }))),
            false => Err(db_error(e)),
        },
    }
}

/// 是唯一索引冲突（23505）。索引名是内部细节，不放进应用错误。
fn unique_violation(e: &Error) -> bool {
    e.as_database_error()
        .is_some_and(|d| d.code().as_deref() == Some("23505"))
}

/// 应用错误是撞哪条唯一索引来的（23505 的约束名）；不是唯一索引冲突就是 None。
/// 只有经 `db_error` 通用映射的错误才带得上约束名——字段唯一（ix_field_unique_*）和 `duplicate()`
/// 已翻译成领域错误，不带。
pub fn unique_constraint(e: &AppError) -> Option<String> {
    let source = std::error::Error::source(e)?;
    source
        .downcast_ref::<Error>()?
        .as_database_error()?
        .constraint()
        .map(str::to_owned)
}

/// 是不是撞了指定名字的唯一索引。调用方用它区分「同一个来源事件重复落库」和别的重名。
pub fn is_unique_constraint(e: &AppError, constraint: &str) -> bool {
    unique_constraint(e).is_some_and(|c| c == constraint)
}

/// 资源不存在或已删除。调用方不必先区分「不存在」和「在回收站」。
pub fn not_found(what: &str) -> AppError {
    AppError::new(ErrorCode::ResourceNotFound, format!("{what}不存在或已删除"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;
    use std::fmt;

    /// 一条假的 PG 错误：sqlx 真实的 PgDatabaseError 在 crate 外构造不出来。
    #[derive(Debug)]
    struct FakeDb {
        code: &'static str,
        constraint: Option<&'static str>,
    }

    impl fmt::Display for FakeDb {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "fake pg error {}", self.code)
        }
    }

    impl std::error::Error for FakeDb {}

    impl sqlx::error::DatabaseError for FakeDb {
        fn message(&self) -> &str {
            "duplicate key value violates unique constraint"
        }
        fn code(&self) -> Option<Cow<'_, str>> {
            Some(Cow::Borrowed(self.code))
        }
        fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
            self
        }
        fn as_error_mut(&mut self) -> &mut (dyn std::error::Error + Send + Sync + 'static) {
            self
        }
        fn into_error(self: Box<Self>) -> Box<dyn std::error::Error + Send + Sync + 'static> {
            self
        }
        fn kind(&self) -> sqlx::error::ErrorKind {
            sqlx::error::ErrorKind::UniqueViolation
        }
        fn constraint(&self) -> Option<&str> {
            self.constraint
        }
    }

    fn db_err(code: &'static str, constraint: Option<&'static str>) -> AppError {
        db_error(Error::Database(Box::new(FakeDb { code, constraint })))
    }

    /// review-v2 LOW-7：死锁（40P01）与连接被管理命令终止（55P01 / 57P01）是瞬态的，映射成
    /// 可重试的 `DATABASE_UNAVAILABLE`（503），不再是 500 的 INTERNAL_ERROR。
    #[test]
    fn deadlock_and_shutdown_are_retryable_unavailable() {
        for code in ["40P01", "55P01", "57P01"] {
            let e = db_err(code, None);
            assert_eq!(e.code, ErrorCode::DatabaseUnavailable, "{code}");
            assert!(e.retryable, "{code} 应标记为可重试");
            assert_eq!(e.code.http_status(), 503, "{code}");
        }
        // 对照：别的 SQLSTATE 仍是不可重试的通用失败
        let other = db_err("22P02", None);
        assert_eq!(other.code, ErrorCode::DatabaseUnavailable);
        assert!(!other.retryable);
    }

    /// T3 / review F5：只有 record_source_event_unique 才算来源事件重复；别的唯一索引
    /// （收件主键、邀请等）、字段唯一、外键冲突都不算。
    #[test]
    fn t3_only_source_event_unique_constraint_counts_as_source_duplicate() {
        let hit = db_err("23505", Some("record_source_event_unique"));
        assert_eq!(hit.code, ErrorCode::DuplicateValue);
        assert!(hit.details.is_none(), "约束名不进对外 details");
        assert!(is_unique_constraint(&hit, "record_source_event_unique"));
        assert!(!is_unique_constraint(&hit, "hook_receipt_pkey"));

        let other = db_err("23505", Some("hook_receipt_pkey"));
        assert_eq!(other.code, ErrorCode::DuplicateValue);
        assert!(!is_unique_constraint(&other, "record_source_event_unique"));

        let unnamed = db_err("23505", None);
        assert!(!is_unique_constraint(
            &unnamed,
            "record_source_event_unique"
        ));

        let field = db_err(
            "23505",
            Some("ix_field_unique_00000000-0000-0000-0000-000000000000"),
        );
        assert_eq!(field.code, ErrorCode::DuplicateValue);
        assert_eq!(
            field.details.as_ref().and_then(|d| d.get("fieldId")),
            Some(&serde_json::json!("00000000-0000-0000-0000-000000000000"))
        );
        assert!(!is_unique_constraint(&field, "record_source_event_unique"));

        let fk = db_err("23503", Some("record_table_id_fkey"));
        assert_eq!(fk.code, ErrorCode::LinkOrphanValues);
        assert!(!is_unique_constraint(&fk, "record_source_event_unique"));

        let plain = AppError::new(ErrorCode::DuplicateValue, "值重复");
        assert!(!is_unique_constraint(&plain, "record_source_event_unique"));
    }
}

//! A3：视图角色限制、复制继承与公开表单撤销。跑真 PostgreSQL。

mod common;

use common::*;
use mt_core::error::ErrorCode;
use mt_core::meta::View;
use mt_core::role::Role;
use mt_db::views;
use serde_json::json;

#[tokio::test]
async fn a3_restricting_view_revokes_form_share_and_duplicate_keeps_roles() {
    let (pools, actor) = run!();
    let table = task_table(&pools, actor).await;
    let form: View = views::create_view(
        &pools.meta,
        table.id,
        actor.user_id,
        input(json!({ "type": "form", "name": "报名" })),
    )
    .await
    .unwrap();

    let token = views::share(&pools.meta, form.id).await.unwrap();
    assert!(!token.is_empty());
    let blocked = views::set_view_visibility(&pools.meta, form.id, Some(vec![Role::Editor]), false)
        .await
        .unwrap_err();
    assert_eq!(blocked.code, ErrorCode::ViewSharesActive);
    assert_eq!(blocked.details.as_ref().unwrap()["formShare"], true);

    let restricted =
        views::set_view_visibility(&pools.meta, form.id, Some(vec![Role::Editor]), true)
            .await
            .unwrap();
    assert_eq!(restricted.visible_roles, Some(vec![Role::Editor]));
    assert!(restricted.share_token.is_none());
    assert_eq!(
        views::share(&pools.meta, form.id).await.unwrap_err().code,
        ErrorCode::ValidationFailed
    );

    let copy = views::duplicate_view_scoped(
        &pools.meta,
        form.id,
        actor.user_id,
        input(json!({ "name": "报名副本", "parts": [] })),
        None,
    )
    .await
    .unwrap();
    assert_eq!(copy.visible_roles, Some(vec![Role::Editor]));
    assert!(copy.share_token.is_none());

    let cleared = views::set_view_visibility(&pools.meta, form.id, None, false)
        .await
        .unwrap();
    assert!(cleared.visible_roles.is_none());
}

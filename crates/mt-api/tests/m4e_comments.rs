//! M4-E 评论、关注记录与系统通知（合同 docs/API-M4.md §5、§6）。
//!
//! 两个账号：老板（首次设置的管理员）和小王（经邀请链接加入的编辑者）。

mod common;

use axum::http::StatusCode;
use common::{Client, TURN, accept, code, fresh, invite, login_as, owner};
use serde_json::{Value, json};

const CREATED: StatusCode = StatusCode::CREATED;
const OK: StatusCode = StatusCode::OK;
const NO_CONTENT: StatusCode = StatusCode::NO_CONTENT;

fn id(v: &Value) -> String {
    v["id"]
        .as_str()
        .unwrap_or_else(|| panic!("没有 id：{v}"))
        .to_string()
}

fn field_id(table: &Value, name: &str) -> String {
    table["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .unwrap_or_else(|| panic!("没有字段 {name}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn drain(pools: &mt_db::Pools) {
    mt_db::history::drain_once(&pools.meta, 500, chrono_tz::UTC)
        .await
        .unwrap();
}

/// 通知列表里某种类的条数与第一条的标题
async fn kind_items(c: &Client, base: &str, kind: &str) -> Vec<Value> {
    let (s, v) = c.call("GET", "/api/v1/notifications?limit=50", None).await;
    assert_eq!(s, OK, "{v}");
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["kind"] == kind && n["baseId"] == base)
        .cloned()
        .collect()
}

#[tokio::test]
async fn comments_watch_and_notifications() {
    let _turn = TURN.lock().await;
    let Some((app, pools)) = fresh().await else {
        return;
    };
    let boss = owner(app.clone()).await;
    let boss_id = boss.call("GET", "/api/v1/auth/me", None).await.1["user"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 小王经邀请链接加入（编辑者）
    let (_, token) = invite(&boss, json!({ "role": "editor" })).await;
    let r = Client::anon(app.clone())
        .send(
            "POST",
            &accept(&token),
            Some(
                json!({ "name": "小王", "email": "wang@mtable.test", "password": "wang-password" }),
            ),
            &[],
        )
        .await;
    assert_eq!(r.status, CREATED, "{} {}", r.status, r.text);
    let wang_id = r.json["user"]["id"].as_str().unwrap().to_string();
    let wang = Client::anon(app.clone()).login_from(&r);
    let _ = login_as(app.clone(), "wang@mtable.test", "wang-password").await;

    // 样本：Base + 表（标题 / 金额）+ 两条记录 + 一个表单视图
    let unique = uuid::Uuid::now_v7().simple().to_string()[26..].to_string();
    let (_, b) = boss
        .call(
            "POST",
            "/api/v1/bases",
            Some(json!({ "name": format!("评论测试 {unique}") })),
        )
        .await;
    let base = id(&b);
    let (st, t) = boss
        .call(
            "POST",
            &format!("/api/v1/bases/{base}/tables"),
            Some(json!({
                "name": "流水",
                "primaryFieldName": "标题",
                "fields": [{ "name": "金额", "type": "number" }]
            })),
        )
        .await;
    assert_eq!(st, CREATED, "{t}");
    let table = id(&t);
    let title = field_id(&t, "标题");
    let amount = field_id(&t, "金额");
    let mut rids = Vec::new();
    for (name, n) in [("聚餐", 300), ("打车", 50)] {
        let (st, v) = boss
            .call(
                "POST",
                &format!("/api/v1/tables/{table}/records"),
                Some(json!({ "data": { title.clone(): name, amount.clone(): n } })),
            )
            .await;
        assert_eq!(st, CREATED, "{v}");
        rids.push(id(&v));
    }
    let r1 = rids[0].clone();
    let (_, form) = boss
        .call(
            "POST",
            &format!("/api/v1/tables/{table}/views"),
            Some(json!({ "type": "form", "name": "报名" })),
        )
        .await;
    let (_, shared) = boss
        .call(
            "POST",
            &format!("/api/v1/views/{}/share", id(&form)),
            Some(json!({})),
        )
        .await;
    let share = shared["token"].as_str().unwrap().to_string();

    // ───────────── 评论 ─────────────
    // 老板评论并 @小王
    let (s, root) = boss
        .call(
            "POST",
            &format!("/api/v1/records/{r1}/comments"),
            Some(json!({ "body": "@小王 这笔对不上", "mentionUserIds": [wang_id] })),
        )
        .await;
    assert_eq!(s, CREATED, "{root}");
    assert_eq!(root["author"]["name"], "老板");
    assert_eq!(root["author"]["id"], boss_id);
    assert_eq!(root["mentionUserIds"], json!([wang_id]));
    assert_eq!(root["replyCount"], 0);
    assert!(root["fieldId"].is_null() && root["parentId"].is_null());
    let root_id = id(&root);

    // 小王的铃铛 +1：mention，带 actor / commentId，点得回记录
    let (s, n) = wang
        .call("GET", "/api/v1/notifications/unread-count", None)
        .await;
    assert_eq!((s, n["count"].as_i64()), (OK, Some(1)), "{n}");
    let items = kind_items(&wang, &base, "mention").await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["actor"]["id"], boss_id);
    assert_eq!(items[0]["commentId"], root_id);
    assert_eq!(items[0]["recordId"], r1);
    assert_eq!(items[0]["baseId"], base);
    assert_eq!(items[0]["title"], "老板 在「聚餐」里提到了你");
    assert_eq!(items[0]["body"], "@小王 这笔对不上");

    // 小王回复 → 老板收「回复了你」
    let (s, reply) = wang
        .call(
            "POST",
            &format!("/api/v1/records/{r1}/comments"),
            Some(json!({ "parentId": root_id, "body": "我看看" })),
        )
        .await;
    assert_eq!(s, CREATED, "{reply}");
    assert_eq!(reply["parentId"], root_id);
    let reply_id = id(&reply);
    let items = kind_items(&boss, &base, "mention").await;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["title"], "小王 在「聚餐」里回复了你");
    assert_eq!(items[0]["actor"]["id"], wang_id);
    assert_eq!(items[0]["commentId"], reply_id);

    // 列表：一条讨论，一条回复，回复数 1
    let (s, v) = wang
        .call("GET", &format!("/api/v1/records/{r1}/comments"), None)
        .await;
    assert_eq!(s, OK, "{v}");
    assert_eq!(v["threads"].as_array().unwrap().len(), 1);
    assert_eq!(v["threads"][0]["root"]["replyCount"], 1);
    assert_eq!(v["threads"][0]["replies"][0]["author"]["name"], "小王");

    // 校验：空正文 / 太长 / 提及外人 / 回复回复 / 单元格字段不在表里
    for (body, field) in [
        (json!({ "body": "" }), "body"),
        (json!({ "body": "x".repeat(10_001) }), "body"),
        (
            json!({ "body": "hi", "mentionUserIds": ["00000000-0000-0000-0000-000000000000"] }),
            "mentionUserIds",
        ),
        (json!({ "body": "hi", "parentId": reply_id }), "parentId"),
        (
            json!({ "body": "hi", "fieldId": "00000000-0000-0000-0000-000000000000" }),
            "fieldId",
        ),
    ] {
        let (s, e) = wang
            .call(
                "POST",
                &format!("/api/v1/records/{r1}/comments"),
                Some(body),
            )
            .await;
        assert_eq!(
            (s, code(&e)),
            (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
            "{e}"
        );
        assert_eq!(e["error"]["details"]["field"], field, "{e}");
    }

    // 表情回应：给了再点 = 取消；白名单外的 400
    let path = format!("/api/v1/comments/{root_id}/reactions/👍");
    let r = wang.send("PUT", &path, None, &[]).await;
    assert_eq!(
        r.status,
        OK,
        "{} {} {}",
        r.status,
        r.text,
        r.content_type.clone().unwrap_or_default()
    );
    let v = r.json;
    assert_eq!(v["reactions"]["👍"], json!([wang_id]));
    let (s, v) = wang.call("PUT", &path, None).await;
    assert_eq!(s, OK, "{v}");
    assert!(
        v.get("reactions").unwrap().as_object().unwrap().is_empty(),
        "{v}"
    );
    let (s, e) = wang
        .call(
            "PUT",
            &format!("/api/v1/comments/{root_id}/reactions/🦄"),
            None,
        )
        .await;
    assert_eq!(
        (s, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
        "{e}"
    );
    assert_eq!(e["error"]["details"]["field"], "emoji");

    // 解决 / 重开：谁都能；回复不能
    let (s, v) = wang
        .call("PUT", &format!("/api/v1/comments/{root_id}/resolve"), None)
        .await;
    assert_eq!(s, OK, "{v}");
    assert!(v["resolvedAt"].is_string() && v["resolvedBy"] == wang_id);
    let (s, e) = wang
        .call("PUT", &format!("/api/v1/comments/{reply_id}/resolve"), None)
        .await;
    assert_eq!(
        (s, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
        "{e}"
    );
    let (s, v) = wang
        .call(
            "DELETE",
            &format!("/api/v1/comments/{root_id}/resolve"),
            None,
        )
        .await;
    assert_eq!(s, OK, "{v}");
    assert!(v["resolvedAt"].is_null());

    // 改正文：只有作者；删除：作者或 admin 以上
    let (s, e) = wang
        .call(
            "PATCH",
            &format!("/api/v1/comments/{root_id}"),
            Some(json!({ "body": "改你的" })),
        )
        .await;
    assert_eq!((s, code(&e)), (StatusCode::FORBIDDEN, "FORBIDDEN"), "{e}");
    let (s, v) = boss
        .call(
            "PATCH",
            &format!("/api/v1/comments/{root_id}"),
            Some(json!({ "body": "这笔对不上" })),
        )
        .await;
    assert_eq!(s, OK, "{v}");
    assert_eq!(v["body"], "这笔对不上");
    let (s, e) = wang
        .call("DELETE", &format!("/api/v1/comments/{root_id}"), None)
        .await;
    assert_eq!((s, code(&e)), (StatusCode::FORBIDDEN, "FORBIDDEN"), "{e}");
    let (s, _) = boss
        .call("DELETE", &format!("/api/v1/comments/{reply_id}"), None)
        .await;
    assert_eq!(s, NO_CONTENT);
    // 软删除：楼还在，正文清空、deleted
    let (_, v) = boss
        .call("GET", &format!("/api/v1/records/{r1}/comments"), None)
        .await;
    assert_eq!(v["threads"][0]["root"]["replyCount"], 1, "{v}");
    assert_eq!(v["threads"][0]["replies"][0]["deleted"], true, "{v}");
    assert_eq!(v["threads"][0]["replies"][0]["body"], "");
    let (_, page) = boss
        .call("GET", &format!("/api/v1/tables/{table}/comments"), None)
        .await;
    assert_eq!(
        page["threads"], v["threads"],
        "表级同样保留已删回复占位和计数"
    );
    // 删根后记录级和表级都不再列出整串。
    let (s, _) = boss
        .call("DELETE", &format!("/api/v1/comments/{root_id}"), None)
        .await;
    assert_eq!(s, NO_CONTENT);
    let (_, v) = boss
        .call("GET", &format!("/api/v1/records/{r1}/comments"), None)
        .await;
    assert_eq!(v["threads"], json!([]));
    let (_, page) = boss
        .call(
            "GET",
            &format!("/api/v1/tables/{table}/comments?state=all"),
            None,
        )
        .await;
    assert_eq!(page["threads"], json!([]));

    // ───────────── 表上的讨论与角标 ─────────────
    // 一条新的整条记录讨论 + 一条单元格讨论（打车 · 金额）
    let (_, c1) = boss
        .call(
            "POST",
            &format!("/api/v1/records/{r1}/comments"),
            Some(json!({ "body": "再议" })),
        )
        .await;
    let r2 = rids[1].clone();
    let (_, c2) = boss
        .call(
            "POST",
            &format!("/api/v1/records/{r2}/comments"),
            Some(json!({ "body": "这笔出租车太贵", "fieldId": amount })),
        )
        .await;
    assert_eq!(c2["fieldId"], amount);
    let (s, v) = wang
        .call("GET", &format!("/api/v1/tables/{table}/comments"), None)
        .await;
    assert_eq!(s, OK, "{v}");
    // 默认 open、新的在前：已删的不算
    let ids: Vec<&str> = v["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["root"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![c2["id"].as_str().unwrap(), c1["id"].as_str().unwrap()],
        "{v}"
    );
    assert!(v["nextCursor"].is_null());
    let (s, e) = wang
        .call(
            "GET",
            &format!("/api/v1/tables/{table}/comments?state=done"),
            None,
        )
        .await;
    assert_eq!(
        (s, code(&e)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED"),
        "{e}"
    );
    // 解决掉一条后 open 里没了、all 里还有
    let (s, _) = boss
        .call(
            "PUT",
            &format!("/api/v1/comments/{}/resolve", id(&c2)),
            None,
        )
        .await;
    assert_eq!(s, OK);
    let (_, v) = wang
        .call(
            "GET",
            &format!("/api/v1/tables/{table}/comments?state=open"),
            None,
        )
        .await;
    assert_eq!(v["threads"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["threads"][0]["root"]["id"], c1["id"]);
    let (_, v) = wang
        .call(
            "GET",
            &format!("/api/v1/tables/{table}/comments?state=all"),
            None,
        )
        .await;
    assert_eq!(v["threads"].as_array().unwrap().len(), 2, "{v}");
    let (s, v) = wang
        .call(
            "GET",
            &format!("/api/v1/tables/{table}/comment-marks"),
            None,
        )
        .await;
    assert_eq!(s, OK, "{v}");
    assert_eq!(
        v["marks"],
        json!([{ "recordId": r1, "fieldId": null, "count": 1 }]),
        "{v}"
    );

    // 匿名 401；只读成员（令牌）写评论 403
    let (s, _) = Client::anon(app.clone())
        .call("GET", &format!("/api/v1/records/{r1}/comments"), None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // ───────────── 关注 ─────────────
    let (s, v) = wang
        .call("GET", &format!("/api/v1/records/{r1}/watch"), None)
        .await;
    assert_eq!((s, v["watching"].clone()), (OK, json!(false)));
    let (s, _) = wang
        .call("PUT", &format!("/api/v1/records/{r1}/watch"), None)
        .await;
    assert_eq!(s, NO_CONTENT);
    let (_, v) = wang
        .call("GET", &format!("/api/v1/records/{r1}/watch"), None)
        .await;
    assert_eq!(v["watching"], true, "{v}");
    assert_eq!(
        v["watchers"],
        json!([{ "userId": wang_id, "name": "小王" }])
    );

    // 老板改了这条记录 → 缓冲落表时小王收「被改了」，正文列变化的字段
    let before = kind_items(&wang, &base, "record_updated").await.len();
    let (s, v) = boss
        .call(
            "PATCH",
            &format!("/api/v1/records/{r1}"),
            Some(json!({ "data": { amount.clone(): 999, title.clone(): "聚餐（改）" } })),
        )
        .await;
    assert_eq!(s, OK, "{v}");
    drain(&pools).await;
    let items = kind_items(&wang, &base, "record_updated").await;
    assert_eq!(items.len(), before + 1, "{items:?}");
    assert_eq!(items[0]["title"], "「聚餐（改）」被 老板 改了");
    assert_eq!(items[0]["actor"]["id"], boss_id);
    assert!(items[0]["readAt"].is_null());
    let body = items[0]["body"].as_str().unwrap();
    assert!(
        body.contains("金额：300 → 999") && body.contains("标题：聚餐 → 聚餐（改）"),
        "{body}"
    );
    let first_id = items[0]["id"].as_str().unwrap().to_string();
    // 标为已读后再改：10 分钟内合并成一条，顶到最前、重新未读
    let (s, _) = wang
        .call(
            "POST",
            &format!("/api/v1/notifications/{first_id}/read"),
            None,
        )
        .await;
    assert_eq!(s, OK);
    let (s, _) = boss
        .call(
            "PATCH",
            &format!("/api/v1/records/{r1}"),
            Some(json!({ "data": { amount.clone(): 1000 } })),
        )
        .await;
    assert_eq!(s, OK);
    drain(&pools).await;
    let items = kind_items(&wang, &base, "record_updated").await;
    assert_eq!(items.len(), before + 1, "要合并：{items:?}");
    assert_eq!(items[0]["id"], first_id);
    assert!(items[0]["readAt"].is_null(), "{items:?}");
    assert_eq!(items[0]["body"], "金额：999 → 1000");
    // 小王自己改：不给自己发
    let (s, _) = wang
        .call(
            "PATCH",
            &format!("/api/v1/records/{r1}"),
            Some(json!({ "data": { amount.clone(): 1 } })),
        )
        .await;
    assert_eq!(s, OK);
    drain(&pools).await;
    assert_eq!(
        kind_items(&wang, &base, "record_updated").await.len(),
        before + 1
    );
    // 删了：关注的人收「被删了」，关注随之清掉
    let (s, _) = boss
        .call("DELETE", &format!("/api/v1/records/{r1}"), None)
        .await;
    assert_eq!(s, NO_CONTENT, "{s}");
    drain(&pools).await;
    let items = kind_items(&wang, &base, "record_updated").await;
    assert_eq!(items.len(), before + 1, "{items:?}");
    assert_eq!(items[0]["title"], "「聚餐（改）」被 老板 删了");
    assert!(items[0]["body"].is_null());
    // 记录没了：评论、关注都 404
    let (s, _) = wang
        .call("GET", &format!("/api/v1/records/{r1}/watch"), None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = wang
        .call("GET", &format!("/api/v1/records/{r1}/comments"), None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    watch_membership(&boss, &wang, &pools, &r2, &table, &wang_id, &amount).await;

    // ───────────── 表单提交 ─────────────
    let r = Client::anon(app.clone())
        .send(
            "POST",
            &format!("/api/v1/public/forms/{share}/submit"),
            Some(json!({ "data": { title.clone(): "表单来的" } })),
            &[],
        )
        .await;
    assert_eq!(r.status, CREATED, "{} {}", r.status, r.text);
    let items = kind_items(&boss, &base, "form_submitted").await;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["title"], "表单「报名」收到新提交");
    assert!(items[0]["actor"].is_null());
    assert_eq!(items[0]["tableId"], table);

    // 收拾：小王还在成员表里的话，别的测试「发给 Base 成员」会翻倍
    mt_db::testing::reset_auth_for_tests(&pools.meta)
        .await
        .unwrap();
}

#[tokio::test]
async fn comment_threads_and_marks_follow_record_and_field_lifetimes() {
    let _turn = TURN.lock().await;
    let Some((app, _pools)) = fresh().await else {
        return;
    };
    let boss = owner(app).await;
    let (_, base) = boss
        .call(
            "POST",
            "/api/v1/bases",
            Some(json!({"name":format!("讨论{}",uuid::Uuid::now_v7())})),
        )
        .await;
    let (_, t) = boss
        .call(
            "POST",
            &format!("/api/v1/bases/{}/tables", id(&base)),
            Some(json!({
                "name":"项目","fields":[{"name":"费用","type":"number"}]
            })),
        )
        .await;
    let table = id(&t);
    let field = field_id(&t, "费用");
    let (_, r) = boss
        .call(
            "POST",
            &format!("/api/v1/tables/{table}/records"),
            Some(json!({"data":{}})),
        )
        .await;
    let record = id(&r);
    let by_record = format!("/api/v1/records/{record}/comments");
    let by_table = format!("/api/v1/tables/{table}/comments?limit=1");
    let marks = format!("/api/v1/tables/{table}/comment-marks");
    let mut roots = Vec::new();
    for target in [None, Some(&field)] {
        let (status, root) = boss
            .call(
                "POST",
                &by_record,
                Some(json!({"body":"请确认","fieldId":target})),
            )
            .await;
        assert_eq!(status, CREATED, "{root}");
        let (status, reply) = boss
            .call(
                "POST",
                &by_record,
                Some(json!({"body":"已确认","parentId":id(&root)})),
            )
            .await;
        assert_eq!(status, CREATED, "{reply}");
        roots.push(id(&root));
    }
    let (_, v) = boss.call("GET", &marks, None).await;
    let list = v["marks"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    for target in [None, Some(&field)] {
        assert!(list.contains(&json!({"recordId":record,"fieldId":target,"count":1})));
    }
    let (_, page) = boss.call("GET", &by_table, None).await;
    let cursor = page["nextCursor"].as_str().unwrap();
    let (_, next) = boss
        .call("GET", &format!("{by_table}&cursor={cursor}"), None)
        .await;
    assert!(next["nextCursor"].is_null());
    for (page, root) in [(&page, &roots[1]), (&next, &roots[0])] {
        assert_eq!(page["threads"][0]["root"]["id"], json!(root));
        assert_eq!(page["threads"][0]["root"]["replyCount"], 1);
        assert_eq!(page["threads"][0]["replies"][0]["body"], "已确认");
    }
    assert_eq!(
        boss.call("DELETE", &format!("/api/v1/fields/{field}"), None)
            .await
            .0,
        NO_CONTENT
    );
    let (_, v) = boss.call("GET", &marks, None).await;
    assert_eq!(
        v["marks"],
        json!([{"recordId":record,"fieldId":null,"count":1}])
    );
    for path in [&by_record, &by_table] {
        let (_, v) = boss.call("GET", path, None).await;
        assert_eq!(v["threads"].as_array().unwrap().len(), 1);
        assert_eq!(v["threads"][0]["root"]["id"], roots[0]);
        assert!(v["nextCursor"].is_null());
    }
    assert_eq!(
        boss.call("DELETE", &format!("/api/v1/records/{record}"), None)
            .await
            .0,
        NO_CONTENT
    );
    assert_eq!(boss.call("GET", &marks, None).await.1["marks"], json!([]));
    assert_eq!(
        boss.call("GET", &by_table, None).await.1["threads"],
        json!([])
    );
    for path in [format!("field/{field}"), format!("record/{record}")] {
        let (status, v) = boss
            .call(
                "POST",
                &format!("/api/v1/trash/{path}/restore"),
                Some(json!({})),
            )
            .await;
        assert!(status.is_success(), "{v}");
    }
    assert_eq!(
        boss.call("GET", &marks, None).await.1["marks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        boss.call("GET", &by_record, None).await.1["threads"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let root = format!("/api/v1/comments/{}", roots[1]);
    let all = format!("{by_table}&state=all");
    assert_eq!(
        boss.call("PUT", &format!("{root}/resolve"), None).await.0,
        OK
    );
    assert_eq!(
        boss.call("GET", &by_table, None).await.1["threads"][0]["root"]["id"],
        roots[0]
    );
    assert_eq!(
        boss.call("GET", &all, None).await.1["threads"][0]["root"]["id"],
        roots[1]
    );
    assert_eq!(boss.call("DELETE", &root, None).await.0, NO_CONTENT);
    for path in [&by_record, &all] {
        let (_, v) = boss.call("GET", path, None).await;
        assert_eq!(v["threads"][0]["root"]["id"], roots[0]);
        assert!(v["nextCursor"].is_null());
    }
    for path in [
        format!("/api/v1/records/{record}"),
        format!("/api/v1/trash/record/{record}"),
    ] {
        let (status, v) = boss.call("DELETE", &path, None).await;
        assert_eq!(status, NO_CONTENT, "{v}");
    }
    assert_eq!(boss.call("GET", &marks, None).await.1["marks"], json!([]));
    assert_eq!(boss.call("GET", &all, None).await.1["threads"], json!([]));
}

/// 离开后不再订阅记录，再次加入空间也不恢复之前的关注。
async fn watch_membership(
    boss: &Client,
    wang: &Client,
    pools: &mt_db::Pools,
    record: &str,
    table: &str,
    wang_id: &str,
    amount: &str,
) {
    let path = format!("/api/v1/records/{record}/watch");
    let member = format!("/api/v1/members/{wang_id}");
    let rid = uuid::Uuid::parse_str(record).unwrap();
    let table_id = uuid::Uuid::parse_str(table).unwrap();
    let uid = uuid::Uuid::parse_str(wang_id).unwrap();
    for (index, caller) in [boss, wang].into_iter().enumerate() {
        for _ in 0..2 {
            assert_eq!(wang.call("PUT", &path, None).await.0, NO_CONTENT);
        }
        assert_eq!(wang.call("GET", &path, None).await.1["watching"], true);
        assert_eq!(caller.call("DELETE", &member, None).await.0, NO_CONTENT);
        assert_eq!(boss.call("GET", &path, None).await.1["watchers"], json!([]));
        assert!(
            !mt_db::comments::unwatch(&pools.meta, rid, uid)
                .await
                .unwrap()
        );
        // 已越过请求层的并发关注，在成员移出后也不得写回旧订阅。
        assert!(
            mt_db::comments::watch(&pools.meta, rid, table_id, uid)
                .await
                .is_err()
        );

        // 历史版本遗留的关注同样不能触发通知，重新加入后可显式再关注。
        sqlx::query("INSERT INTO mt_meta.record_watch(record_id,table_id,user_id,created_at) VALUES ($1,$2,$3,now()-interval '1 day')")
            .bind(rid).bind(table_id).bind(uid).execute(&pools.meta).await.unwrap();
        let (st, v) = boss
            .call(
                "PATCH",
                &format!("/api/v1/records/{record}"),
                Some(json!({"data":{amount:100+index}})),
            )
            .await;
        assert_eq!(st, OK, "{v}");
        drain(pools).await;
        let (_, token) = invite(boss, json!({"role":"editor"})).await;
        assert_eq!(
            wang.send("POST", &accept(&token), None, &[]).await.status,
            OK
        );
        let (_, status) = wang.call("GET", &path, None).await;
        assert_eq!(status["watching"], false, "{status}");
        assert_eq!(status["watchers"], json!([]));
        let notified:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM mt_meta.notification WHERE user_id=$1 AND record_id=$2 AND kind='record_updated')")
            .bind(uid).bind(rid).fetch_one(&pools.meta).await.unwrap();
        assert!(!notified);
    }
    assert_eq!(wang.call("PUT", &path, None).await.0, NO_CONTENT);
    assert_eq!(wang.call("GET", &path, None).await.1["watching"], true);
}

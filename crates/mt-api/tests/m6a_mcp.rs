//! M6-A：MCP 服务端与只绑一个 Base 的 key（合同 docs/API-M6.md §1）。
//!
//! 一段到底：key 的管理（只认会话、scopes、过期）、认证、协议方法、工具、
//! 越界与只读的拒绝、限流。测试库是共用的，所以用 [common::TURN] 串起来。

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use chrono::{SecondsFormat, Utc};
use common::*;
use mt_api::identity::McpThrottle;
use mt_api::{router, state::AppState};
use serde_json::{Value, json};

fn expires_in(days: i64) -> String {
    (Utc::now() + chrono::Duration::days(days)).to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// 带 MCP key 发一个 JSON-RPC 请求。
async fn rpc(app: &axum::Router, key: &str, body: Value) -> Reply {
    send_h(
        app,
        "POST",
        "/api/v1/mcp",
        &[("host", HOST), ("x-api-key", key)],
        Some("application/json"),
        body.to_string(),
    )
    .await
}

/// 一次工具调用（返回整个 JSON-RPC 应答）。
async fn tool(app: &axum::Router, key: &str, name: &str, args: Value) -> Value {
    let r = rpc(
        app,
        key,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
               "params":{"name":name,"arguments":args}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    r.json
}

/// 工具成功的 structuredContent。
fn ok_of(v: &Value) -> &Value {
    assert_eq!(v["result"]["isError"], false, "工具失败：{v}");
    &v["result"]["structuredContent"]
}

fn field_id(schema: &Value, name: &str) -> String {
    schema["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .unwrap_or_else(|| panic!("缺少字段 {name}：{schema}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn optimized_tools(
    app: &axum::Router,
    owner: &Client,
    key: &str,
    read_key: &str,
    table: &Value,
) {
    let meta = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientCapabilities":{}, "io.modelcontextprotocol/clientInfo":{"name":"test","version":"1"}});
    let body = json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":meta}});
    let r = send_h(
        app,
        "POST",
        "/api/v1/mcp",
        &[
            ("host", HOST),
            ("x-api-key", key),
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "server/discover"),
        ],
        Some("application/json"),
        body.to_string(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json["result"]["resultType"], "complete");
    assert_eq!(r.json["result"]["supportedVersions"][0], "2026-07-28");
    let bad = send_h(
        app,
        "POST",
        "/api/v1/mcp",
        &[
            ("host", HOST),
            ("x-api-key", key),
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "tools/call"),
            ("mcp-name", "deleteRecords"),
        ],
        Some("application/json"),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"queryRecords","arguments":{"table":"流水"},"_meta":meta}})
        .to_string(),
    )
    .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(bad.json["error"]["code"], -32020);
    let origin = send_h(
        app,
        "POST",
        "/api/v1/mcp",
        &[
            ("host", HOST),
            ("x-api-key", key),
            ("origin", "https://evil.example"),
        ],
        Some("application/json"),
        json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string(),
    )
    .await;
    assert_eq!(origin.status, StatusCode::FORBIDDEN);
    let list = rpc(
        app,
        read_key,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    )
    .await;
    assert_eq!(list.json["result"]["tools"].as_array().unwrap().len(), 8);
    for args in [
        json!({"table":"流水","filter":{"field":"金额"}}),
        json!({"table":"流水","filer":[]}),
    ] {
        let bad = tool(app, key, "queryRecords", args).await;
        assert_eq!(bad["result"]["isError"], true);
        assert_eq!(
            bad["result"]["structuredContent"]["details"]["reason"],
            "bad_arguments"
        );
    }
    let view_id = table["views"][0]["id"].as_str().unwrap();
    let amount = table["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "金额")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let (status, _) = owner
        .call(
            "PATCH",
            &format!("/api/v1/views/{view_id}"),
            Some(json!({"config":{
        "filter":{"conj":"and","children":[{"fieldId":amount,"op":"gte","value":20}]}}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let count = tool(
        app,
        key,
        "countRecords",
        json!({"table":"流水","view":view_id}),
    )
    .await;
    assert_eq!(ok_of(&count)["count"], 1);
    let count = tool(
        app,
        key,
        "countRecords",
        json!({"table":"流水","view":view_id,
        "filter":[{"field":"金额","op":"lt","value":20}]}),
    )
    .await;
    assert_eq!(ok_of(&count)["count"], 0);
    let result = tool(
        app,
        key,
        "queryRecords",
        json!({"table":"流水","view":view_id,"fields":["状态"],"valueFormat":"names"}),
    )
    .await;
    assert_eq!(
        ok_of(&result)["records"][0]["fields"],
        json!({"状态":"待办"})
    );
    let id = ok_of(&result)["records"][0]["id"].as_str().unwrap();
    let result = tool(
        app,
        key,
        "getRecord",
        json!({"table":"流水","recordId":id,"fields":["状态"],"valueFormat":"names"}),
    )
    .await;
    assert_eq!(ok_of(&result)["record"]["fields"], json!({"状态":"待办"}));
    let (status, _) = owner
        .call(
            "PATCH",
            &format!("/api/v1/views/{view_id}"),
            Some(json!({"config":{"filter":null}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let created = tool(
        app,
        key,
        "createTable",
        json!({"name":"分页测试","fields":[{"name":"正文","type":"longText"}]}),
    )
    .await;
    ok_of(&created);
    for batch in 0..2 {
        let rows: Vec<Value> = (0..30)
            .map(|i| json!({"标题":format!("{}", batch * 30 + i), "正文":"x".repeat(19_000)}))
            .collect();
        let result = tool(
            app,
            key,
            "createRecords",
            json!({"table":"分页测试","records":rows}),
        )
        .await;
        assert_eq!(ok_of(&result)["created"].as_array().unwrap().len(), 30);
    }
    let first = tool(
        app,
        key,
        "queryRecords",
        json!({"table":"分页测试","limit":60}),
    )
    .await;
    let first = ok_of(&first);
    assert_eq!(first["truncated"], true);
    let cursor = first["page"]["nextCursor"].as_str().unwrap();
    let second = tool(
        app,
        key,
        "queryRecords",
        json!({"table":"分页测试","limit":60,"cursor":cursor}),
    )
    .await;
    let second = ok_of(&second);
    let ids: std::collections::HashSet<_> = first["records"]
        .as_array()
        .unwrap()
        .iter()
        .chain(second["records"].as_array().unwrap())
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 60);
    assert!(second["page"]["nextCursor"].is_null());
}

async fn schema_tools(app: &axum::Router, key: &str, read_key: &str, other_table: &str) {
    let created = tool(
        app,
        key,
        "createTable",
        json!({
            "name": "账户", "description": "客户账户",
            "primaryFieldName": "户名",
            "fields": [{"name":"额度", "type":"number", "options":{"precision":2}}]
        }),
    )
    .await;
    let schema = ok_of(&created);
    let table_id = schema["table"]["id"].as_str().unwrap().to_string();
    let amount = field_id(schema, "额度");
    assert_eq!(schema["views"].as_array().unwrap().len(), 1);

    let renamed = tool(
        app,
        key,
        "updateTable",
        json!({
            "table": table_id, "changes": {"name":"客户", "description":null}
        }),
    )
    .await;
    assert_eq!(ok_of(&renamed)["table"]["name"], "客户");
    assert!(ok_of(&renamed)["table"]["description"].is_null());

    let field = tool(
        app,
        key,
        "createField",
        json!({
            "table":"客户", "field":{"name":"备注", "type":"longText"}
        }),
    )
    .await;
    let field_id = ok_of(&field)["field"]["id"].as_str().unwrap().to_string();
    let changed = tool(
        app,
        key,
        "updateField",
        json!({
            "table":table_id, "field":field_id,
            "changes":{"name":"说明", "description":"客户说明", "isRequired":true}
        }),
    )
    .await;
    assert_eq!(ok_of(&changed)["field"]["name"], "说明");
    assert_eq!(ok_of(&changed)["field"]["isRequired"], true);

    let link = tool(
        app,
        key,
        "createField",
        json!({
            "table":"流水", "field":{"name":"客户", "type":"link",
            "options":{"tableId":table_id, "bidirectional":false}}
        }),
    )
    .await;
    let link_id = ok_of(&link)["field"]["id"].as_str().unwrap().to_string();
    let rollup = tool(
        app,
        key,
        "createField",
        json!({
            "table":"流水", "field":{"name":"客户额度", "type":"rollup",
            "options":{"linkFieldId":link_id, "targetFieldId":amount, "agg":"sum"}}
        }),
    )
    .await;
    ok_of(&rollup);
    let schema = tool(app, key, "getTableSchema", json!({"table":"流水"})).await;
    let fields = ok_of(&schema)["fields"].as_array().unwrap();
    assert!(
        fields
            .iter()
            .any(|f| f["name"] == "客户" && f["options"]["tableId"] == table_id)
    );
    assert!(
        fields
            .iter()
            .any(|f| f["name"] == "客户额度" && f["options"]["targetFieldId"] == amount)
    );

    let account = tool(
        app,
        key,
        "createRecords",
        json!({
            "table":"客户", "records":[{"户名":"甲", "额度":42, "说明":"测试"}]
        }),
    )
    .await;
    let account_id = ok_of(&account)["created"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let batch = tool(
        app,
        key,
        "createRecords",
        json!({
            "table":"流水", "records":[
                {"标题":"级联测试", "客户":[account_id]},
                {"不存在":"错误"}
            ]
        }),
    )
    .await;
    assert_eq!(ok_of(&batch)["created"].as_array().unwrap().len(), 1);
    assert_eq!(ok_of(&batch)["errors"][0]["reason"], "field_unknown");
    let id = ok_of(&batch)["created"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let record = tool(
        app,
        key,
        "getRecord",
        json!({"table":"流水", "recordId":id}),
    )
    .await;
    assert_eq!(ok_of(&record)["record"]["fields"]["客户额度"], 42.0);
    let query = tool(
        app,
        key,
        "queryRecords",
        json!({"table":"流水", "fields":["客户额度"]}),
    )
    .await;
    assert!(
        ok_of(&query)["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["fields"]["客户额度"] == 42.0)
    );
    let aggregate = tool(
        app,
        key,
        "aggregate",
        json!({
            "table":"流水", "aggregates":[{"field":"客户额度", "fn":"sum"}]
        }),
    )
    .await;
    assert_eq!(
        ok_of(&aggregate)["groups"][0]["values"]["客户额度#sum"],
        42.0
    );

    let batch = tool(app, key, "updateRecords", json!({
        "table":"流水", "records":[{"id":id, "fields":{"金额":7}}, {"id":id, "fields":{"不存在":1}}]
    })).await;
    assert_eq!(ok_of(&batch)["updated"].as_array().unwrap().len(), 1);
    assert_eq!(ok_of(&batch)["errors"][0]["reason"], "field_unknown");
    let readonly = tool(
        app,
        key,
        "updateRecords",
        json!({
            "table":"流水", "records":[{"id":id, "fields":{"客户额度":1}}]
        }),
    )
    .await;
    assert_eq!(
        readonly["result"]["structuredContent"]["details"]["errors"][0]["reason"],
        "readonly_field"
    );

    for (name, args) in [
        ("createTable", json!({"name":"拒绝"})),
        (
            "updateTable",
            json!({"table":"流水", "changes":{"name":"拒绝"}}),
        ),
        (
            "createField",
            json!({"table":"流水", "field":{"name":"拒绝", "type":"number"}}),
        ),
        (
            "updateField",
            json!({"table":"流水", "field":"金额", "changes":{"name":"拒绝"}}),
        ),
    ] {
        let denied = tool(app, read_key, name, args).await;
        assert_eq!(
            denied["result"]["structuredContent"]["code"], "FORBIDDEN",
            "{name}: {denied}"
        );
    }
    for (name, args) in [
        (
            "updateTable",
            json!({"table":other_table, "changes":{"name":"拒绝"}}),
        ),
        (
            "createField",
            json!({"table":other_table, "field":{"name":"拒绝", "type":"number"}}),
        ),
        (
            "updateField",
            json!({"table":other_table, "field":"名字", "changes":{"name":"拒绝"}}),
        ),
    ] {
        let denied = tool(app, key, name, args).await;
        assert_eq!(
            denied["result"]["structuredContent"]["code"], "MCP_BASE_MISMATCH",
            "{name}: {denied}"
        );
    }
    let cross_link = tool(app, key, "createField", json!({
        "table":"流水", "field":{"name":"外部", "type":"link", "options":{"tableId":other_table}}
    })).await;
    assert_eq!(cross_link["result"]["isError"], true);
    let type_change = tool(
        app,
        key,
        "updateField",
        json!({
            "table":"流水", "field":"金额", "changes":{"type":"singleLineText"}
        }),
    )
    .await;
    assert_eq!(type_change["result"]["isError"], true);
    let wrong_field = tool(
        app,
        key,
        "updateField",
        json!({
            "table":"流水", "field":amount, "changes":{"name":"拒绝"}
        }),
    )
    .await;
    assert_eq!(wrong_field["result"]["isError"], true);
}

async fn role_changes(app: &axum::Router, pools: &mt_db::Pools, base_id: &str) {
    let user = mt_db::testing::add_user_for_tests(
        &pools.meta,
        mt_db::testing::TestUser {
            email: "mcp-editor@mtable.test",
            name: "编辑者",
            password: Some(PASSWORD),
            role: Some("editor"),
        },
    )
    .await
    .unwrap();
    let client = Client::anon(app.clone());
    let login = client
        .send(
            "POST",
            "/api/v1/auth/login",
            Some(json!({"email":"mcp-editor@mtable.test", "password":PASSWORD})),
            &[],
        )
        .await;
    assert_eq!(login.status, StatusCode::OK, "{}", login.text);
    let editor = client.login_from(&login);
    let (status, key) = editor
        .call(
            "POST",
            &format!("/api/v1/bases/{base_id}/mcp-keys"),
            Some(json!({"name":"角色测试", "scopes":["read","write"], "expiresAt":expires_in(30)})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{key}");
    let token = key["token"].as_str().unwrap();
    mt_db::members::set_member_role(
        &pools.meta,
        mt_db::DEFAULT_WORKSPACE_ID,
        user,
        mt_core::role::Role::Viewer,
    )
    .await
    .unwrap();
    let denied = tool(app, token, "createTable", json!({"name":"拒绝"})).await;
    assert_eq!(denied["result"]["structuredContent"]["code"], "FORBIDDEN");
    let read = tool(app, token, "listTables", json!({})).await;
    ok_of(&read);
    mt_db::members::remove_member(&pools.meta, mt_db::DEFAULT_WORKSPACE_ID, user)
        .await
        .unwrap();
    let response = rpc(
        app,
        token,
        json!({"jsonrpc":"2.0", "id":1, "method":"ping"}),
    )
    .await;
    assert_eq!(
        (response.status, code(&response.json)),
        (StatusCode::UNAUTHORIZED, "MCP_KEY_INVALID")
    );
}

#[tokio::test]
async fn m6a_mcp() {
    let Some((_app, pools)) = server_anon().await else {
        return;
    };
    let _turn = TURN.lock().await;
    mt_db::testing::reset_auth_for_tests(&pools.meta)
        .await
        .unwrap();
    // 主体用宽松限流的 app；最后单独用一个上限 3 的 app 验 429
    let app = router(
        AppState::new(pools.clone()).mcp_throttle(Arc::new(McpThrottle::with_max(
            Duration::from_secs(60),
            600,
        ))),
    );
    let tight = router(
        AppState::new(pools.clone())
            .mcp_throttle(Arc::new(McpThrottle::with_max(Duration::from_secs(60), 3))),
    );
    let owner = owner(app.clone()).await;
    // 测试库是共用的，Base 名在空间内唯一：带个随机尾巴
    let tag = uuid::Uuid::now_v7().simple().to_string()[..8].to_string();

    // ── 一张 Base、一张表 ──
    let (s, base) = owner
        .call(
            "POST",
            "/api/v1/bases",
            Some(json!({"name": format!("记账-{tag}")})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{base}");
    let base_id = base["id"].as_str().unwrap().to_string();
    let (s, table) = owner
        .call(
            "POST",
            &format!("/api/v1/bases/{base_id}/tables"),
            Some(json!({
                "name": "流水",
                "primaryFieldName": "标题",
                "fields": [
                    {"name":"金额","type":"number","options":{"precision":2}},
                    {"name":"状态","type":"singleSelect","options":{"choices":[{"name":"待办"},{"name":"完成"}]}},
                    {"name":"已付","type":"checkbox"}
                ]
            })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{table}");
    let _table_id = table["id"].as_str().unwrap().to_string();

    // 另一个 Base（用来验越界）
    let (_, base2) = owner
        .call(
            "POST",
            "/api/v1/bases",
            Some(json!({"name": format!("别的-{tag}")})),
        )
        .await;
    let base2_id = base2["id"].as_str().unwrap().to_string();
    let (_, table2) = owner
        .call(
            "POST",
            &format!("/api/v1/bases/{base2_id}/tables"),
            Some(json!({"name":"外头的表","primaryFieldName":"名字"})),
        )
        .await;
    let table2_id = table2["id"].as_str().unwrap().to_string();

    // ── key 的管理 ──
    // scopes 只能是 [read] 或 [read, write]
    let (s, v) = owner
        .call(
            "POST",
            &format!("/api/v1/bases/{base_id}/mcp-keys"),
            Some(json!({"name":"坏范围","scopes":["admin"],"expiresAt":expires_in(30)})),
        )
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "VALIDATION_FAILED")
    );
    // 必须填过期时间，且不超过一年
    let (s, v) = owner
        .call(
            "POST",
            &format!("/api/v1/bases/{base_id}/mcp-keys"),
            Some(json!({"name":"没期限","scopes":["read"]})),
        )
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "TOKEN_EXPIRY_REQUIRED")
    );
    let (s, v) = owner
        .call(
            "POST",
            &format!("/api/v1/bases/{base_id}/mcp-keys"),
            Some(json!({"name":"太久了","scopes":["read"],"expiresAt":expires_in(400)})),
        )
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "TOKEN_EXPIRY_REQUIRED")
    );

    // 建一个读写 key
    let (s, created) = owner
        .call(
            "POST",
            &format!("/api/v1/bases/{base_id}/mcp-keys"),
            Some(json!({"name":"记账助手","scopes":["read","write"],"expiresAt":expires_in(30)})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{created}");
    let key = created["token"]
        .as_str()
        .expect("建的时候回明文")
        .to_string();
    assert!(key.starts_with("mtk_"), "前缀不对：{key}");
    assert_eq!(created["baseId"], json!(base_id));
    assert_eq!(created["createdBy"]["name"], json!("老板"));
    let key_id = created["id"].as_str().unwrap().to_string();

    // 列表里没有明文
    let (s, list) = owner
        .call("GET", &format!("/api/v1/bases/{base_id}/mcp-keys"), None)
        .await;
    assert_eq!(s, StatusCode::OK);
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert!(items[0].get("token").is_none(), "列表里不能有明文");
    assert_eq!(items[0]["scopes"], json!(["read", "write"]));

    // 个人令牌不能管 key（只认会话）
    let (s, tok) = owner
        .call(
            "POST",
            "/api/v1/auth/tokens",
            Some(json!({"name":"脚本","scopes":["read","write"],"expiresAt":expires_in(10)})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{tok}");
    let personal = tok["token"].as_str().unwrap().to_string();
    let r = send_h(
        &app,
        "GET",
        &format!("/api/v1/bases/{base_id}/mcp-keys"),
        &[
            ("host", HOST),
            ("authorization", &format!("Bearer {personal}")),
        ],
        None,
        String::new(),
    )
    .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::FORBIDDEN, "FORBIDDEN")
    );
    // 反过来：MCP key 调普通接口 = 没带凭据
    let r = send_h(
        &app,
        "GET",
        "/api/v1/bases",
        &[("host", HOST), ("authorization", &format!("Bearer {key}"))],
        None,
        String::new(),
    )
    .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::UNAUTHORIZED, "AUTHENTICATION_REQUIRED")
    );

    // ── 认证与传输 ──
    let r = send_h(
        &app,
        "POST",
        "/api/v1/mcp",
        &[("host", HOST), ("origin", ORIGIN)],
        Some("application/json"),
        "{}".into(),
    )
    .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::UNAUTHORIZED, "AUTHENTICATION_REQUIRED"),
        "没带 key 要和别的接口一样 401"
    );
    let r = rpc(
        &app,
        "mtk_nope",
        json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
    )
    .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::UNAUTHORIZED, "MCP_KEY_INVALID")
    );
    let r = send_h(
        &app,
        "GET",
        "/api/v1/mcp",
        &[("host", HOST), ("x-api-key", &key)],
        None,
        String::new(),
    )
    .await;
    assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(r.allow.as_deref(), Some("POST"));
    assert_eq!(r.json["error"]["code"], json!(-32000));

    // 坏 JSON / 不认识的方法
    let r = send_h(
        &app,
        "POST",
        "/api/v1/mcp",
        &[("host", HOST), ("x-api-key", &key)],
        Some("application/json"),
        "{oops".into(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json["error"]["code"], json!(-32700));
    let r = rpc(&app, &key, json!({"jsonrpc":"2.0","id":2,"method":"nope"})).await;
    assert_eq!(r.json["error"]["code"], json!(-32601));

    // initialize 回显版本
    let r = rpc(
        &app,
        &key,
        json!({"jsonrpc":"2.0","id":3,"method":"initialize",
                                   "params":{"protocolVersion":"2025-06-18"}}),
    )
    .await;
    assert_eq!(r.json["result"]["protocolVersion"], json!("2025-06-18"));
    assert_eq!(r.json["result"]["serverInfo"]["name"], json!("mtable"));
    // 通知不用响应体
    let r = rpc(
        &app,
        &key,
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let r = rpc(&app, &key, json!({"jsonrpc":"2.0","id":4,"method":"ping"})).await;
    assert_eq!(r.json["result"], json!({}));

    // tools/list 包含结构工具
    let r = rpc(
        &app,
        &key,
        json!({"jsonrpc":"2.0","id":5,"method":"tools/list"}),
    )
    .await;
    let tools = r.json["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 15);
    assert_eq!(tools[0]["name"], json!("getBaseInfo"));
    for name in ["createTable", "updateTable", "createField", "updateField"] {
        let t = tools.iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(t["inputSchema"]["type"], "object");
    }

    // ── 工具 ──
    let info = tool(&app, &key, "getBaseInfo", json!({})).await;
    let info = ok_of(&info);
    assert_eq!(info["base"]["name"], json!(format!("记账-{tag}")));
    assert_eq!(
        info["tables"].as_array().unwrap().len(),
        1,
        "只看得到绑定的 Base"
    );

    let schema = tool(&app, &key, "getTableSchema", json!({"table":"流水"})).await;
    let schema = ok_of(&schema);
    let fields = schema["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 4, "主字段 + 三个");
    assert_eq!(fields[1]["name"], json!("金额"));
    assert_eq!(fields[2]["options"]["choices"][0]["name"], json!("待办"));

    // 越界：别的 Base 的表 → 404 MCP_BASE_MISMATCH
    let bad = tool(&app, &key, "getTableSchema", json!({"table": table2_id})).await;
    assert_eq!(bad["result"]["isError"], true);
    // 每次调用落一行 mcp_call（方案 §4.4）：成功两行带 result_bytes，失败一行带 code；key 页能看到最近 20 次
    let (s, recent) = owner
        .call("GET", &format!("/api/v1/mcp-keys/{key_id}/calls"), None)
        .await;
    assert_eq!(s, StatusCode::OK, "{recent}");
    let calls = recent["items"].as_array().unwrap();
    assert_eq!(calls.len(), 3, "{recent}");
    assert_eq!(calls[0]["tool"], json!("getTableSchema"));
    assert_eq!(calls[0]["status"], json!("error"));
    assert_eq!(calls[0]["code"], json!("MCP_BASE_MISMATCH"));
    assert!(calls[0].get("resultBytes").is_none(), "失败不记 bytes");
    assert_eq!(calls[1]["status"], json!("success"));
    assert!(calls[1]["resultBytes"].as_i64().unwrap() > 0);
    assert_eq!(calls[2]["tool"], json!("getBaseInfo"));
    assert!(calls[1]["ms"].as_i64().unwrap() >= 0);
    // 库里同一份：创建人是 key 的主人
    let rows = mt_db::mcp_calls::recent(&pools.meta, uuid::Uuid::parse_str(&key_id).unwrap(), 20)
        .await
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].code.as_deref(), Some("MCP_BASE_MISMATCH"));
    assert_eq!(
        bad["result"]["structuredContent"]["code"],
        json!("MCP_BASE_MISMATCH")
    );

    // 建记录（单选给选项名）
    let created = tool(
        &app,
        &key,
        "createRecords",
        json!({"table":"流水","records":[
            {"标题":"买菜","金额":30,"状态":"待办"},
            {"标题":"打车","金额":12.5,"状态":"完成","已付":true}
        ]}),
    )
    .await;
    let created = ok_of(&created);
    assert_eq!(created["created"].as_array().unwrap().len(), 2);

    // 查记录：字段名作键、值是选项 id
    let found = tool(
        &app,
        &key,
        "queryRecords",
        json!({"table":"流水","filter":[{"field":"状态","op":"eq","value":"完成"}]}),
    )
    .await;
    let found = ok_of(&found);
    let recs = found["records"].as_array().unwrap();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0]["fields"]["标题"], json!("打车"));
    assert_eq!(recs[0]["fields"]["已付"], json!(true));
    assert_eq!(found["page"]["total"], json!(1));

    // 汇总：金额求和
    let agg = tool(
        &app,
        &key,
        "aggregate",
        json!({"table":"流水","aggregates":[{"field":"金额","fn":"sum"}]}),
    )
    .await;
    let agg = ok_of(&agg);
    assert_eq!(agg["groups"][0]["values"]["金额#sum"], json!(42.5));
    assert_eq!(agg["groups"][0]["count"], json!(2));

    // 计数
    let cnt = tool(&app, &key, "countRecords", json!({"table":"流水"})).await;
    assert_eq!(ok_of(&cnt)["count"], json!(2));

    // 改一条（带乐观锁，版本对得上）
    let rid = recs[0]["id"].as_str().unwrap().to_string();
    let ver = recs[0]["version"].as_i64().unwrap();
    let upd = tool(
        &app,
        &key,
        "updateRecords",
        json!({"table":"流水","records":[{"id":rid,"fields":{"金额":99},"expectedVersion":ver}]}),
    )
    .await;
    assert_eq!(ok_of(&upd)["updated"].as_array().unwrap().len(), 1);

    // 版本不对 → 逐条错误，不整批失败
    let stale = tool(
        &app,
        &key,
        "updateRecords",
        json!({"table":"流水","records":[{"id":rid,"fields":{"金额":1},"expectedVersion":ver}]}),
    )
    .await;
    assert_eq!(
        stale["result"]["isError"], true,
        "只有一条且失败了 → isError"
    );
    assert_eq!(
        stale["result"]["structuredContent"]["details"]["errors"][0]["reason"],
        json!("version_conflict")
    );

    // 大批导入等用例也会向共享缓冲写入。与 worker 一样连续处理各批，
    // 避免把第一次处理的 500 条恰好包含本记录当成前提。
    while mt_db::history::drain_once(&pools.meta, 500, chrono_tz::UTC)
        .await
        .unwrap()
        > 0
    {}
    let (s, hist) = owner
        .call("GET", &format!("/api/v1/records/{rid}/history"), None)
        .await;
    assert_eq!(s, StatusCode::OK, "{hist}");
    let revs = hist["revisions"].as_array().unwrap();
    assert!(
        revs.iter().any(|r| r["actor"]["kind"] == json!("mcp")),
        "历史里应有 kind=mcp 的条目：{hist}"
    );

    // 删一条
    let del = tool(
        &app,
        &key,
        "deleteRecords",
        json!({"table":"流水","recordIds":[rid]}),
    )
    .await;
    assert_eq!(ok_of(&del)["deleted"].as_array().unwrap().len(), 1);

    // ── 只读 key ──
    let (_, ro) = owner
        .call(
            "POST",
            &format!("/api/v1/bases/{base_id}/mcp-keys"),
            Some(json!({"name":"只读","scopes":["read"],"expiresAt":expires_in(30)})),
        )
        .await;
    let ro_key = ro["token"].as_str().unwrap().to_string();
    let denied = tool(
        &app,
        &ro_key,
        "createRecords",
        json!({"table":"流水","records":[{"标题":"x"}]}),
    )
    .await;
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(
        denied["result"]["structuredContent"]["code"],
        json!("FORBIDDEN")
    );
    // 读是通的
    let read_ok = tool(&app, &ro_key, "queryRecords", json!({"table":"流水"})).await;
    assert_eq!(read_ok["result"]["isError"], false);
    optimized_tools(&app, &owner, &key, &ro_key, &table).await;

    schema_tools(&app, &key, &ro_key, &table2_id).await;
    role_changes(&app, &pools, &base_id).await;

    // ── 撤销 ──
    let (s, _) = owner
        .call("DELETE", &format!("/api/v1/mcp-keys/{key_id}"), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let r = rpc(&app, &key, json!({"jsonrpc":"2.0","id":9,"method":"ping"})).await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::UNAUTHORIZED, "MCP_KEY_INVALID")
    );

    // ── 限流（另一个 app 的上限是每分钟 3 次）──
    let (_, third) = owner
        .call(
            "POST",
            &format!("/api/v1/bases/{base_id}/mcp-keys"),
            Some(json!({"name":"限流用","scopes":["read"],"expiresAt":expires_in(30)})),
        )
        .await;
    let third_key = third["token"].as_str().unwrap().to_string();
    for _ in 0..3 {
        let r = rpc(
            &tight,
            &third_key,
            json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
    }
    let r = rpc(
        &tight,
        &third_key,
        json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
    )
    .await;
    assert_eq!(
        (r.status, code(&r.json)),
        (StatusCode::TOO_MANY_REQUESTS, "RATE_LIMIT_EXCEEDED")
    );
}

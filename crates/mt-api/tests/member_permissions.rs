mod common;

use common::{Client, TURN, accept, fresh, invite, owner};
use serde_json::{Value, json};

async fn request(c: &Client, method: &str, path: &str, body: Value, status: u16) -> Value {
    let (s, v) = c
        .call(
            method,
            &format!("/api/v1/{path}"),
            (!body.is_null()).then_some(body),
        )
        .await;
    assert_eq!(s.as_u16(), status, "{method} {path}: {v}");
    v
}

#[tokio::test]
async fn member_scope_roundtrip() {
    let _lock = TURN.lock().await;
    let Some((app, _)) = fresh().await else {
        return;
    };
    let root = owner(app.clone()).await;
    let (_, token) = invite(&root, json!({"role":"editor"})).await;
    let r = Client::anon(app.clone())
        .send(
            "POST",
            &accept(&token),
            Some(json!({"name":"小王","email":"member@mtable.test","password":"wang-password"})),
            &[],
        )
        .await;
    let me = &r.json["user"]["id"];
    let editor = Client::anon(app.clone()).login_from(&r);
    let candidates = request(
        &editor,
        "GET",
        "members/candidates?limit=1&q=%E5%B0%8F%E7%8E%8B",
        Value::Null,
        200,
    )
    .await;
    assert_eq!(candidates["items"][0], json!({"id":me,"name":"小王"}));
    let other = request(&root, "GET", "auth/me", Value::Null, 200).await["user"]["id"].clone();
    let base = request(&root, "POST", "bases", json!({"name":"权限联调"}), 201).await;
    let b = base["id"].as_str().unwrap();
    let t = request(
        &root,
        "POST",
        &format!("bases/{b}/tables"),
        json!({"name":"任务","primaryFieldName":"标题","fields":[
            {"name":"成员","type":"collaborator","options":{"multiple":true}},
            {"name":"创建","type":"createdBy"},
            {"name":"修改","type":"updatedBy"},
            {"name":"成本","type":"number"},
            {"name":"备注","type":"singleLineText"}
        ]}),
        201,
    )
    .await;
    let field = |name: &str| {
        t["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .unwrap()["id"]
            .as_str()
            .unwrap()
    };
    let (who, creator, modifier, cost, note, title) = (
        field("成员"),
        field("创建"),
        field("修改"),
        field("成本"),
        field("备注"),
        field("标题"),
    );
    let table = t["id"].as_str().unwrap();
    let view = t["views"][0]["id"].as_str().unwrap();
    let insert = format!("tables/{table}/records");
    let search = format!("views/{view}/records/search");
    let mut ids = vec![];
    for (i, people) in [
        json!([me, me]),
        json!([other]),
        json!([me, other]),
        json!([]),
    ]
    .into_iter()
    .enumerate()
    {
        let row = request(
            &root,
            "POST",
            &insert,
            json!({"data":{title:format!("R{i}"),who:people,cost:42,note:"原值"}}),
            201,
        )
        .await;
        assert_eq!(row["data"][creator], other);
        if i == 0 {
            assert_eq!(row["data"][who], json!([me]));
        }
        ids.push(row["id"].as_str().unwrap().to_owned());
    }
    let mv = format!("views/{view}/move-record");
    let movement = json!({"recordId":ids[1],"targetId":ids[0],"after":false,"orderVersion":0,"expectedVersion":1});
    // 初始查询会省略 0，但拖行请求始终要求显式携带版本。拒绝请求不能推进版本。
    let initial = request(&editor, "POST", &search, json!({}), 200).await;
    assert!(initial["page"].get("orderVersion").is_none());
    let mut missing = movement.clone();
    missing.as_object_mut().unwrap().remove("orderVersion");
    request(&editor, "POST", &mv, missing, 400).await;
    request(&editor, "POST", &mv, movement.clone(), 204).await;
    request(&editor, "POST", &mv, movement.clone(), 409).await;
    let moved = request(&editor, "POST", &search, json!({}), 200).await;
    assert_eq!(moved["page"]["orderVersion"], 1);
    assert_eq!(moved["records"][0]["id"], ids[1]);
    request(&editor,"POST",&mv,json!({"recordId":ids[1],"targetId":ids[0],"after":true,"orderVersion":1,"expectedVersion":1}),204).await;

    request(&root, "POST", &insert, json!({"data":{creator:me}}), 400).await;
    request(
        &root,
        "POST",
        &insert,
        json!({"data":{who:[uuid::Uuid::now_v7()]}}),
        400,
    )
    .await;
    request(
        &root,
        "PATCH",
        &format!("fields/{who}"),
        json!({"options":{"multiple":false}}),
        400,
    )
    .await;
    let token = json!({"token":"currentUser"});
    let filter = json!({"conj":"and","children":[{"conj":"or","children":[{"fieldId":who,"op":"contains","value":token}]}]});
    let v = request(
        &root,
        "PATCH",
        &format!("views/{view}"),
        json!({"config":{"filter":filter}}),
        200,
    )
    .await;
    assert_eq!(
        v["config"]["filter"]["children"][0]["children"][0]["value"],
        token
    );
    for (client, missing, actor, peer) in [(&root, 0, &other, me), (&editor, 1, me, &other)] {
        let page = request(client, "POST", &search, json!({}), 200).await;
        assert_eq!(page["records"].as_array().unwrap().len(), 2, "{page}");
        assert!(
            !page["records"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["id"] == ids[missing])
        );
        let stats = request(
            client,
            "POST",
            &format!("views/{view}/stats"),
            json!({"groupBy":[who],"aggregates":[{"fieldId":title,"fn":"count"}]}),
            200,
        )
        .await;
        let groups = stats["groups"].as_array().unwrap();
        let group = |id: &Value| groups.iter().find(|g| g["key"] == *id).unwrap();
        // 当前用户自己的分组有两条，对方分组只能下钻到共同负责的那一条。
        assert_eq!(group(actor)["count"], 2, "{stats}");
        assert_eq!(group(peer)["count"], 1, "{stats}");
        let drill = json!({"filter":{"conj":"and","children":[filter,group(peer)["filter"]]}});
        let detail = request(client, "POST", &search, drill, 200).await;
        assert_eq!(detail["page"]["total"], 1, "{detail}");
        assert_eq!(detail["records"][0]["id"], ids[2]);
    }
    let first = request(&root, "POST", &search, json!({"limit":1}), 200).await;
    let cursor = &first["page"]["nextCursor"];
    assert!(cursor.is_string());
    request(&editor, "POST", &search, json!({"cursor":cursor}), 400).await;
    request(&root, "POST", &search, json!({"cursor":cursor}), 200).await;
    for (id, op, value, field) in [
        (title, "eq", token.clone(), "filter.value"),
        // 多键 {token, userId} 不再被当成 currentUser 令牌：按普通值校验，错误落在 contains 自己的路径上
        // （Q1 收窄 resolve_user 之前这里是 filter.value）
        (
            who,
            "contains",
            json!({"token":"currentUser","userId":me}),
            "filter.contains",
        ),
        (who, "not_contains", token.clone(), "filter.value"),
    ] {
        let res = request(
            &root,
            "POST",
            &search,
            json!({"filter":{"conj":"and","children":[{"fieldId":id,"op":op,"value":value}]}}),
            400,
        )
        .await;
        assert_eq!(
            res["error"]["details"]["field"],
            json!(field),
            "{op}: {res}"
        );
    }
    let created = json!({"conj":"and","children":[{"fieldId":creator,"op":"eq","value":token}]});
    assert_eq!(
        request(&root, "POST", &search, json!({"filter":created}), 200).await["page"]["total"],
        4
    );
    assert_eq!(
        request(&editor, "POST", &search, json!({"filter":created}), 200).await["page"]["total"],
        0
    );
    let path = format!("bases/{b}/permissions");
    let policy = json!({"tableId":table,"role":"editor","allowImport":false,"allowExport":false,"revision":0,"hiddenFieldIds":[cost,creator],"readOnlyFieldIds":[note],"rowMode":"filter","filter":filter});
    request(&editor, "PUT", &path, policy.clone(), 403).await;
    assert_eq!(
        request(
            &root,
            "POST",
            &format!("{path}/preview"),
            json!({"policy":policy,"userId":me}),
            200
        )
        .await["count"],
        2
    );
    let saved = request(&root, "PUT", &path, policy.clone(), 200).await;
    assert_eq!(saved["revision"], 1);
    let restricted = request(&editor, "GET", &format!("tables/{table}"), Value::Null, 200).await;
    request(&editor, "POST", &mv, movement, 403).await;
    assert_eq!(restricted["allowImport"], false);
    assert_eq!(restricted["allowExport"], false);
    request(
        &editor,
        "POST",
        &format!("views/{view}/export"),
        json!({"format":"csv"}),
        403,
    )
    .await;
    request(&root, "PUT", &path, policy, 409).await;
    // 所有者的个人令牌按编辑者权限读，但“当前用户”仍是所有者。
    let access = request(
        &root,
        "POST",
        "auth/tokens",
        json!({"name":"member-scope","scopes":["read","write"],"expiresAt":chrono::Utc::now()+chrono::Duration::days(2)}),
        201,
    )
    .await;
    let bearer = format!("Bearer {}", access["token"].as_str().unwrap());
    let headers = [("host", common::HOST), ("authorization", bearer.as_str())];
    let result = common::send_h(
        &app,
        "POST",
        &format!("/api/v1/{search}"),
        &headers,
        Some("application/json"),
        json!({"filter":null}).to_string(),
    )
    .await;
    assert_eq!(result.status.as_u16(), 200, "{}", result.text);
    let rows = result.json["records"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for id in &ids[1..=2] {
        let row = rows.iter().find(|r| r["id"] == *id).unwrap();
        assert!(row["data"].get(cost).is_none() && row["createdBy"].is_null());
    }
    let rules = common::send_h(
        &app,
        "GET",
        &format!("/api/v1/{path}"),
        &headers,
        None,
        String::new(),
    )
    .await;
    assert_eq!(rules.status.as_u16(), 403);
    let page = request(&editor, "POST", &search, json!({"filter":null}), 200).await;
    assert_eq!(page["records"].as_array().unwrap().len(), 2);
    for row in page["records"].as_array().unwrap() {
        assert!(
            row["data"].get(cost).is_none()
                && row["data"].get(creator).is_none()
                && row["createdBy"].is_null(),
            "{row}"
        );
    }
    let home = request(&editor, "GET", &format!("bases/{b}"), Value::Null, 200).await;
    let fields = home["tables"][0]["fields"].as_array().unwrap();
    assert!(!fields.iter().any(|f| f["id"] == cost || f["id"] == creator));
    assert!(
        fields
            .iter()
            .any(|f| f["id"] == note && f["readOnly"] == true)
    );
    check_dashboard_scopes(&root, &editor, b, table, title, cost).await;
    // 行过滤只允许第 0、2 行，且成本列不可见。页内名额只能由可见讨论占用。
    for (i, field) in [
        (0, None),
        (1, None),
        (0, Some(cost)),
        (2, Some(title)),
        (3, None),
        (2, Some(cost)),
        (1, None),
    ] {
        request(
            &root,
            "POST",
            &format!("records/{}/comments", ids[i]),
            json!({"body":format!("第{i}行"),"fieldId":field}),
            201,
        )
        .await;
    }
    let comments = format!("tables/{table}/comments?limit=1");
    let page = request(&editor, "GET", &comments, Value::Null, 200).await;
    assert_eq!(page["threads"][0]["root"]["recordId"], ids[2], "{page}");
    let cursor = page["nextCursor"].as_str().unwrap();
    let next = request(
        &editor,
        "GET",
        &format!("{comments}&cursor={cursor}"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(next["threads"][0]["root"]["recordId"], ids[0], "{next}");
    assert!(next["nextCursor"].is_null(), "{next}");
    let one = format!("records/{}", ids[0]);
    let two = format!("records/{}", ids[1]);
    request(&editor, "GET", &two, Value::Null, 404).await;
    request(&editor, "PATCH", &two, json!({"data":{title:"禁止"}}), 404).await;
    request(&editor, "DELETE", &two, Value::Null, 404).await;
    request(
        &editor,
        "POST",
        &insert,
        json!({"data":{title:"越界"}}),
        403,
    )
    .await;
    for data in [json!({note:"越权"}), json!({cost:0}), json!({who:[other]})] {
        request(&editor, "PATCH", &one, json!({"data":data}), 403).await;
    }
    request(
        &editor,
        "POST",
        &format!("{insert}/bulk"),
        json!({"updates":[{"id":ids[0],"data":{title:"撤销"}},{"id":ids[2],"data":{who:[]}}]}),
        403,
    )
    .await;
    assert_eq!(
        request(&editor, "GET", &one, Value::Null, 200).await["data"][title],
        "R0"
    );
    let row = request(&editor, "PATCH", &one, json!({"data":{title:"成功"}}), 200).await;
    assert_eq!(row["data"][modifier], *me);
    assert_eq!(
        request(&root, "GET", &one, Value::Null, 200).await["data"][cost],
        42
    );
    request(
        &editor,
        "POST",
        &format!("tables/{table}/fields"),
        json!({"name":"绕过","type":"number"}),
        403,
    )
    .await;
    let mut none = saved;
    none["filter"] = Value::Null;
    none["rowMode"] = json!("none");
    let mut reset = request(&root, "PUT", &path, none, 200).await;
    let empty = request(&editor, "GET", &comments, Value::Null, 200).await;
    assert_eq!(empty["threads"], json!([]));
    assert!(empty["nextCursor"].is_null(), "{empty}");
    assert_eq!(
        request(&editor, "POST", &search, json!({"filter":null}), 200).await["page"]["total"],
        0
    );
    reset["rowMode"] = json!("all");
    reset["hiddenFieldIds"] = json!([]);
    reset["readOnlyFieldIds"] = json!([]);
    request(&root, "PUT", &path, reset, 200).await;
    assert_eq!(
        request(&editor, "POST", &search, json!({"filter":null}), 200).await["page"]["total"],
        4
    );
    request(
        &root,
        "DELETE",
        &format!("members/{}", me.as_str().unwrap()),
        Value::Null,
        204,
    )
    .await;
    request(&root, "POST", &insert, json!({"data":{who:[me]}}), 400).await;
    request(
        &root,
        "PATCH",
        &one,
        json!({"data":{note:"保留已离职"}}),
        200,
    )
    .await;
    request(&root, "PATCH", &one, json!({"data":{who:[]}}), 200).await;
}

async fn check_dashboard_scopes(
    owner: &Client,
    editor: &Client,
    base: &str,
    tasks: &str,
    title: &str,
    cost: &str,
) {
    let second = request(
        owner,
        "POST",
        &format!("bases/{base}/tables"),
        json!({"name":"其他表"}),
        201,
    )
    .await;
    let table = second["id"].as_str().unwrap();
    let primary = second["primaryFieldId"].as_str().unwrap();
    request(
        owner,
        "POST",
        &format!("tables/{table}/records"),
        json!({"data":{primary:"其他记录"}}),
        201,
    )
    .await;
    let dash = request(
        owner,
        "POST",
        &format!("bases/{base}/dashboards"),
        json!({"name":"权限分表验证"}),
        201,
    )
    .await;
    let path = format!("dashboards/{}", dash["id"].as_str().unwrap());
    let mut widgets = vec![];
    for (table, field) in [(tasks, title), (table, primary), (tasks, cost)] {
        let widget=request(owner,"POST",&format!("{path}/widgets"),json!({
            "type":"metric","source":{"tableId":table,"aggregate":{"fieldId":field,"fn":"count"}}
        }),201).await;
        widgets.push(widget["id"].clone());
    }
    for expected in [1, 0] {
        if expected == 0 {
            request(
                owner,
                "PUT",
                &format!("bases/{base}/permissions"),
                json!({
                    "tableId":table,"role":"editor","revision":0,"hiddenFieldIds":[],
                    "readOnlyFieldIds":[],"rowMode":"none","filter":null
                }),
                200,
            )
            .await;
        }
        let result = request(editor, "GET", &format!("{path}/data"), Value::Null, 200).await;
        let data = result["widgets"].as_array().unwrap();
        let widget = |i: usize| data.iter().find(|item| item["id"] == widgets[i]).unwrap();
        assert_eq!(widget(0)["data"]["value"], 2, "{result}");
        assert_eq!(widget(1)["data"]["value"], expected, "{result}");
        assert!(!widget(2)["error"].is_null(), "{result}");
    }
}

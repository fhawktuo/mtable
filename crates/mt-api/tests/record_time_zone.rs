//! 同一日期公式跨入口一致（合同 §2.5 timeZone 语义）：GET /records/{id}、PATCH /records/{id}
//! 与 search 一样收可选 timeZone 查询参数。2026-12-31T16:30:00Z 在 UTC 是 2026 年、
//! 空间默认上海是 2027 年——三个入口必须给同一个答案；非法 timeZone 与 search 同形状 400。

mod common;

use common::{Client, TURN, fresh, owner};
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

/// 建表（dateTime + YEAR 公式）并写入 2026-12-31T16:30:00Z，返回 (base, table, view, 记录 id, 公式列 id)。
async fn sample(root: &Client) -> (String, String, String, String, String) {
    let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let base = request(
        root,
        "POST",
        "bases",
        json!({"name": format!("记录时区一致 {stamp}")}),
        201,
    )
    .await;
    let b = base["id"].as_str().unwrap().to_string();
    let t = request(
        root,
        "POST",
        &format!("bases/{b}/tables"),
        json!({"name":"时区","primaryFieldName":"标题","fields":[{"name":"时间","type":"dateTime"}]}),
        201,
    )
    .await;
    let table = t["id"].as_str().unwrap().to_string();
    let view = t["views"][0]["id"].as_str().unwrap().to_string();
    let dt = t["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "时间")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let year = request(
        root,
        "POST",
        &format!("tables/{table}/fields"),
        json!({"name":"年","type":"formula","options":{"expression": format!("YEAR({{{dt}}})"), "resultType":"number"}}),
        201,
    )
    .await;
    let year_id = year["id"].as_str().unwrap().to_string();
    let rec = request(
        root,
        "POST",
        &format!("tables/{table}/records"),
        json!({"data": {dt: "2026-12-31T16:30:00Z"}}),
        201,
    )
    .await;
    (
        b,
        table,
        view,
        rec["id"].as_str().unwrap().to_string(),
        year_id,
    )
}

/// 派生值里 YEAR 公式列的年。
fn year_of(row: &Value, year_id: &str) -> i64 {
    row["derived"][year_id]
        .as_i64()
        .unwrap_or_else(|| panic!("{row}"))
}

#[tokio::test]
async fn get_patch_and_search_agree_on_time_zone() {
    let _lock = TURN.lock().await;
    let Some((app, _)) = fresh().await else {
        return;
    };
    let root = owner(app.clone()).await;
    let (base, table, view, rid, year_id) = sample(&root).await;

    // 写响应没有 timeZone 参数：沿用空间默认（上海 → 2027），与改前行为一致
    assert_eq!(
        year_of(
            &request(&root, "GET", &format!("records/{rid}"), Value::Null, 200).await,
            &year_id
        ),
        2027
    );

    // timeZone=UTC：search、GET、PATCH 三个入口同给 2026
    let page = request(
        &root,
        "POST",
        &format!("views/{view}/records/search"),
        json!({"timeZone": "UTC", "limit": 10}),
        200,
    )
    .await;
    assert_eq!(year_of(&page["records"][0], &year_id), 2026);
    let got = request(
        &root,
        "GET",
        &format!("records/{rid}?timeZone=UTC"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(year_of(&got, &year_id), 2026);
    let patched = request(
        &root,
        "PATCH",
        &format!("records/{rid}?timeZone=UTC"),
        json!({"data": {}}),
        200,
    )
    .await;
    assert_eq!(year_of(&patched, &year_id), 2026);

    let mut write_data = patched["data"].as_object().unwrap().clone();
    write_data.remove(&year_id);
    let created = request(
        &root,
        "POST",
        &format!("tables/{table}/records?timeZone=UTC"),
        json!({"data": write_data}),
        201,
    )
    .await;
    assert_eq!(year_of(&created, &year_id), 2026);
    let batch = request(
        &root,
        "POST",
        &format!("tables/{table}/records/bulk?timeZone=UTC"),
        json!({"inserts": [{"data": write_data}]}),
        200,
    )
    .await;
    assert_eq!(year_of(&batch["inserted"][0], &year_id), 2026);

    // PATCH 带 timeZone 的响应版本是最新，接着不带 timeZone 的 PATCH 用它做乐观锁
    let version = patched["version"].as_i64().unwrap();

    // 不带 timeZone：三个入口同给空间默认（上海 → 2027）
    let page = request(
        &root,
        "POST",
        &format!("views/{view}/records/search"),
        json!({"limit": 10}),
        200,
    )
    .await;
    assert_eq!(year_of(&page["records"][0], &year_id), 2027);
    let got = request(&root, "GET", &format!("records/{rid}"), Value::Null, 200).await;
    assert_eq!(year_of(&got, &year_id), 2027);
    let patched = request(
        &root,
        "PATCH",
        &format!("records/{rid}?expectedVersion={version}"),
        json!({"data": {}}),
        200,
    )
    .await;
    assert_eq!(year_of(&patched, &year_id), 2027);

    // 非法 timeZone：GET / PATCH 与 search 同形状的 400（VALIDATION_FAILED，details.field=timeZone）
    let page = request(
        &root,
        "POST",
        &format!("views/{view}/records/search"),
        json!({"timeZone": "Mars/Olympus", "limit": 10}),
        400,
    )
    .await;
    assert_eq!(page["error"]["code"], "VALIDATION_FAILED", "{page}");
    assert_eq!(page["error"]["details"]["field"], "timeZone", "{page}");
    for (method, path, body) in [
        (
            "GET",
            format!("records/{rid}?timeZone=Mars/Olympus"),
            Value::Null,
        ),
        (
            "PATCH",
            format!("records/{rid}?timeZone=Mars/Olympus"),
            json!({"data": {}}),
        ),
    ] {
        let v = request(&root, method, &path, body, 400).await;
        assert_eq!(v["error"]["code"], "VALIDATION_FAILED", "{method}: {v}");
        assert_eq!(v["error"]["details"]["field"], "timeZone", "{method}: {v}");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("不认识的时区"),
            "{method}: {v}"
        );
    }

    request(&root, "DELETE", &format!("bases/{base}"), Value::Null, 204).await;
}

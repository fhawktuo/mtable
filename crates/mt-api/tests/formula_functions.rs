//! P1 / P2 公式函数的真实接口联验：日期、字符串、数学、空值函数建列后，列表、排序、分组与保存校验。
//! 样本：三个原值字段 + 用新函数的公式列；旧公式 DAYS / TODAY / CONCAT 一并列进来，保证仍可读。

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

async fn add_formula(
    root: &Client,
    table: &str,
    name: &str,
    expression: String,
    result_type: &str,
) -> String {
    let f = request(
        root,
        "POST",
        &format!("tables/{table}/fields"),
        json!({"name": name, "type": "formula", "options": {"expression": expression, "resultType": result_type}}),
        201,
    )
    .await;
    f["id"].as_str().unwrap().to_string()
}

/// 字段引用 `{uuid}`（落库形态）。
fn r(id: &str) -> String {
    format!("{{{id}}}")
}

/// 建样本表并写入三行，返回 (空间 id, 表 id, 字段 id 按名字, 写接口的三条响应)。
async fn sample(root: &Client) -> (String, String, String, Value, Vec<Value>) {
    // 库名在空间内唯一：带上时间戳，上次没跑完的残留不会挡路
    let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let base = request(
        root,
        "POST",
        "bases",
        json!({"name": format!("公式函数联调 {stamp}")}),
        201,
    )
    .await;
    let b = base["id"].as_str().unwrap().to_string();
    let t = request(
        root,
        "POST",
        &format!("bases/{b}/tables"),
        json!({"name":"账目","primaryFieldName":"标题","fields":[
            {"name":"日期","type":"date"},
            {"name":"时间","type":"dateTime"},
            {"name":"备注","type":"singleLineText"},
            {"name":"数量","type":"number"}
        ]}),
        201,
    )
    .await;
    let table = t["id"].as_str().unwrap().to_string();
    let view = t["views"][0]["id"].as_str().unwrap().to_string();
    let mut ids = serde_json::Map::new();
    for f in t["fields"].as_array().unwrap() {
        ids.insert(f["name"].as_str().unwrap().to_string(), f["id"].clone());
    }
    let id = |name: &str| ids[name].as_str().unwrap();
    for (name, expression, result_type) in [
        ("年", format!("YEAR({})", r(id("日期"))), "number"),
        ("月末", format!("EOMONTH({}, 1)", r(id("日期"))), "date"),
        (
            "摘要",
            format!(
                "IF(ISBLANK({}), \"无\", UPPER(LEFT({}, 3)))",
                r(id("备注")),
                r(id("备注"))
            ),
            "text",
        ),
        (
            "备注长",
            format!("COALESCE(LEN({}), 0)", r(id("备注"))),
            "number",
        ),
        ("平方", format!("POWER({}, 2)", r(id("数量"))), "number"),
        (
            "拼接",
            format!("CONCAT({}, \"·\", {})", r(id("标题")), r(id("备注"))),
            "text",
        ),
        ("时间年", format!("YEAR({})", r(id("时间"))), "number"),
        (
            "天数",
            format!("DAYS({}, TODAY())", r(id("日期"))),
            "number",
        ),
        ("今天", "TODAY()".to_string(), "date"),
    ] {
        ids.insert(
            name.to_string(),
            json!(add_formula(root, &table, name, expression, result_type).await),
        );
    }
    let mut rows = vec![];
    for data in [
        json!({"标题":"A", "日期":"2024-02-29", "时间":"2026-12-31T16:30:00.000Z", "数量":3}),
        json!({"标题":"B", "日期":"2024-01-31", "时间":"2026-12-31T08:30:00.000Z", "备注":"hello world", "数量":-2}),
        json!({"标题":"C", "日期":"2025-12-03", "时间":"2027-01-01T00:30:00+08:00", "备注":"甲乙", "数量":5}),
    ] {
        let data: serde_json::Map<String, Value> = data
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (ids[k].as_str().unwrap().to_string(), v.clone()))
            .collect();
        let row = request(
            root,
            "POST",
            &format!("tables/{table}/records"),
            json!({"data": data}),
            201,
        )
        .await;
        rows.push(row);
    }
    (b, table, view, Value::Object(ids), rows)
}

fn derived<'a>(row: &'a Value, ids: &Value, name: &str) -> &'a Value {
    &row["derived"][id_of(ids, name)]
}

fn id_of<'a>(ids: &'a Value, name: &str) -> &'a str {
    ids[name].as_str().unwrap()
}

#[tokio::test]
async fn formula_functions_read_sort_group_and_save() {
    let _lock = TURN.lock().await;
    let Some((app, _)) = fresh().await else {
        return;
    };
    let root = owner(app.clone()).await;
    let (base, table, view, ids, inserted) = sample(&root).await;

    // 写响应里的派生值：新函数的结果与随后的读一致（同一个请求时区）
    assert_eq!(derived(&inserted[0], &ids, "年"), &json!(2024));
    assert_eq!(derived(&inserted[0], &ids, "摘要"), &json!("无"));
    assert_eq!(derived(&inserted[0], &ids, "备注长"), &json!(0));
    assert_eq!(derived(&inserted[0], &ids, "平方"), &json!(9.0));
    assert_eq!(
        derived(&inserted[0], &ids, "时间年"),
        &json!(2027),
        "默认时区是上海"
    );
    assert!(
        inserted[0].get("formulaErrors").is_none(),
        "{}",
        inserted[0]
    );

    // 读列表（默认时区 Asia/Shanghai）
    let page = request(
        &root,
        "POST",
        &format!("views/{view}/records/search"),
        json!({"limit": 10}),
        200,
    )
    .await;
    let rows = page["records"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for (row, expected) in rows.iter().zip([
        (
            &json!(2024),
            &json!("2024-03-31"),
            &json!("无"),
            &json!(0),
            &json!(9.0),
            &json!("A·"),
            &json!(2027),
        ),
        (
            &json!(2024),
            &json!("2024-02-29"),
            &json!("HEL"),
            &json!(11),
            &json!(4.0),
            &json!("B·hello world"),
            &json!(2026),
        ),
        (
            &json!(2025),
            &json!("2026-01-31"),
            &json!("甲乙"),
            &json!(2),
            &json!(25.0),
            &json!("C·甲乙"),
            &json!(2027),
        ),
    ]) {
        assert_eq!(derived(row, &ids, "年"), expected.0, "{row}");
        assert_eq!(derived(row, &ids, "月末"), expected.1, "{row}");
        assert_eq!(derived(row, &ids, "摘要"), expected.2, "{row}");
        assert_eq!(derived(row, &ids, "备注长"), expected.3, "{row}");
        assert_eq!(derived(row, &ids, "平方"), expected.4, "{row}");
        assert_eq!(derived(row, &ids, "拼接"), expected.5, "{row}");
        assert_eq!(derived(row, &ids, "时间年"), expected.6, "{row}");
        assert!(row.get("formulaErrors").is_none(), "{row}");
    }
    // 写响应与读到的派生值一致
    for (written, read) in inserted.iter().zip(rows) {
        assert_eq!(written["derived"], read["derived"], "{read}");
    }
    // 旧公式 DAYS / TODAY 仍可读：天数 = 日期 − 今天（日期差在测试里重算一遍）
    let today = chrono::NaiveDate::parse_from_str(
        derived(&rows[0], &ids, "今天").as_str().unwrap(),
        "%Y-%m-%d",
    )
    .unwrap();
    for row in rows {
        let date = chrono::NaiveDate::parse_from_str(
            row["data"][ids["日期"].as_str().unwrap()].as_str().unwrap(),
            "%Y-%m-%d",
        )
        .unwrap();
        assert_eq!(
            derived(row, &ids, "天数"),
            &json!((date - today).num_days()),
            "{row}"
        );
    }

    // 同一瞬间 2026-12-31T16:30:00Z（A 与 C）：上海是 2027 年，UTC 是 2026 年；B 两边都是 2026
    for (tz, expected) in [
        ("UTC", vec![2026, 2026, 2026]),
        ("Asia/Shanghai", vec![2027, 2026, 2027]),
    ] {
        let page = request(
            &root,
            "POST",
            &format!("views/{view}/records/search"),
            json!({"timeZone": tz, "limit": 10}),
            200,
        )
        .await;
        let years: Vec<i64> = page["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| derived(row, &ids, "时间年").as_i64().unwrap())
            .collect();
        assert_eq!(years, expected, "{tz}");
    }

    // 按公式列排序（筛选排序物化走同一个 today）
    let sorted = request(
        &root,
        "POST",
        &format!("tables/{table}/records/search"),
        json!({"sort": [{"fieldId": ids["平方"], "direction": "desc"}], "limit": 10}),
        200,
    )
    .await;
    let titles: Vec<&str> = sorted["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["data"][ids["标题"].as_str().unwrap()].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["C", "A", "B"], "{sorted}");
    let filtered = request(
        &root,
        "POST",
        &format!("tables/{table}/records/search"),
        json!({"filter": {"conj":"and","children":[{"fieldId": ids["摘要"], "op": "eq", "value": "无"}]}, "limit": 10}),
        200,
    )
    .await;
    assert_eq!(
        filtered["records"].as_array().unwrap().len(),
        1,
        "{filtered}"
    );

    // 按 YEAR([日期]) 分组：2024 两条、2025 一条
    let stats = request(
        &root,
        "POST",
        &format!("views/{view}/stats"),
        json!({"groupBy": [ids["年"]], "aggregates": [{"fieldId": ids["平方"], "fn": "sum"}]}),
        200,
    )
    .await;
    let mut groups: Vec<(f64, i64)> = stats["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| (g["value"].as_f64().unwrap(), g["count"].as_i64().unwrap()))
        .collect();
    groups.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(groups, [(2024.0, 2), (2025.0, 1)], "{stats}");
    let year_2024 = stats["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["value"] == 2024.0)
        .unwrap();
    assert_eq!(year_2024["values"]["0"], 13.0, "平方 9 + 4");

    // 保存校验：未知函数、实参个数、引用不存在、循环 → 422，details.field 指到 options.expression
    for (expression, code) in [
        ("FOO(1)".to_string(), "FORMULA_PARSE_ERROR"),
        ("LEFT(\"a\")".to_string(), "FORMULA_PARSE_ERROR"),
        (r(&uuid::Uuid::now_v7().to_string()), "FORMULA_REF_UNKNOWN"),
    ] {
        let r = root
            .send(
                "POST",
                &format!("/api/v1/tables/{table}/fields"),
                Some(json!({"name": "坏", "type": "formula", "options": {"expression": expression, "resultType": "number"}})),
                &[],
            )
            .await;
        assert_eq!(r.status.as_u16(), 422, "{expression}: {}", r.text);
        assert_eq!(r.json["error"]["code"], code, "{expression}: {}", r.text);
        assert_eq!(
            r.json["error"]["details"]["field"], "options.expression",
            "{expression}"
        );
    }
    // 运行期错误不拦保存：非法单位的 DATEADD 进 formulaErrors，同一行其它公式列照常有值
    let bad_unit = add_formula(
        &root,
        &table,
        "坏单位",
        format!("DATEADD({}, 1, \"fortnight\")", r(id_of(&ids, "日期"))),
        "date",
    )
    .await;
    let page = request(
        &root,
        "POST",
        &format!("views/{view}/records/search"),
        json!({"limit": 10}),
        200,
    )
    .await;
    for row in page["records"].as_array().unwrap() {
        assert_eq!(row["derived"][&bad_unit], Value::Null, "{row}");
        assert!(
            row["formulaErrors"][&bad_unit]
                .as_str()
                .is_some_and(|m| m.contains("day / week / month / year")),
            "{row}"
        );
        assert_eq!(row["formulaErrors"].as_object().unwrap().len(), 1, "{row}");
        let date = row["data"][id_of(&ids, "日期")].as_str().unwrap();
        let year: i64 = date[..4].parse().unwrap();
        assert_eq!(derived(row, &ids, "年"), &json!(year), "{row}");
    }

    // 改已有公式成循环：年 → 连锁 → 年
    let year_id = ids["年"].as_str().unwrap();
    let chained = add_formula(
        &root,
        &table,
        "连锁",
        format!("{} + 1", r(year_id)),
        "number",
    )
    .await;
    let refused = root
        .send(
            "PATCH",
            &format!("/api/v1/fields/{year_id}"),
            Some(json!({"options": {"expression": format!("{} + 1", r(&chained)), "resultType": "number"}})),
            &[],
        )
        .await;
    assert_eq!(refused.status.as_u16(), 422, "{}", refused.text);
    assert_eq!(
        refused.json["error"]["code"], "FORMULA_CYCLE",
        "{}",
        refused.text
    );
    assert_eq!(
        refused.json["error"]["details"]["field"],
        "options.expression"
    );
    // 被拒后原公式原样可读
    let schema = request(&root, "GET", &format!("tables/{table}"), Value::Null, 200).await;
    let year = schema["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "年")
        .unwrap();
    assert_eq!(
        year["options"]["expression"],
        format!("YEAR({})", r(ids["日期"].as_str().unwrap()))
    );
    request(&root, "DELETE", &format!("bases/{base}"), Value::Null, 204).await;
}

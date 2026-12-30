use crate::{error::ApiError, extract::Id, identity::Ident, scope, state::AppState};
use axum::{Json, extract::State, http::header};
use serde_json::{Value, json};
use std::sync::LazyLock;

const ROUTES: &[(&str, &str, &str, &str)] = include!(concat!(env!("OUT_DIR"), "/routes.rs"));
static SPECIFICATION: LazyLock<Value> = LazyLock::new(specification);

fn specification() -> Value {
    let mut doc = json!({
        "openapi":"3.1.0","info":{"title":"mtable HTTP API","version":env!("CARGO_PKG_VERSION")},
        "servers":[{"url":"/api/v1"}],"paths":{},
        "components":{"securitySchemes":{"token":{"type":"http","scheme":"bearer"},"session":{"type":"apiKey","in":"cookie","name":"mt_session"},
            "publicGrant":{"type":"http","scheme":"bearer","description":"通过 POST /public/shares/open 获取短期授权"}},
        "schemas":{
            "Error":{"type":"object","properties":{"error":{"type":"object","properties":{"code":{"type":"string"},"message":{"type":"string"},"details":{}}}}}
        }}
    });
    add_models(&mut doc["components"]["schemas"]);
    let contracts: Value =
        serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/contracts.json")))
            .expect("validated by build.rs");
    let schemas = doc["components"]["schemas"].as_object_mut().unwrap();
    schemas.extend(contracts["schemas"].as_object().unwrap().clone());
    for &(path, verb, group, handler) in ROUTES {
        let id = format!(
            "{verb}_{}",
            path.trim_start_matches('/')
                .replace(['{', '}'], "")
                .replace(['/', '-', '.'], "_")
        );
        let mut params = path
            .split('/')
            .filter_map(|v| v.strip_prefix('{')?.strip_suffix('}'))
            .map(|key| {
                let schema = match key {
                    "line" | "number" => json!({"type":"integer", "minimum":1}),
                    "day" => json!({"type":"string","format":"date"}),
                    "token" | "slot" | "kind" | "emoji" => json!({"type":"string"}),
                    _ => json!({"type":"string","format":"uuid"}),
                };
                json!({"name":key,"in":"path","required":true,"schema":schema})
            })
            .collect::<Vec<_>>();
        let model = &contracts["operations"][handler];
        let query = &model["query"];
        let query = query["$ref"]
            .as_str()
            .and_then(|key| doc.pointer(key.strip_prefix('#')?))
            .unwrap_or(query);
        if let Some(properties) = query["properties"].as_object() {
            for (name, schema) in properties {
                let required = query["required"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item == name));
                params.push(json!({"name":name,"in":"query","required":required,"schema":schema}));
            }
        }
        let role = if matches!(path, "/bases/{id}/archive" | "/archives/restore") {
            "owner"
        } else if path.ends_with("/duplicate") {
            "editor"
        } else {
            group
        };
        let security = match role {
            "public" if path.starts_with("/public/shares/") && path != "/public/shares/open" => {
                json!([{"publicGrant":[]}])
            }
            "public" => json!([]),
            "account" | "admin" | "live" | "owner" => json!([{"session":[]}]),
            "mcp_router" => json!([{"token":[]}]),
            _ => json!([{"session":[]},{"token":[]}]),
        };
        let mut op = json!({"operationId":id,"tags":[path.split('/').nth(1)],"parameters":params,"security":security,"x-access":role,
        "description":"权限还受数据策略、视图可见性和令牌范围限制。个人令牌最高 editor，写操作需要 write。公开链接、MCP 使用独立凭据。",
        "responses":model["responses"]});
        op["responses"]["default"] = json!({"description":"请求失败","content":{"application/json":{"schema":reference("Error")}}});
        if let Some(request) = model.get("requestBody") {
            op["requestBody"] = request.clone();
        }
        doc["paths"][path][verb] = op;
    }
    doc
}

fn reference(name: &str) -> Value {
    json!({"$ref":format!("#/components/schemas/{name}")})
}

fn add_models(schemas: &mut Value) {
    let id = json!({"type":"string","format":"uuid"});
    let ids = json!({"type":"array","items":id});
    let day = json!({"type":"string","format":"date"});
    let timestamp = json!({"type":"string","format":"date-time"});
    let string = json!({"type":"string"});
    let boolean = json!({"type":"boolean"});
    let integer = json!({"type":"integer"});
    let row = json!({"type":"object","properties":{"label":string,"value":{"type":["string","number","null"]}}});
    let report = reference("PublicReport");
    let subscription = reference("DailySubscription");
    let record = reference("Record");
    let records = json!({
        "Record":{"type":"object","required":["id","tableId","version","data"],"properties":{"id":id,"tableId":id,"version":integer,"data":{"type":"object"},"derived":{"type":"object"},"formulaErrors":{"type":"object","additionalProperties":string},"createdAt":timestamp,"updatedAt":timestamp,"createdBy":{"type":["string","null"],"format":"uuid"},"updatedBy":{"type":["string","null"],"format":"uuid"}}},
        "RecordPage":{"type":"object","required":["records","page"],"properties":{"records":{"type":"array","items":record},"recordGroups":{"type":"array","items":{"type":["string","null"]}},"page":{"type":"object","properties":{"limit":integer,"nextCursor":{"type":["string","null"]},"total":{"type":["integer","null"]},"orderVersion":integer}}}},
        "BulkResult":{"type":"object","required":["inserted","updated","deleted"],"properties":{"inserted":{"type":"array","items":record},"updated":{"type":"array","items":record},"deleted":ids}},
    });
    let reports = json!({
        "Archive":{"type":"object","required":["manifest","tag"],"properties":{"manifest":string,"tag":{"type":"string","pattern":"^[a-fA-F0-9]{64}$"}}},
        "RestoreResult":{"type":"object","properties":{"baseId":id,"name":string,"files":integer,"counts":{"type":"object","additionalProperties":integer},"exclusions":{"type":"array","items":string},"sourceMembers":{"type":"array","items":{"type":"object","properties":{"id":id,"name":{"type":["string","null"]}}}}}},
        "DailySubscription":{"type":"object","required":["zone","time","widgetIds","email","enabled"],"properties":{"zone":string,"time":{"type":"string","pattern":"^[0-9]{2}:[0-9]{2}$"},"widgetIds":ids,"email":boolean,"attachPdf":{"type":"boolean","default":false},"enabled":boolean}},
        "DailyReport":{"type":"object","properties":{"subscription":{"anyOf":[subscription,{"type":"null"}]},"issues":{"type":"array","items":{"type":"object","properties":{"day":day,"status":string,"hasPdf":boolean,"content":{"anyOf":[report,{"type":"null"},{"type":"object","required":["snapshot"],"properties":{"snapshot":reference("DailySnapshot")}}]}}}}}},
    });
    let public = json!({
        "PublicGrant":{"type":"object","properties":{"grant":string,"expiresAt":timestamp,"kind":{"enum":["view","record","dashboard"]},"shareId":id,"version":integer}},
        "NewReportLink":{"type":"object","required":["id","token"],"properties":{"id":id,"token":string}},
        "PublicEvents":{"type":"object","properties":{"truncated":boolean,"events":{"type":"array","items":{"type":"object","properties":{"start":string,"end":{"type":["string","null"]},"title":string,"allDay":boolean}}}}},
        "PublicReport":{"type":"object","required":["cards"],"properties":{
            "cards":{"type":"array","items":{"type":"object","properties":{"title":string,"rows":{"type":"array","items":row},
                "table":{"type":"object","properties":{"columns":{"type":"array","items":string},"cells":{"type":"array","items":{"type":"array","items":string}},"total":integer}},
                "scatter":{"type":"object","properties":{"columns":{"type":"array","items":string},"points":{"type":"array","items":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number"}}},"total":integer}}}}},
            "controls":{"type":"array","items":{"type":"object","properties":{"id":id,"label":string,"parentId":{"type":["string","null"],"format":"uuid"},"options":{"type":"array","items":{"type":["string","null"]}},"selected":{"type":["integer","null"]}}}}}}
    });
    let scalar = json!({"type":["string","number","boolean","null"]});
    let summaries = json!({"type":"array","items":{"type":"object","properties":{"fieldId":id,"fn":string,"value":scalar}}});
    let projections = json!({
        "PublicMeta":{"type":"object","properties":{"share":{"type":"object","properties":{"id":id,"kind":{"const":"view"},"version":integer,"expiresAt":{"type":["string","null"]}}},"title":string,"viewType":{"enum":["grid","kanban","calendar"]},"groupFieldId":{"type":["string","null"]},"columns":{"type":"array","items":{"type":"object","properties":{"id":id,"name":string,"type":string,"primary":boolean,"options":{"type":["object","null"]}}}},"summaries":summaries}},
        "PublicRows":{"type":"object","required":["records","page"],"properties":{"records":{"type":"array","items":{"type":"object","properties":{"id":id,"cells":{"type":"object"}}}},"page":{"type":"object","properties":{"limit":integer,"nextCursor":{"type":["string","null"]},"total":{"type":["integer","null"]}}}}},
        "PublicStats":{"type":"object","properties":{"count":{"type":["integer","null"]},"items":summaries}}
    });
    let widget_types = [
        "gauge", "funnel", "radar", "scatter", "metric", "bar", "hbar", "pie", "line", "area",
        "table", "pivot", "text",
    ];
    let layout = reference("WidgetLayout");
    let source = reference("WidgetSource");
    let widgets = json!({
        "WidgetLayout":{"type":"object","required":["x","y","w","h"],"properties":{"x":integer,"y":integer,"w":integer,"h":integer}},
        "WidgetSource":{"type":"object","properties":{"tableId":id,"groupBy":{"type":["object","string"]},"aggregate":{"type":"object"},
            "fieldIds":ids,"scatterGroupFieldId":id,"axisRanges":{"type":"array","items":{"type":["object","null"],"required":["min","max"],"properties":{"min":{"type":"number"},"max":{"type":"number"}}}},
            "additionalAggregates":{"type":"array","items":{"type":"object"}},"filter":{"type":["object","null"]},"limit":integer,"text":string}},
        "Widget":{"type":"object","properties":{"id":id,"dashboardId":id,"type":{"enum":widget_types},"title":string,"source":source,"layout":layout,"createdAt":timestamp,"updatedAt":timestamp}}
    });
    let schemas = schemas.as_object_mut().unwrap();
    for group in [records, reports, public, projections, widgets] {
        schemas.extend(group.as_object().unwrap().clone());
    }
}

pub async fn document(
    State(st): State<AppState>,
    Ident(user): Ident,
    Id(base): Id,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    mt_db::bases::get(&st.pools.meta, base).await?;
    let sc = scope::for_base(&st, &user, base).await?;
    let tables = mt_db::tables::list_by_base(&st.pools.meta, base).await?;
    let mut doc = SPECIFICATION.clone();
    doc["x-tables"]=Value::Array(tables.into_iter().map(|t|{
        let fields=sc.table(t.id).visible_schema(&t.schema()).fields.into_iter().map(|f|json!({"id":f.id,"name":f.name,"type":f.ty,"readOnly":f.ty.is_read_only()||mt_core::text_format::text_format_of(f.ty,&f.options) == mt_core::text_format::TextFormat::Ai||sc.table(t.id).freezes(f.id)})).collect::<Vec<_>>();
        json!({"id":t.id,"name":t.name,"fields":fields})
    }).collect());
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(doc)))
}

#[test]
fn operations_are_unique() {
    let doc = specification();
    let mut ids = std::collections::HashSet::new();
    for &(path, method, _, _) in ROUTES {
        assert!(
            ids.insert(doc["paths"][path][method]["operationId"].as_str().unwrap()),
            "{method} {path}"
        );
    }
    assert!(ids.len() > 150);
}

#[test]
fn operations_have_concrete_contracts() {
    fn check_refs(value: &Value, doc: &Value) {
        if let Some(reference) = value.get("$ref").and_then(Value::as_str) {
            assert!(
                doc.pointer(reference.strip_prefix('#').unwrap()).is_some(),
                "{reference}"
            );
        }
        match value {
            Value::Array(list) => list.iter().for_each(|item| check_refs(item, doc)),
            Value::Object(map) => map.values().for_each(|item| check_refs(item, doc)),
            _ => {}
        }
    }
    let doc = &*SPECIFICATION;
    check_refs(doc, doc);
    for &(path, method, _, _) in ROUTES {
        let operation = &doc["paths"][path][method];
        let mut parameters = std::collections::HashSet::new();
        for parameter in operation["parameters"].as_array().unwrap() {
            assert!(parameters.insert((parameter["in"].as_str(), parameter["name"].as_str())));
        }
        let success = operation["responses"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(status, _)| {
                status
                    .parse::<u16>()
                    .is_ok_and(|code| (200..300).contains(&code))
            })
            .collect::<Vec<_>>();
        assert!(!success.is_empty(), "{method} {path}");
        assert!(
            operation["responses"].get("2XX").is_none(),
            "{method} {path}"
        );
        for content in success
            .iter()
            .map(|(_, response)| &response["content"])
            .chain(operation.get("requestBody").map(|body| &body["content"]))
        {
            if let Some(content) = content.as_object() {
                for media in content.values() {
                    assert!(
                        media["schema"]
                            .as_object()
                            .is_some_and(|schema| !schema.is_empty()),
                        "{method} {path}"
                    );
                }
            }
        }
    }
    assert!(
        doc["paths"]["/auth/login"]["post"]["requestBody"]["required"]
            .as_bool()
            .unwrap()
    );
    assert!(
        doc["paths"]["/imports"]["post"]["requestBody"]["content"]
            .get("multipart/form-data")
            .is_some()
    );
    assert!(
        doc["paths"]["/dashboards/{id}/daily/{day}/pdf"]["get"]["responses"]["200"]["content"]
            .get("application/pdf")
            .is_some()
    );
    assert!(
        doc["paths"]["/events"]["get"]["responses"]["200"]["content"]
            .get("text/event-stream")
            .is_some()
    );
    assert_eq!(
        doc["components"]["schemas"]["mt_core.query.RecordQuery.input"]["properties"]["filter"]["anyOf"]
            [1]["type"],
        "null"
    );
}

#[test]
fn llm_usage_in_openapi_keeps_unknown_distinct_from_zero() {
    let doc = specification();
    let props = &doc["paths"]["/llm-calls/stats"]["get"]["responses"]["200"]["content"]["application/json"]
        ["schema"]["properties"]["total"]["properties"];
    for key in ["promptTokens", "completionTokens"] {
        assert_eq!(
            props[key]["anyOf"],
            json!([{"type":"integer"},{"type":"null"}]),
            "{key}"
        );
    }
    for key in ["p50Ms", "p95Ms"] {
        assert_eq!(props[key]["type"], "number", "{key}");
    }
}

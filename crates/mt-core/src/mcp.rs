//! MCP（模型上下文协议）服务端要用的纯函数（合同 docs/API-M6.md §1）。
//!
//! 这一层不碰库、不碰网络：JSON-RPC 的形状、工具的描述、参数的解析与归一。
//! 端点（mt-api）负责认证、限流、把工具调用接到仓储上；仓储负责权限与落库。
//!
//! 两个刻意的设计：
//! - **参数里没有 baseId**：一个 key 只绑一个 Base，工具不可能指到别处去。
//! - **字段用名字**：模型看到的是 `getTableSchema` 返回的中文字段名，让它去记 UUID 不现实。
//!   所以这里把名字翻成 id，翻不到就是 `field_unknown`。

use serde::Deserialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;

mod validation;

use crate::error::{AppError, ErrorCode};
use crate::field::{FieldDef, FieldType, invalid};
use crate::query::{
    Conj, FilterGroup, FilterNode, FilterOp, FilterRule, MAX_SORT_KEYS, RecordQuery, SortItem,
    ops_for,
};
use crate::record::TableSchema;
use crate::stats::{AggFn, Aggregate, GroupBy, GroupByParam, StatsQuery};

/// 一页最多多少条（合同 §0.3）。比 REST 的 1000 小得多：模型的上下文比浏览器贵。
pub const MAX_QUERY_LIMIT: u64 = 200;
/// 默认一页条数。
pub const DEFAULT_QUERY_LIMIT: u64 = 50;
/// 一次批量写最多多少条。
pub const MAX_WRITE_BATCH: usize = 100;
/// 工具结果序列化后的字节上限；超了就从尾部丢记录并标 truncated。
pub const MAX_RESULT_BYTES: usize = 1024 * 1024;
/// 支持回显的协议版本（合同 §1.1）。不认识的请求一律回最新。
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-11-25", "2026-07-28"];
pub const LATEST_PROTOCOL_VERSION: &str = "2026-07-28";
pub const LATEST_LEGACY_VERSION: &str = "2025-11-25";

// ───────────── JSON-RPC 2.0 ─────────────

/// 进来的请求。`id` 可以是数字、字符串或 null；通知没有 id。
#[derive(Debug, Clone, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub jsonrpc: Option<String>,
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

impl Request {
    /// 解析请求体。坏了 → -32700；不是对象 / 缺 method → -32600。
    pub fn parse(bytes: &[u8]) -> Result<Self, RpcError> {
        let v: Value = serde_json::from_slice(bytes).map_err(|e| RpcError {
            code: -32700,
            message: format!("JSON 解析失败：{e}"),
            id: Value::Null,
        })?;
        let obj = match v.as_object() {
            Some(o) => o,
            None => {
                return Err(RpcError {
                    code: -32600,
                    message: "请求必须是一个 JSON 对象".into(),
                    id: Value::Null,
                });
            }
        };
        if obj.get("method").and_then(Value::as_str).is_none() {
            return Err(RpcError {
                code: -32600,
                message: "缺少 method".into(),
                id: obj.get("id").cloned().unwrap_or(Value::Null),
            });
        }
        let id = obj.get("id").cloned().unwrap_or(Value::Null);
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || obj
                .get("id")
                .is_some_and(|v| !v.is_string() && v.as_i64().is_none() && v.as_u64().is_none())
            || obj.get("params").is_some_and(|v| !v.is_object())
        {
            return Err(RpcError {
                code: -32600,
                message: "请求格式不合法".into(),
                id,
            });
        }
        let req: Request = serde_json::from_value(v).map_err(|e| RpcError {
            code: -32600,
            message: format!("请求不合法：{e}"),
            id: id.clone(),
        })?;
        Ok(req)
    }

    /// 通知（没有 id）不用回响应体。
    pub fn is_notification(&self) -> bool {
        self.id.is_none()
    }
}

/// JSON-RPC 层的错误（协议级）。工具级的失败不走这里。
#[derive(Debug, Clone)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub id: Value,
}

impl RpcError {
    pub fn method_not_found(id: Value, method: &str) -> Self {
        Self {
            code: -32601,
            message: format!("没有这个方法：{method}"),
            id,
        }
    }

    pub fn invalid_params(id: Value, message: impl Into<String>) -> Self {
        Self {
            code: -32602,
            message: message.into(),
            id,
        }
    }

    /// 响应体。`id` 为 null 时也照规范带上 id: null。
    pub fn to_json(&self) -> Value {
        json!({
            "jsonrpc": "2.0",
            "error": { "code": self.code, "message": self.message },
            "id": self.id,
        })
    }
}

/// 成功响应。
pub fn result_json(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// 旧版 initialize 只协商使用握手的版本，新版使用 server/discover 和逐请求元数据。
pub fn negotiate_version(requested: Option<&str>) -> &'static str {
    match requested {
        Some(v) => PROTOCOL_VERSIONS[..2]
            .iter()
            .find(|known| **known == v)
            .copied()
            .unwrap_or(LATEST_LEGACY_VERSION),
        None => LATEST_LEGACY_VERSION,
    }
}

pub const INSTRUCTIONS: &str = "这是 key 绑定的 mtable 数据空间。先用 getBaseInfo 或 listTables 找表，再用 getTableSchema 查看字段。queryRecords 支持筛选、字段投影和游标；countRecords 用于计数，aggregate 用于汇总。写入前核对目标与字段，批量结果可能包含 errors；更新时尽量提供 expectedVersion。";

/// 无握手版本的发现结果。
pub fn discover_result() -> Value {
    json!({
        "resultType": "complete",
        "supportedVersions": PROTOCOL_VERSIONS.iter().rev().collect::<Vec<_>>(),
        "capabilities": { "tools": { "listChanged": false } },
        "_meta": { "io.modelcontextprotocol/serverInfo": { "name": "mtable", "version": env!("CARGO_PKG_VERSION") } },
        "instructions": INSTRUCTIONS,
        "ttlMs": 60000, "cacheScope": "public"
    })
}

/// `initialize` 的结果。
pub fn initialize_result(requested: Option<&str>) -> Value {
    json!({
        "protocolVersion": negotiate_version(requested),
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "mtable", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}
// ───────────── 工具清单 ─────────────

/// 工具名（合同 §1.4）。顺序即 `tools/list` 的顺序。
pub const TOOLS: [&str; 15] = [
    "getBaseInfo",
    "listTables",
    "getTableSchema",
    "listViews",
    "queryRecords",
    "getRecord",
    "countRecords",
    "aggregate",
    "createRecords",
    "updateRecords",
    "deleteRecords",
    "createTable",
    "updateTable",
    "createField",
    "updateField",
];

/// 哪些工具要 write 权限。
pub fn needs_write(tool: &str) -> bool {
    matches!(
        tool,
        "createRecords"
            | "updateRecords"
            | "deleteRecords"
            | "createTable"
            | "updateTable"
            | "createField"
            | "updateField"
    )
}

pub fn is_tool(tool: &str) -> bool {
    TOOLS.contains(&tool)
}

/// 所有算子（写进 inputSchema 的 enum，让模型知道能用什么）。
fn op_names() -> Vec<&'static str> {
    const ALL: [FilterOp; 22] = [
        FilterOp::Eq,
        FilterOp::Neq,
        FilterOp::Ieq,
        FilterOp::Nieq,
        FilterOp::Contains,
        FilterOp::NotContains,
        FilterOp::ContainsAll,
        FilterOp::NotContainsAll,
        FilterOp::StartsWith,
        FilterOp::EndsWith,
        FilterOp::IsEmpty,
        FilterOp::IsNotEmpty,
        FilterOp::Gt,
        FilterOp::Gte,
        FilterOp::Lt,
        FilterOp::Lte,
        FilterOp::In,
        FilterOp::NotIn,
        FilterOp::IsBetween,
        FilterOp::IsWithin,
        FilterOp::IsChecked,
        FilterOp::IsNotChecked,
    ];
    ALL.iter().map(|o| o.as_str()).collect()
}

fn table_prop() -> Value {
    json!({ "type": "string", "description": "表名或表 id（同一个数据空间内表名唯一）" })
}

fn filter_props() -> Vec<(&'static str, Value)> {
    vec![
        (
            "filter",
            json!({
                "type": "array",
                "description": "筛选条件，多条之间用 conj 连接；不支持嵌套",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "field": { "type": "string", "description": "字段名（也接受字段 id）" },
                        "op":    { "type": "string", "enum": op_names() },
                        "value": {}
                    },
                    "required": ["field", "op"]
                }
            }),
        ),
        (
            "conj",
            json!({ "type": "string", "enum": ["and", "or"], "default": "and" }),
        ),
    ]
}

fn sort_prop() -> Value {
    json!({
        "type": "array",
        "maxItems": MAX_SORT_KEYS,
        "description": "排序键，最多 3 个",
        "items": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "field": { "type": "string" },
                "direction": { "type": "string", "enum": ["asc", "desc"] }
            },
            "required": ["field", "direction"]
        }
    })
}

fn object_schema(props: Vec<(&str, Value)>, required: Vec<&str>) -> Value {
    let mut m = Map::new();
    for (k, v) in props {
        m.insert(k.to_string(), v);
    }
    json!({ "type": "object", "properties": m, "required": required, "additionalProperties": false })
}

fn view_prop() -> Value {
    json!({ "type": "string", "description": "可选的视图名或 id。使用视图保存的筛选；额外 filter 与视图筛选同时生效。" })
}

fn fields_prop() -> Value {
    json!({ "type": "array", "items": { "type": "string" },
            "description": "只返回这些字段名或 id，省略时返回全部可见字段。" })
}

fn value_format_prop() -> Value {
    json!({ "type": "string", "enum": ["ids", "names"], "default": "ids",
            "description": "单选和多选返回选项 id 或选项名。默认 ids。" })
}

fn field_input_schema(patch: bool) -> Value {
    let mut props = vec![
        ("name", json!({ "type": "string", "description": "字段名" })),
        ("description", json!({ "type": ["string", "null"] })),
        ("isRequired", json!({ "type": "boolean" })),
        ("isUnique", json!({ "type": "boolean" })),
        ("defaultValue", json!({})),
        (
            "options",
            json!({ "type": "object", "description": "按字段类型填写。单选/多选用 {choices:[{name}]}，数字用 {precision:0..8}，关联用 {tableId,multiple?,bidirectional?}，汇总用 {linkFieldId,targetFieldId,agg}，条件汇总用 {tableId,targetFieldId,agg,filter?}。汇总 agg 可选 sum、avg、min、max、count、countFilled、countEmpty、countUnique、values。" }),
        ),
    ];
    if !patch {
        props.push(("type", json!({ "type": "string", "enum": crate::field::FieldType::ALL.iter().map(|t| t.as_str()).collect::<Vec<_>>() })));
    }
    let mut schema = object_schema(props, if patch { vec![] } else { vec!["name", "type"] });
    schema["additionalProperties"] = json!(false);
    schema
}

fn initial_field_schema() -> Value {
    let mut schema = field_input_schema(false);
    schema["properties"]["type"]["enum"] = json!(
        FieldType::ALL
            .iter()
            .filter(|ty| !matches!(
                ty,
                FieldType::Button
                    | FieldType::Link
                    | FieldType::Rollup
                    | FieldType::ConditionalRollup
            ))
            .map(|ty| ty.as_str())
            .collect::<Vec<_>>()
    );
    schema
}

/// `tools/list` 的 result（合同 §1.10 的形状）。
fn build_tools_list() -> Value {
    let mut out = Vec::with_capacity(TOOLS.len());

    out.push(json!({
        "name": "getBaseInfo",
        "description": "查看此密钥绑定的数据空间名称和表，先调用此工具了解全貌。",
        "inputSchema": object_schema(vec![], vec![]),
    }));

    out.push(json!({
        "name": "listTables",
        "description": "列出这个数据空间里的所有表（不含行数，要行数用 countRecords）。",
        "inputSchema": object_schema(vec![], vec![]),
    }));

    out.push(json!({
        "name": "getTableSchema",
        "description": "看一张表的字段与视图。写记录前先看字段名与类型；单选 / 多选字段的选项名也在这里。",
        "inputSchema": object_schema(vec![("table", table_prop())], vec!["table"]),
    }));

    out.push(json!({
        "name": "listViews",
        "description": "看一张表的视图：各自的名字、类型、保存的筛选与排序。",
        "inputSchema": object_schema(vec![("table", table_prop())], vec!["table"]),
    }));

    {
        let mut props = vec![("table", table_prop())];
        props.push(("view", view_prop()));
        props.extend(filter_props());
        props.push(("sort", sort_prop()));
        props.push((
            "limit",
            json!({ "type": "integer", "minimum": 1, "maximum": MAX_QUERY_LIMIT,
                    "description": format!("一页多少条，默认 {DEFAULT_QUERY_LIMIT}，最多 {MAX_QUERY_LIMIT}") }),
        ));
        props.push((
            "cursor",
            json!({ "type": "string", "description": "上一页返回的 page.nextCursor；翻页时其它参数要保持一致" }),
        ));
        props.push(("fields", fields_prop()));
        props.push(("valueFormat", value_format_prop()));
        out.push(json!({
            "name": "queryRecords",
            "description": "按条件查记录。返回的 fields 以字段名为键；page.nextCursor 非空表示还有下一页。",
            "inputSchema": object_schema(props, vec!["table"]),
        }));
    }

    out.push(json!({
        "name": "getRecord",
        "description": "按 id 取一条记录。",
        "inputSchema": object_schema(
            vec![
                ("table", table_prop()),
                ("recordId", json!({ "type": "string", "description": "记录 id（UUID）" })),
                ("fields", fields_prop()),
                ("valueFormat", value_format_prop()),
            ],
            vec!["table", "recordId"],
        ),
    }));

    {
        let mut props = vec![("table", table_prop())];
        props.push(("view", view_prop()));
        props.extend(filter_props());
        out.push(json!({
            "name": "countRecords",
            "description": "数一数满足条件的记录有多少条（不取内容）。",
            "inputSchema": object_schema(props, vec!["table"]),
        }));
    }

    {
        let mut props = vec![
            ("table", table_prop()),
            ("view", view_prop()),
            (
                "aggregates",
                json!({
                    "type": "array",
                    "description": "要算的汇总项",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "field": { "type": "string", "description": "字段名" },
                            "fn": { "type": "string", "enum": ["count","empty","distinct","sum","avg","min","max","checked","unchecked","earliest","latest"] }
                        },
                        "required": ["field", "fn"]
                    }
                }),
            ),
            (
                "groupBy",
                json!({
                    "type": "object",
                    "description": "按一个字段分组；日期类字段可以给 granularity",
                    "properties": {
                        "field": { "type": "string" },
                        "granularity": { "type": "string", "enum": ["day","week","month","quarter","year"] }
                    },
                    "additionalProperties": false,
                    "required": ["field"]
                }),
            ),
        ];
        props.extend(filter_props());
        out.push(json!({
            "name": "aggregate",
            "description": "分组汇总：求和、平均、计数、最早最晚等。不给 groupBy 就是整表一个总数。",
            "inputSchema": object_schema(props, vec!["table", "aggregates"]),
        }));
    }

    out.push(json!({
        "name": "createRecords",
        "description": format!("一次最多新建 {MAX_WRITE_BATCH} 条记录。每条是一组「字段名 → 值」；个别条目出错不影响其它条目。"),
        "inputSchema": object_schema(
            vec![
                ("table", table_prop()),
                (
                    "records",
                    json!({
                        "type": "array", "minItems": 1, "maxItems": MAX_WRITE_BATCH,
                        "description": "要新建的记录，每项是「字段名 → 值」的对象",
                        "items": { "type": "object" }
                    }),
                ),
            ],
            vec!["table", "records"],
        ),
    }));

    out.push(json!({
        "name": "updateRecords",
        "description": format!("一次最多改 {MAX_WRITE_BATCH} 条。给了 expectedVersion 就做乐观锁：别人先改了这条，这一条会进 errors 而不是被覆盖。"),
        "inputSchema": object_schema(
            vec![
                ("table", table_prop()),
                (
                    "records",
                    json!({
                        "type": "array", "minItems": 1, "maxItems": MAX_WRITE_BATCH,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "id": { "type": "string", "description": "记录 id" },
                                "fields": { "type": "object", "description": "要改的「字段名 → 值」" },
                                "expectedVersion": { "type": "integer", "description": "可选的乐观锁版本号" }
                            },
                            "required": ["id", "fields"]
                        }
                    }),
                ),
            ],
            vec!["table", "records"],
        ),
    }));

    out.push(json!({
        "name": "deleteRecords",
        "description": format!("一次最多删 {MAX_WRITE_BATCH} 条。删是软删，能进回收站找回来。"),
        "inputSchema": object_schema(
            vec![
                ("table", table_prop()),
                (
                    "recordIds",
                    json!({ "type": "array", "minItems": 1, "maxItems": MAX_WRITE_BATCH, "items": { "type": "string" }, "description": "要删的记录 id" }),
                ),
                (
                    "expectedVersions",
                    json!({ "type": "array", "items": { "type": ["integer", "null"] },
                            "description": "可选，与 recordIds 一一对应；给了就做乐观锁" }),
                ),
            ],
            vec!["table", "recordIds"],
        ),
    }));

    out.push(json!({
        "name": "createTable",
        "description": "在绑定的数据空间中建表。自动创建主字段和网格视图。关联、汇总和按钮字段须建表后用 createField 添加。",
        "inputSchema": object_schema(vec![
            ("name", json!({ "type": "string" })),
            ("description", json!({ "type": ["string", "null"] })),
            ("primaryFieldName", json!({ "type": "string", "default": "标题" })),
            ("primaryFieldType", json!({ "type": "string", "enum": ["singleLineText", "autoNumber"] })),
            ("fields", json!({ "type": "array", "items": initial_field_schema(), "maxItems": 200 })),
        ], vec!["name"]),
    }));
    out.push(json!({
        "name": "updateTable",
        "description": "修改绑定的数据空间中的表名或描述。未提供的属性保持原值，description 为 null 时清空。",
        "inputSchema": object_schema(vec![
            ("table", table_prop()),
            ("changes", object_schema(vec![
                ("name", json!({ "type": "string" })),
                ("description", json!({ "type": ["string", "null"] })),
            ], vec![])),
        ], vec!["table", "changes"]),
    }));
    out.push(json!({
        "name": "createField",
        "description": "在表中添加字段。关联和汇总字段的 options 使用同一数据空间内的表和字段 id。",
        "inputSchema": object_schema(vec![
            ("table", table_prop()), ("field", field_input_schema(false)),
        ], vec!["table", "field"]),
    }));
    out.push(json!({
        "name": "updateField",
        "description": "修改字段名称、描述、必填、唯一、默认值或允许修改的选项。现有字段类型和关联/汇总口径不能更改。",
        "inputSchema": object_schema(vec![
            ("table", table_prop()),
            ("field", json!({ "type": "string", "description": "字段名或字段 id" })),
            ("changes", field_input_schema(true)),
        ], vec!["table", "field", "changes"]),
    }));
    Value::Array(out)
}

/// 工具目录固定顺序，参数校验与对外公布的 schema 共用同一份定义。
fn tools_ref() -> &'static Value {
    static TOOLS_LIST: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    TOOLS_LIST.get_or_init(|| {
        let mut list = build_tools_list();
        for tool in list.as_array_mut().expect("工具目录是数组") {
            let name = tool["name"].as_str().expect("工具有名字").to_string();
            let write = needs_write(&name);
            let destructive = matches!(
                name.as_str(),
                "updateRecords" | "deleteRecords" | "updateTable" | "updateField"
            );
            tool["annotations"] = json!({
                "readOnlyHint": !write,
                "destructiveHint": destructive,
                "idempotentHint": !write,
                "openWorldHint": false,
            });
            let keys: &[(&str, &str)] = match name.as_str() {
                "getBaseInfo" => &[("base", "object"), ("tables", "array")],
                "listTables" => &[("tables", "array")],
                "getTableSchema" | "createTable" | "updateTable" => {
                    &[("table", "object"), ("fields", "array"), ("views", "array")]
                }
                "listViews" => &[("views", "array")],
                "queryRecords" => &[
                    ("records", "array"),
                    ("page", "object"),
                    ("truncated", "boolean"),
                ],
                "getRecord" => &[("record", "object")],
                "countRecords" => &[("count", "integer")],
                "aggregate" => &[("groups", "array")],
                "createRecords" => &[("created", "array")],
                "updateRecords" => &[("updated", "array")],
                "deleteRecords" => &[("deleted", "array")],
                "createField" | "updateField" => &[("field", "object")],
                _ => &[],
            };
            let props: Map<String, Value> = keys
                .iter()
                .map(|(k, ty)| (k.to_string(), json!({"type": ty})))
                .collect();
            let required: Vec<&str> = keys.iter().map(|(k, _)| *k).collect();
            tool["outputSchema"] =
                json!({"type":"object", "properties": props, "required": required});
        }
        list
    })
}

pub fn tools_list() -> Value {
    tools_ref().clone()
}

/// 只列出当前凭据可用的工具，调用时仍独立检查写权限。
pub fn available_tools(write: bool) -> Value {
    Value::Array(
        tools_ref()
            .as_array()
            .expect("工具目录是数组")
            .iter()
            .filter(|t| write || !needs_write(t["name"].as_str().unwrap_or_default()))
            .cloned()
            .collect(),
    )
}

/// 先校验顶层参数和查询参数。批量写的条目由各自的解析器校验，保留部分成功语义。
pub fn validate_arguments(name: &str, args: Option<&Value>) -> Result<(), AppError> {
    validation::arguments(tools_ref(), name, args)
}
// ───────────── 参数的解析 ─────────────

/// 工具参数不是合法 JSON 对象时的错误（工具级）。
pub fn bad_args(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ValidationFailed, message)
        .with_details(json!({ "reason": "bad_arguments" }))
}

fn arg_object(params: Option<&Value>) -> Result<Map<String, Value>, AppError> {
    match params {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(m)) => Ok(m.clone()),
        Some(_) => Err(bad_args("参数必须是一个 JSON 对象")),
    }
}

/// 取一个必填的字符串参数。
fn want_string(args: &Map<String, Value>, key: &str) -> Result<String, AppError> {
    match args.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.trim().to_string()),
        Some(Value::String(_)) | None => Err(invalid(key, format!("缺少 {key}（字符串）"))
            .with_details(json!({ "reason": "value_required" }))),
        Some(_) => Err(invalid(key, format!("{key} 应为字符串"))),
    }
}

fn opt_string(args: &Map<String, Value>, key: &str) -> Result<Option<String>, AppError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.trim().to_string())),
        Some(_) => Err(invalid(key, format!("{key} 应为字符串"))),
    }
}

fn want_array<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a Vec<Value>, AppError> {
    match args.get(key) {
        Some(Value::Array(a)) => Ok(a),
        None => Err(invalid(key, format!("缺少 {key}（数组）"))
            .with_details(json!({ "reason": "value_required" }))),
        Some(_) => Err(invalid(key, format!("{key} 应为数组"))),
    }
}

/// 字段名（或字段 id）→ 字段。找不到 → `field_unknown`。
pub fn find_field<'a>(schema: &'a TableSchema, name: &str) -> Result<&'a FieldDef, AppError> {
    if let Some(f) = schema.fields.iter().find(|f| f.name == name) {
        return Ok(f);
    }
    if let Ok(id) = Uuid::parse_str(name)
        && let Some(f) = schema.get(id)
    {
        return Ok(f);
    }
    Err(invalid(name, "没有这个字段").with_details(json!({
        "field": name,
        "reason": "field_unknown",
    })))
}

/// 一个值按字段类型归一：单选 / 多选接受**选项名**（合同 §1.4），其余原样交给字段校验。
pub fn coerce_value(f: &FieldDef, value: Value) -> Result<Value, AppError> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    match f.ty {
        FieldType::SingleSelect => match &value {
            Value::String(s) => Ok(Value::String(choice_id(f, s)?)),
            _ => Err(invalid(&f.name, "单选应为选项名或选项 id")),
        },
        FieldType::MultiSelect => {
            let names: Vec<String> = match &value {
                Value::String(s) => s
                    .split([',', '，', '、'])
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect(),
                Value::Array(a) => a
                    .iter()
                    .map(|v| match v {
                        Value::String(s) => Ok(s.trim().to_string()),
                        _ => Err(invalid(&f.name, "多选的每一项应为选项名或选项 id")),
                    })
                    .collect::<Result<_, _>>()?,
                _ => return Err(invalid(&f.name, "多选应为选项名数组或逗号分隔的字符串")),
            };
            let ids: Vec<Value> = names
                .iter()
                .map(|n| choice_id(f, n).map(Value::String))
                .collect::<Result<_, _>>()?;
            Ok(Value::Array(ids))
        }
        _ => Ok(value),
    }
}

/// 选项名 → 选项 id；已经是 id 就原样返回。
fn choice_id(f: &FieldDef, name: &str) -> Result<String, AppError> {
    let name = name.trim();
    if f.choices().iter().any(|c| c.id == name) {
        return Ok(name.to_string());
    }
    match f.choices().iter().find(|c| c.name == name) {
        Some(c) => Ok(c.id.clone()),
        None => Err(
            invalid(&f.name, format!("没有这个选项：{name}")).with_details(json!({
                "field": f.name,
                "reason": "choice_unknown",
                "value": name,
            })),
        ),
    }
}

/// 「字段名 → 值」的一组输入 → 以字段 id 为键的 data（交给 normalize_write）。
///
/// 只读字段（自动编号、创建 / 更新时间、按钮）传了就忽略；附件按文件 id 数组原样交给仓储校验。
pub fn to_record_data(
    schema: &TableSchema,
    fields: &Map<String, Value>,
) -> Result<Map<String, Value>, AppError> {
    let mut out = Map::new();
    for (name, value) in fields {
        let f = find_field(schema, name)?;
        if f.ty.is_derived() {
            return Err(AppError::new(
                ErrorCode::ReadonlyField,
                format!("「{}」是只读汇总字段", f.name),
            ));
        }
        if f.ty.is_read_only() {
            continue;
        }
        if out.contains_key(&f.id.to_string()) {
            return Err(invalid(&f.name, "同一字段不能同时用名称和 id 重复传入"));
        }
        out.insert(f.id.to_string(), coerce_value(f, value.clone())?);
    }
    Ok(out)
}

/// 一条批量写的错误（合同 §1.6）：个别失败不影响其它条目。
#[derive(Debug, Clone)]
pub struct ItemError {
    pub index: usize,
    pub reason: String,
    pub message: String,
    pub current_version: Option<i32>,
}

impl ItemError {
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("index".into(), json!(self.index));
        m.insert("reason".into(), json!(self.reason));
        m.insert("message".into(), json!(self.message));
        if let Some(v) = self.current_version {
            m.insert("currentVersion".into(), json!(v));
        }
        Value::Object(m)
    }

    /// 从 AppError 造一条：把错误码折成 reason（合同里写死的那几种）。
    pub fn from_err(index: usize, e: &AppError) -> Self {
        let reason = match e.code {
            ErrorCode::ValidationFailed => e
                .details
                .as_ref()
                .and_then(|d| d.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("validation_failed")
                .to_string(),
            ErrorCode::VersionConflict | ErrorCode::WriteConflict => "version_conflict".to_string(),
            ErrorCode::Forbidden => "forbidden".to_string(),
            ErrorCode::ResourceNotFound => "not_found".to_string(),
            other => other.code().to_ascii_lowercase(),
        };
        let current_version = e
            .details
            .as_ref()
            .and_then(|d| d.get("currentVersion"))
            .and_then(Value::as_i64)
            .map(|v| v as i32);
        Self {
            index,
            reason,
            message: e.message.clone(),
            current_version,
        }
    }
}

// ───────────── 筛选 / 排序 / 分组 ─────────────

/// 简化筛选（合同 §1.5）→ FilterGroup。不嵌套，所有条目一个 conj。
pub fn to_filter(
    schema: &TableSchema,
    filter: Option<&Vec<Value>>,
    conj: Option<&str>,
) -> Result<Option<FilterGroup>, AppError> {
    let Some(items) = filter else {
        return Ok(None);
    };
    if items.is_empty() {
        return Ok(None);
    }
    let conj = match conj.unwrap_or("and") {
        "and" => Conj::And,
        "or" => Conj::Or,
        other => {
            return Err(invalid("conj", format!("只支持 and / or，收到 {other}")));
        }
    };
    let mut children = Vec::with_capacity(items.len());
    for item in items {
        let obj = item
            .as_object()
            .ok_or_else(|| invalid("filter", "每一项必须是 {field, op, value} 对象"))?;
        let field_name = obj
            .get("field")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("filter", "缺少 field"))?;
        let op_name = obj
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("filter", "缺少 op"))?;
        let f = find_field(schema, field_name)?;
        let op = parse_op(op_name)?;
        if !ops_for(f.ty).contains(&op) {
            return Err(invalid(
                "filter",
                format!(
                    "{} 不能用于「{}」（{} 类型）",
                    op_name,
                    f.name,
                    f.ty.as_str()
                ),
            )
            .with_details(json!({
                "field": "filter",
                "reason": "op_not_allowed",
                "op": op_name,
                "fieldName": f.name,
            })));
        }
        let raw = obj.get("value");
        let (value, value2) = match op {
            FilterOp::IsEmpty
            | FilterOp::IsNotEmpty
            | FilterOp::IsChecked
            | FilterOp::IsNotChecked => (None, None),
            FilterOp::IsBetween => {
                let a = raw.ok_or_else(|| missing_value(op_name))?;
                let arr = a
                    .as_array()
                    .ok_or_else(|| invalid("filter", "is_between 的 value 应为两项数组"))?;
                if arr.len() != 2 {
                    return Err(invalid("filter", "is_between 的 value 应为两项数组"));
                }
                (
                    Some(coerce_value(f, arr[0].clone())?),
                    Some(coerce_value(f, arr[1].clone())?),
                )
            }
            FilterOp::In
            | FilterOp::NotIn
            | FilterOp::Contains
            | FilterOp::ContainsAll
            | FilterOp::NotContainsAll
            | FilterOp::NotContains => {
                let v = raw.ok_or_else(|| missing_value(op_name))?;
                (Some(coerce_list(f, v)?), None)
            }
            FilterOp::IsWithin => {
                let v = raw.ok_or_else(|| missing_value(op_name))?;
                (Some(v.clone()), None)
            }
            _ => {
                let v = raw.ok_or_else(|| missing_value(op_name))?;
                (Some(coerce_value(f, v.clone())?), None)
            }
        };
        children.push(FilterNode::Rule(FilterRule {
            field_id: f.id.to_string(),
            op,
            value,
            value2,
        }));
    }
    Ok(Some(FilterGroup { conj, children }))
}

fn missing_value(op: &str) -> AppError {
    invalid("filter", format!("{op} 需要 value"))
        .with_details(json!({ "field": "filter", "reason": "value_required" }))
}

fn parse_op(name: &str) -> Result<FilterOp, AppError> {
    serde_json::from_value::<FilterOp>(Value::String(name.to_string())).map_err(|_| {
        invalid("filter", format!("不认识的算子：{name}"))
            .with_details(json!({ "field": "filter", "reason": "op_not_allowed", "op": name }))
    })
}

/// 列表类算子的值：多选 / 选项字段逐项翻成 id；数字字段要求数字。
fn coerce_list(f: &FieldDef, v: &Value) -> Result<Value, AppError> {
    let items: Vec<Value> = match v {
        Value::Array(a) => a.clone(),
        Value::String(s) if f.ty.is_select() => s
            .split([',', '，', '、'])
            .map(|x| Value::String(x.trim().to_string()))
            .filter(|x| x.as_str().is_some_and(|s| !s.is_empty()))
            .collect(),
        Value::String(_) | Value::Number(_) | Value::Bool(_) => vec![v.clone()],
        _ => return Err(invalid("filter", "value 应为数组")),
    };
    let out: Vec<Value> = items
        .iter()
        .map(|item| coerce_value(f, item.clone()))
        .collect::<Result<_, _>>()?;
    Ok(Value::Array(out))
}

/// 简化排序 → SortItem 列表。
pub fn to_sort(schema: &TableSchema, sort: Option<&Vec<Value>>) -> Result<Vec<SortItem>, AppError> {
    let Some(items) = sort else {
        return Ok(Vec::new());
    };
    if items.len() > MAX_SORT_KEYS {
        return Err(invalid("sort", format!("最多 {MAX_SORT_KEYS} 个排序键")));
    }
    items
        .iter()
        .map(|item| {
            let obj = item
                .as_object()
                .ok_or_else(|| invalid("sort", "每一项必须是 {field, direction} 对象"))?;
            let name = obj
                .get("field")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("sort", "缺少 field"))?;
            let f = find_field(schema, name)?;
            let direction = match obj
                .get("direction")
                .and_then(Value::as_str)
                .unwrap_or("asc")
            {
                "asc" => crate::query::Direction::Asc,
                "desc" => crate::query::Direction::Desc,
                other => {
                    return Err(invalid(
                        "sort",
                        format!("direction 只能是 asc / desc，收到 {other}"),
                    ));
                }
            };
            Ok(SortItem {
                field_id: f.id.to_string(),
                direction,
            })
        })
        .collect()
}

/// 简化分组 → GroupByParam。
pub fn to_group_by(schema: &TableSchema, group: Option<&Value>) -> Result<GroupByParam, AppError> {
    let Some(v) = group else {
        return Ok(GroupByParam::none());
    };
    if v.is_null() {
        return Ok(GroupByParam::none());
    }
    let obj = v
        .as_object()
        .ok_or_else(|| invalid("groupBy", "应为 {field, granularity?} 对象"))?;
    let name = obj
        .get("field")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("groupBy", "缺少 field"))?;
    let f = find_field(schema, name)?;
    let granularity = match obj.get("granularity").and_then(Value::as_str) {
        None => None,
        Some(g) => Some(
            serde_json::from_value::<crate::stats::Granularity>(Value::String(g.to_string()))
                .map_err(|_| invalid("groupBy", format!("不认识的粒度：{g}")))?,
        ),
    };
    Ok(GroupByParam(Some(GroupBy {
        order: None,
        field_id: f.id,
        granularity,
    })))
}

/// 汇总项：`[{field, fn}]` → Aggregate 列表。
pub fn to_aggregates(schema: &TableSchema, items: &[Value]) -> Result<Vec<Aggregate>, AppError> {
    if items.is_empty() {
        return Err(invalid("aggregates", "至少要有一项"));
    }
    items
        .iter()
        .map(|item| {
            let obj = item
                .as_object()
                .ok_or_else(|| invalid("aggregates", "每一项必须是 {field, fn} 对象"))?;
            let name = obj
                .get("field")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("aggregates", "缺少 field"))?;
            let f = find_field(schema, name)?;
            let fn_name = obj
                .get("fn")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("aggregates", "缺少 fn"))?;
            let func = serde_json::from_value::<AggFn>(Value::String(fn_name.to_string()))
                .map_err(|_| invalid("aggregates", format!("不认识的汇总函数：{fn_name}")))?;
            if !func.applies_to_field(f) {
                return Err(invalid(
                    "aggregates",
                    format!(
                        "{} 不能用于「{}」（{} 类型）",
                        fn_name,
                        f.name,
                        f.ty.as_str()
                    ),
                ));
            }
            Ok(Aggregate {
                field_id: f.id,
                func,
            })
        })
        .collect()
}

/// queryRecords 的参数（解析完的）。
#[derive(Debug, Clone)]
pub struct QueryArgs {
    pub table: String,
    pub query: RecordQuery,
    pub fields: Option<Vec<Uuid>>,
}

/// 解析读取时的字段投影，使用可见 schema 防止引用隐藏字段。
pub fn parse_projection(
    schema: &TableSchema,
    params: Option<&Value>,
) -> Result<Option<Vec<Uuid>>, AppError> {
    let args = arg_object(params)?;
    match args.get("fields") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(a)) => a
            .iter()
            .map(|item| {
                let name = item
                    .as_str()
                    .ok_or_else(|| invalid("fields", "应为字段名数组"))?;
                Ok(find_field(schema, name)?.id)
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => Err(invalid("fields", "应为字段名数组")),
    }
}

/// 解析 queryRecords 的参数。
pub fn parse_query_args(
    schema: &TableSchema,
    params: Option<&Value>,
) -> Result<QueryArgs, AppError> {
    let args = arg_object(params)?;
    let table = want_string(&args, "table")?;
    let filter = args.get("filter").and_then(|v| v.as_array());
    let conj = args.get("conj").and_then(Value::as_str);
    let sort = args.get("sort").and_then(|v| v.as_array());
    let limit = match args.get("limit") {
        None | Some(Value::Null) => Some(DEFAULT_QUERY_LIMIT),
        Some(Value::Number(n)) => {
            let v = n.as_u64().ok_or_else(|| invalid("limit", "应为正整数"))?;
            if !(1..=MAX_QUERY_LIMIT).contains(&v) {
                return Err(invalid("limit", format!("取值范围 1–{MAX_QUERY_LIMIT}")));
            }
            Some(v)
        }
        Some(_) => return Err(invalid("limit", "应为正整数")),
    };
    let fields = parse_projection(schema, params)?;
    let query = RecordQuery {
        filter: crate::query::Maybe::Set(to_filter(schema, filter, conj)?),
        sort: crate::query::Maybe::Set(Some(to_sort(schema, sort)?)),
        limit,
        cursor: opt_string(&args, "cursor")?,
        time_zone: None,
        group_by: GroupByParam::none(),
    };
    Ok(QueryArgs {
        table,
        query,
        fields,
    })
}

/// countRecords 的参数。
pub fn parse_count_args(
    schema: &TableSchema,
    params: Option<&Value>,
) -> Result<(String, Option<FilterGroup>), AppError> {
    let args = arg_object(params)?;
    let table = want_string(&args, "table")?;
    let filter = args.get("filter").and_then(|v| v.as_array());
    let conj = args.get("conj").and_then(Value::as_str);
    Ok((table, to_filter(schema, filter, conj)?))
}

/// aggregate 的参数。
pub fn parse_aggregate_args(
    schema: &TableSchema,
    params: Option<&Value>,
) -> Result<(String, StatsQuery), AppError> {
    let args = arg_object(params)?;
    let table = want_string(&args, "table")?;
    let items = want_array(&args, "aggregates")?;
    let aggregates = to_aggregates(schema, items)?;
    let group_by = to_group_by(schema, args.get("groupBy"))?;
    let filter = args.get("filter").and_then(|v| v.as_array());
    let conj = args.get("conj").and_then(Value::as_str);
    let q = StatsQuery {
        aggregates,
        group_by: group_by
            .0
            .into_iter()
            .map(crate::stats::GroupByOrId)
            .collect(),
        filter: crate::query::Maybe::Set(to_filter(schema, filter, conj)?),
        time_zone: None,
    };
    Ok((table, q))
}

/// 只有 table 一个参数的几个工具。
pub fn parse_table_arg(params: Option<&Value>) -> Result<String, AppError> {
    let args = arg_object(params)?;
    want_string(&args, "table")
}

/// getRecord 的参数。
pub fn parse_record_arg(params: Option<&Value>) -> Result<(String, Uuid), AppError> {
    let args = arg_object(params)?;
    let table = want_string(&args, "table")?;
    let raw = want_string(&args, "recordId")?;
    let id = Uuid::parse_str(&raw).map_err(|_| invalid("recordId", "不是合法的记录 id"))?;
    Ok((table, id))
}

/// 一条记录的字段解析结果。
pub type RecordDataResult = Result<Map<String, Value>, AppError>;

/// createRecords 的参数：`[{字段名: 值}]` → 每条以字段 id 为键的 data。
pub fn parse_create_args(
    schema: &TableSchema,
    params: Option<&Value>,
) -> Result<(String, Vec<RecordDataResult>), AppError> {
    let args = arg_object(params)?;
    let table = want_string(&args, "table")?;
    let items = want_array(&args, "records")?;
    if items.is_empty() {
        return Err(invalid("records", "至少要有一条"));
    }
    if items.len() > MAX_WRITE_BATCH {
        return Err(invalid("records", format!("一次最多 {MAX_WRITE_BATCH} 条")));
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(
            item.as_object()
                .ok_or_else(|| invalid("records", "每一条必须是「字段名 → 值」对象"))
                .and_then(|obj| to_record_data(schema, obj)),
        );
    }
    Ok((table, out))
}

/// updateRecords 的一条。
#[derive(Debug, Clone)]
pub struct UpdateItem {
    pub id: Uuid,
    pub fields: Map<String, Value>,
    pub expected_version: Option<i32>,
}

/// updateRecords 的参数。
pub fn parse_update_args(
    schema: &TableSchema,
    params: Option<&Value>,
) -> Result<(String, Vec<Result<UpdateItem, AppError>>), AppError> {
    let args = arg_object(params)?;
    let table = want_string(&args, "table")?;
    let items = want_array(&args, "records")?;
    if items.is_empty() {
        return Err(invalid("records", "至少要有一条"));
    }
    if items.len() > MAX_WRITE_BATCH {
        return Err(invalid("records", format!("一次最多 {MAX_WRITE_BATCH} 条")));
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(parse_update_item(schema, item));
    }
    Ok((table, out))
}

fn parse_update_item(schema: &TableSchema, item: &Value) -> Result<UpdateItem, AppError> {
    validation::update_item(item)?;
    let obj = item.as_object().ok_or_else(|| {
        invalid(
            "records",
            "每一条必须是 {id, fields, expectedVersion?} 对象",
        )
    })?;
    let raw_id = obj
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("records", "缺少 id"))?;
    let id = Uuid::parse_str(raw_id).map_err(|_| invalid("records", "id 不是合法的记录 id"))?;
    let fields = obj
        .get("fields")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("records", "缺少 fields"))?;
    let expected_version = match obj.get("expectedVersion") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => Some(
            n.as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .ok_or_else(|| invalid("records", "expectedVersion 应为整数"))?,
        ),
        Some(_) => return Err(invalid("records", "expectedVersion 应为整数")),
    };
    Ok(UpdateItem {
        id,
        fields: to_record_data(schema, fields)?,
        expected_version,
    })
}

/// 要删的一条：记录 id 与可选的期望版本。
pub type DeleteItem = (Uuid, Option<i32>);

/// deleteRecords 的参数。
pub fn parse_delete_args(params: Option<&Value>) -> Result<(String, Vec<DeleteItem>), AppError> {
    let args = arg_object(params)?;
    let table = want_string(&args, "table")?;
    let ids = want_array(&args, "recordIds")?;
    if ids.is_empty() {
        return Err(invalid("recordIds", "至少要有一个"));
    }
    if ids.len() > MAX_WRITE_BATCH {
        return Err(invalid(
            "recordIds",
            format!("一次最多 {MAX_WRITE_BATCH} 条"),
        ));
    }
    let versions: Vec<Option<i32>> = match args.get("expectedVersions") {
        None | Some(Value::Null) => vec![None; ids.len()],
        Some(Value::Array(a)) => {
            if a.len() != ids.len() {
                return Err(invalid("expectedVersions", "长度要和 recordIds 一致"));
            }
            a.iter()
                .map(|v| match v {
                    Value::Null => Ok(None),
                    Value::Number(n) => n
                        .as_i64()
                        .and_then(|x| i32::try_from(x).ok())
                        .map(Some)
                        .ok_or_else(|| invalid("expectedVersions", "应为整数")),
                    _ => Err(invalid("expectedVersions", "应为整数")),
                })
                .collect::<Result<_, _>>()?
        }
        Some(_) => return Err(invalid("expectedVersions", "应为数组")),
    };
    let mut out = Vec::with_capacity(ids.len());
    for (i, item) in ids.iter().enumerate() {
        let raw = item
            .as_str()
            .ok_or_else(|| invalid("recordIds", "应为记录 id 字符串"))?;
        let id = Uuid::parse_str(raw).map_err(|_| invalid("recordIds", "不是合法的记录 id"))?;
        out.push((id, versions[i]));
    }
    Ok((table, out))
}
// ───────────── 结果的形状与截断 ─────────────

/// 工具成功的结果（合同 §1.6）：`content[0].text` 是结构化内容的 JSON 字符串。
pub fn ok_result(value: Value) -> Value {
    let text = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [ { "type": "text", "text": text } ],
        "structuredContent": value,
        "isError": false,
    })
}

/// 工具级失败（合同 §1.6）：不进 JSON-RPC error，让模型自己看懂再重试。
pub fn err_result(e: &AppError) -> Value {
    let body = json!({
        "code": e.code.code(),
        "message": e.message,
        "details": e.details,
    });
    let text = body.to_string();
    json!({
        "content": [ { "type": "text", "text": text } ],
        "structuredContent": body,
        "isError": true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::{Choice, FieldOptions, NewField};

    fn field(n: u8, name: &str, ty: FieldType, options: Option<FieldOptions>) -> FieldDef {
        FieldDef::validate_new(NewField {
            table_id: Uuid::nil(),
            id: Uuid::from_u128(u128::from(n)),
            name: name.to_string(),
            ty,
            options,
            is_required: false,
            default_value: None,
            description: None,
            position: i64::from(n),
        })
        .unwrap()
    }

    fn schema() -> TableSchema {
        let choices = FieldOptions::Select {
            choices: vec![
                Choice {
                    id: "a1b2c3d4".into(),
                    name: "待办".into(),
                    color: None,
                },
                Choice {
                    id: "e5f6a7b8".into(),
                    name: "完成".into(),
                    color: None,
                },
            ],
        };
        TableSchema::new(
            Uuid::nil(),
            vec![
                field(1, "标题", FieldType::SingleLineText, None),
                field(2, "金额", FieldType::Number, None),
                field(3, "状态", FieldType::SingleSelect, Some(choices.clone())),
                field(4, "标签", FieldType::MultiSelect, Some(choices)),
                field(5, "已付", FieldType::Checkbox, None),
                field(6, "日期", FieldType::Date, None),
                field(7, "编号", FieldType::AutoNumber, None),
            ],
        )
    }

    /// 测试里把 json! 临时值直接当参数传：临时值活到语句结束，够用。
    macro_rules! args {
        ($v:expr) => {
            Some(&$v)
        };
    }

    #[test]
    fn parses_and_rejects_json() {
        let ok = Request::parse(br#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#).unwrap();
        assert_eq!(ok.method, "ping");
        assert_eq!(ok.id, Some(json!(7)));
        assert!(!ok.is_notification());

        let note =
            Request::parse(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).unwrap();
        assert!(note.is_notification());

        assert_eq!(Request::parse(b"{oops").unwrap_err().code, -32700);
        assert_eq!(Request::parse(b"[1,2]").unwrap_err().code, -32600);
        assert_eq!(Request::parse(br#"{"id":3}"#).unwrap_err().code, -32600);
    }

    #[test]
    fn negotiates_protocol_version() {
        assert_eq!(negotiate_version(Some("2025-06-18")), "2025-06-18");
        assert_eq!(negotiate_version(Some("2026-07-28")), LATEST_LEGACY_VERSION);
        assert_eq!(negotiate_version(Some("1999-01-01")), LATEST_LEGACY_VERSION);
        assert_eq!(negotiate_version(None), LATEST_LEGACY_VERSION);
        let r = initialize_result(Some("2025-11-25"));
        assert_eq!(r["protocolVersion"], "2025-11-25");
        assert_eq!(r["serverInfo"]["name"], "mtable");
    }

    #[test]
    fn tool_list_is_well_formed() {
        let list = tools_list();
        let arr = list.as_array().unwrap();
        assert_eq!(arr.len(), TOOLS.len());
        for (i, tool) in arr.iter().enumerate() {
            assert_eq!(tool["name"], TOOLS[i]);
            assert!(tool["description"].as_str().is_some_and(|s| !s.is_empty()));
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert!(tool["inputSchema"]["properties"].is_object());
            assert!(tool["inputSchema"]["required"].is_array());
        }
        // 写工具必须带 table 与记录参数
        let create = &arr[8];
        assert_eq!(create["name"], "createRecords");
        assert_eq!(
            create["inputSchema"]["required"],
            json!(["table", "records"])
        );
        assert!(needs_write("createRecords") && needs_write("deleteRecords"));
        assert!(!needs_write("queryRecords"));
    }

    #[test]
    fn maps_field_names_to_ids() {
        let s = schema();
        assert_eq!(find_field(&s, "金额").unwrap().id, Uuid::from_u128(2));
        assert_eq!(
            find_field(&s, &Uuid::from_u128(3).to_string())
                .unwrap()
                .name,
            "状态"
        );
        let e = find_field(&s, "不存在").unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
        assert_eq!(e.details.unwrap()["reason"], "field_unknown");
    }

    #[test]
    fn coerces_choice_names() {
        let s = schema();
        let single = find_field(&s, "状态").unwrap();
        assert_eq!(
            coerce_value(single, json!("完成")).unwrap(),
            json!("e5f6a7b8")
        );
        assert_eq!(
            coerce_value(single, json!("e5f6a7b8")).unwrap(),
            json!("e5f6a7b8")
        );
        assert_eq!(
            coerce_value(single, json!("没有这个"))
                .unwrap_err()
                .details
                .unwrap()["reason"],
            "choice_unknown"
        );

        let multi = find_field(&s, "标签").unwrap();
        assert_eq!(
            coerce_value(multi, json!("待办, 完成")).unwrap(),
            json!(["a1b2c3d4", "e5f6a7b8"])
        );
        assert_eq!(
            coerce_value(multi, json!(["完成"])).unwrap(),
            json!(["e5f6a7b8"])
        );

        // 别的类型原样
        let amount = find_field(&s, "金额").unwrap();
        assert_eq!(coerce_value(amount, json!(12.5)).unwrap(), json!(12.5));
    }

    #[test]
    fn builds_record_data_skipping_readonly() {
        let s = schema();
        let mut fields = Map::new();
        fields.insert("标题".into(), json!("买菜"));
        fields.insert("金额".into(), json!(30));
        fields.insert("状态".into(), json!("待办"));
        fields.insert("编号".into(), json!(999));
        let data = to_record_data(&s, &fields).unwrap();
        assert_eq!(data[&Uuid::from_u128(1).to_string()], json!("买菜"));
        assert_eq!(data[&Uuid::from_u128(2).to_string()], json!(30));
        assert_eq!(data[&Uuid::from_u128(3).to_string()], json!("a1b2c3d4"));
        assert!(
            !data.contains_key(&Uuid::from_u128(7).to_string()),
            "只读字段传了也忽略"
        );

        let mut bad = Map::new();
        bad.insert("没有这个字段".into(), json!(1));
        assert_eq!(
            to_record_data(&s, &bad).unwrap_err().details.unwrap()["reason"],
            "field_unknown"
        );
    }

    #[test]
    fn compiles_simple_filter() {
        let s = schema();
        let filter = vec![
            json!({"field":"状态","op":"eq","value":"待办"}),
            json!({"field":"金额","op":"gte","value":100}),
        ];
        let g = to_filter(&s, Some(&filter), Some("and")).unwrap().unwrap();
        assert_eq!(g.conj, Conj::And);
        assert_eq!(g.children.len(), 2);
        let FilterNode::Rule(r0) = &g.children[0] else {
            panic!("应是规则");
        };
        assert_eq!(r0.field_id, Uuid::from_u128(3).to_string());
        assert_eq!(r0.op, FilterOp::Eq);
        assert_eq!(r0.value, Some(json!("a1b2c3d4")));

        // 不认识的算子
        let bad = vec![json!({"field":"金额","op":"contains","value":1})];
        assert_eq!(
            to_filter(&s, Some(&bad), None)
                .unwrap_err()
                .details
                .unwrap()["reason"],
            "op_not_allowed"
        );
        // 缺 value
        let bad = vec![json!({"field":"金额","op":"gte"})];
        assert_eq!(
            to_filter(&s, Some(&bad), None)
                .unwrap_err()
                .details
                .unwrap()["reason"],
            "value_required"
        );
        // 空数组 = 不筛
        assert!(to_filter(&s, Some(&vec![]), None).unwrap().is_none());
    }

    #[test]
    fn parses_query_args_with_limits() {
        let s = schema();
        let a = parse_query_args(
            &s,
            args!(json!({"table":"流水","limit":200,"fields":["标题","金额"],
                        "sort":[{"field":"金额","direction":"desc"}]})),
        )
        .unwrap();
        assert_eq!(a.table, "流水");
        assert_eq!(a.query.limit, Some(200));
        assert_eq!(a.fields.unwrap().len(), 2);
        let sort = a.query.sort.clone().into_opt().unwrap();
        assert_eq!(sort.len(), 1);
        assert_eq!(sort[0].direction, crate::query::Direction::Desc);

        let over = parse_query_args(&s, args!(json!({"table":"流水","limit":201})));
        assert_eq!(over.unwrap_err().code, ErrorCode::ValidationFailed);

        let no_table = parse_query_args(&s, args!(json!({"limit":10})));
        assert_eq!(
            no_table.unwrap_err().details.unwrap()["reason"],
            "value_required"
        );
    }

    #[test]
    fn parses_write_args() {
        let s = schema();
        let (table, items) = parse_create_args(
            &s,
            args!(json!({"table":"流水","records":[
                {"标题":"甲","状态":"完成"},
                {"标题":"乙","金额":5}
            ]})),
        )
        .unwrap();
        assert_eq!(table, "流水");
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].as_ref().unwrap()[&Uuid::from_u128(3).to_string()],
            json!("e5f6a7b8")
        );

        let too_many: Vec<Value> = (0..101).map(|i| json!({"标题": i.to_string()})).collect();
        let e =
            parse_create_args(&s, args!(json!({"table":"流水","records":too_many}))).unwrap_err();
        assert!(e.message.contains("100"));

        let (_, updates) = parse_update_args(
            &s,
            args!(json!({"table":"流水","records":[
                {"id": Uuid::from_u128(9).to_string(), "fields": {"金额": 7}, "expectedVersion": 3}
            ]})),
        )
        .unwrap();
        let update = updates[0].as_ref().unwrap();
        assert_eq!(update.expected_version, Some(3));
        assert_eq!(update.fields[&Uuid::from_u128(2).to_string()], json!(7));

        let (_, deletes) = parse_delete_args(args!(json!({
            "table":"流水","recordIds":[Uuid::from_u128(9).to_string()],
            "expectedVersions":[4]})))
        .unwrap();
        assert_eq!(deletes[0].1, Some(4));

        // 长度不一致要报错
        assert!(
            parse_delete_args(args!(
                json!({"table":"流水","recordIds":[Uuid::from_u128(9).to_string()],
                                           "expectedVersions":[1,2]})
            ))
            .is_err()
        );
    }

    #[test]
    fn parses_aggregate_args() {
        let s = schema();
        let (_, q) = parse_aggregate_args(
            &s,
            args!(
                json!({"table":"流水","aggregates":[{"field":"金额","fn":"sum"}],
                        "groupBy":{"field":"日期","granularity":"month"}})
            ),
        )
        .unwrap();
        assert_eq!(q.aggregates.len(), 1);
        assert_eq!(q.aggregates[0].func, AggFn::Sum);
        assert_eq!(q.group_by.len(), 1);

        // sum 不能用在文本上
        let e = parse_aggregate_args(
            &s,
            args!(json!({"table":"流水","aggregates":[{"field":"标题","fn":"sum"}]})),
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ValidationFailed);
    }

    #[test]
    fn validates_tool_arguments_and_metadata() {
        assert!(
            validate_arguments("queryRecords", Some(&json!({"table":"流水","filter":[]}))).is_ok()
        );
        for args in [
            json!({"table":"流水","filter": {"field":"金额"}}),
            json!({"table":"流水","filer":[]}),
            json!({"table":"流水","conj":"AND"}),
            json!({"table":"流水","sort":[{"field":"金额","direction":"sideways"}]}),
            json!({"table":"流水","limit":201}),
        ] {
            let e = validate_arguments("queryRecords", Some(&args)).unwrap_err();
            assert_eq!(e.details.unwrap()["reason"], "bad_arguments");
        }
        assert!(
            validate_arguments(
                "updateRecords",
                Some(&json!({"table":"流水","records":[{"bad":1}]}))
            )
            .is_ok()
        );
        assert!(
            parse_update_args(
                &schema(),
                Some(&json!({"table":"流水","records":[{"bad":1}]}))
            )
            .unwrap()
            .1[0]
                .is_err()
        );
        assert_eq!(available_tools(false).as_array().unwrap().len(), 8);
        assert_eq!(available_tools(true).as_array().unwrap().len(), 15);
        assert_eq!(tools_list()[4]["annotations"]["readOnlyHint"], true);
        assert_eq!(tools_list()[10]["annotations"]["destructiveHint"], true);
    }

    #[test]
    fn error_result_shape() {
        let e = invalid("filter", "没有这个字段");
        let v = err_result(&e);
        assert_eq!(v["isError"], true);
        assert_eq!(v["structuredContent"]["code"], "VALIDATION_FAILED");
        assert!(
            v["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("没有这个字段")
        );

        let item = ItemError::from_err(
            2,
            &AppError::new(ErrorCode::VersionConflict, "别人先改了")
                .with_details(json!({"currentVersion": 7})),
        );
        assert_eq!(item.reason, "version_conflict");
        assert_eq!(item.current_version, Some(7));
        assert_eq!(item.to_json()["index"], 2);
    }
}

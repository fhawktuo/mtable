//! Streamable HTTP 的新版逐请求元数据校验，兼容旧版握手客户端。

use axum::http::{HeaderMap, StatusCode};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use mt_core::mcp::{self, Request};
use serde_json::{Value, json};

pub struct Fault {
    pub status: StatusCode,
    pub body: Value,
}

fn fault(id: &Value, code: i64, message: &str, data: Option<Value>) -> Fault {
    let mut error = json!({"code": code, "message": message});
    if let Some(data) = data {
        error["data"] = data;
    }
    Fault {
        status: StatusCode::BAD_REQUEST,
        body: json!({"jsonrpc":"2.0", "id":id, "error":error}),
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn header_name_value(raw: &str) -> Option<String> {
    if let Some(encoded) = raw
        .strip_prefix("=?base64?")
        .and_then(|s| s.strip_suffix("?="))
    {
        String::from_utf8(STANDARD.decode(encoded).ok()?).ok()
    } else if raw
        .bytes()
        .all(|b| (0x20..=0x7e).contains(&b) || b == b'\t')
    {
        Some(raw.to_string())
    } else {
        None
    }
}

/// 返回 true 表示新版请求。旧客户端仍可使用原有无状态 initialize 流程。
pub fn validate(headers: &HeaderMap, req: &Request) -> Result<bool, Fault> {
    let id = req.id.as_ref().unwrap_or(&Value::Null);
    let meta = req.params.as_ref().and_then(|p| p.get("_meta"));
    let body_version = meta
        .and_then(|m| m.get("io.modelcontextprotocol/protocolVersion"))
        .and_then(Value::as_str);
    let http_version = header(headers, "mcp-protocol-version");
    let modern = req.method == "server/discover"
        || body_version.is_some_and(|v| v >= mcp::LATEST_PROTOCOL_VERSION)
        || http_version.is_some_and(|v| v >= mcp::LATEST_PROTOCOL_VERSION);
    let requested = body_version.or(http_version);
    if let Some(version) = requested
        && !mcp::PROTOCOL_VERSIONS.contains(&version)
    {
        return Err(fault(
            id,
            -32022,
            "Unsupported protocol version",
            Some(json!({
                "supported": mcp::PROTOCOL_VERSIONS.iter().rev().collect::<Vec<_>>(), "requested": version
            })),
        ));
    }
    if !modern {
        return Ok(false);
    }
    let mismatch = |message: &str| fault(id, -32020, message, None);
    let Some(version) = body_version else {
        return Err(mismatch("Missing protocol version metadata"));
    };
    if http_version != Some(version) || version != mcp::LATEST_PROTOCOL_VERSION {
        return Err(mismatch(
            "MCP-Protocol-Version does not match request metadata",
        ));
    }
    if header(headers, "mcp-method") != Some(req.method.as_str()) {
        return Err(mismatch("Mcp-Method does not match request method"));
    }
    if matches!(
        req.method.as_str(),
        "tools/call" | "resources/read" | "prompts/get"
    ) {
        let expected = req
            .params
            .as_ref()
            .and_then(|p| {
                p.get(if req.method == "resources/read" {
                    "uri"
                } else {
                    "name"
                })
            })
            .and_then(Value::as_str);
        let actual = header(headers, "mcp-name").and_then(header_name_value);
        if expected.is_none() || actual.as_deref() != expected {
            return Err(mismatch("Mcp-Name does not match request name"));
        }
    }
    if !meta
        .and_then(|m| m.get("io.modelcontextprotocol/clientCapabilities"))
        .is_some_and(Value::is_object)
    {
        return Err(fault(
            id,
            -32602,
            "Missing or invalid clientCapabilities metadata",
            None,
        ));
    }
    Ok(true)
}

pub fn complete(mut result: Value) -> Value {
    result["resultType"] = json!("complete");
    result["_meta"] = json!({"io.modelcontextprotocol/serverInfo": {
        "name": "mtable", "version": env!("CARGO_PKG_VERSION")
    }});
    result
}

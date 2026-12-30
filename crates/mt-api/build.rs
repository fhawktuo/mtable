// 从实际 Axum 路由、提取器和 Serde DTO 生成接口文档。
mod openapi_schema;

use openapi_schema::{Sources, arguments, is_type};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
};
use syn::{FnArg, ReturnType, Type, visit::Visit};

fn main() {
    println!("cargo:rerun-if-changed=openapi_overrides.json");
    let overrides: Value = serde_json::from_str(include_str!("openapi_overrides.json")).unwrap();
    let source = fs::read_to_string("src/lib.rs").unwrap();
    let source = source
        .split("let public = Router::new()")
        .nth(1)
        .unwrap()
        .split("let api =")
        .next()
        .unwrap();
    let clean = source
        .lines()
        .map(|l| l.split("//").next().unwrap())
        .collect::<String>();
    let route=regex::Regex::new(r#"let (\w+) = Router::new|\.route\(\s*"([^"]+)"\s*,\s*((?:(?:[\w:]+)\([^()]*\)\s*\.?\s*)+),?\s*\)"#).unwrap();
    let method = regex::Regex::new(r"\b(get|post|put|patch|delete|any)\(([\w:]+)\)").unwrap();
    let mut models = Sources::load(Path::new("src"), "mt_api");
    for package in ["mt-core", "mt-db", "mt-auth", "mt-storage"] {
        models.load_module(
            &Path::new("..").join(package).join("src/lib.rs"),
            &package.replace('-', "_"),
        );
    }
    models
        .schemas
        .extend(overrides["schemas"].as_object().unwrap().clone());
    for (name, ty) in overrides["types"].as_object().unwrap() {
        let raw = ty.as_str().unwrap();
        let (raw, request) = raw
            .strip_suffix(" (input)")
            .map_or((raw, false), |ty| (ty, true));
        let ty = syn::parse_str(raw).unwrap();
        let model = models.schema("mt_api", &ty, request);
        models.schemas.insert(name.clone(), model);
    }

    let mut role = "public";
    let mut entries = vec![];
    let mut operations = serde_json::Map::new();
    let mut seen = 0;
    let mut used = std::collections::BTreeSet::new();
    for cap in route.captures_iter(&clean) {
        if let Some(g) = cap.get(1) {
            role = g.as_str();
            continue;
        }
        let path = cap.get(2).unwrap().as_str();
        let mut methods = method.captures_iter(&cap[3]).peekable();
        assert!(methods.peek().is_some(), "缺少接口方法 {path}");
        seen += 1;
        for m in methods {
            let handler = &m[2];
            let verb = if &m[1] == "any" { "post" } else { &m[1] };
            entries.push(format!("({path:?},{verb:?},{role:?},{handler:?})"));
            if used.insert(handler.to_owned()) {
                let operation = operation(&mut models, handler, &overrides["handlers"][handler]);
                operations.insert(handler.to_owned(), operation);
            }
        }
    }
    assert_eq!(seen, clean.matches(".route(").count(), "接口文档路由有遗漏");
    for handler in overrides["handlers"].as_object().unwrap().keys() {
        assert!(used.contains(handler), "不存在的处理器文档：{handler}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("routes.rs"), format!("&[{}]", entries.join(","))).unwrap();
    fs::write(
        out.join("contracts.json"),
        json!({"operations":operations,"schemas":models.schemas}).to_string(),
    )
    .unwrap();
}

fn operation(sources: &mut Sources, handler: &str, override_doc: &Value) -> Value {
    let module = format!("mt_api::{}", handler.rsplit_once("::").unwrap().0);
    let function = sources.handler(&format!("mt_api::{handler}"));
    let mut result = json!({});
    for arg in &function.sig.inputs {
        let FnArg::Typed(arg) = arg else { continue };
        let Type::Path(ty) = arg.ty.as_ref() else {
            continue;
        };
        let last = ty.path.segments.last().unwrap();
        let args = arguments(&last.arguments);
        let name = last.ident.to_string();
        if matches!(name.as_str(), "Body" | "OptBody" | "Json" | "JsonBody")
            && override_doc["requestBody"].is_null()
        {
            let schema = sources.schema(&module, args[0], true);
            assert!(schema != json!({}), "缺少 {handler} 的请求体模型");
            result["requestBody"] = json!({"required": name != "OptBody","content":{"application/json":{"schema":schema}}});
        }
        if matches!(name.as_str(), "RawBody" | "Request" | "Multipart")
            || name == "Result" && args.first().is_some_and(|ty| is_type(ty, "Multipart"))
        {
            assert!(
                !override_doc["requestBody"].is_null(),
                "缺少 {handler} 的 {name} 请求体文档"
            );
        }
        if name == "Query" {
            result["query"] = sources.schema(&module, args[0], true);
        }
    }
    if !override_doc["requestBody"].is_null() {
        result["requestBody"] = override_doc["requestBody"].clone();
    }
    if !override_doc["query"].is_null() {
        result["query"] = override_doc["query"].clone();
    }
    if !override_doc["responses"].is_null() {
        result["responses"] = override_doc["responses"].clone();
        return result;
    }

    let ReturnType::Type(_, output) = &function.sig.output else {
        panic!("缺少 {handler} 的响应文档");
    };
    let response = if is_type(output, "Result") {
        wrapped(output)
    } else {
        output.as_ref()
    };
    let json_type = if is_type(response, "Json") {
        Some(wrapped(response))
    } else if let Type::Tuple(tuple) = response {
        tuple
            .elems
            .iter()
            .find(|ty| is_type(ty, "Json"))
            .map(wrapped)
    } else {
        None
    };
    let mut statuses = Statuses::default();
    statuses.visit_block(&function.block);
    if statuses.0.is_empty() && json_type.is_some() {
        statuses.0.insert("200");
    }
    assert!(!statuses.0.is_empty(), "缺少 {handler} 的响应状态");
    let mut responses = json!({});
    if let Some(ty) = json_type {
        assert!(!is_type(ty, "Value"), "缺少 {handler} 的 JSON 响应模型");
        let schema = sources.schema(&module, ty, false);
        for status in statuses.0 {
            responses[status] =
                json!({"description":"请求成功","content":{"application/json":{"schema":schema}}});
        }
    } else {
        assert!(is_type(response, "StatusCode"), "缺少 {handler} 的响应模型");
        for status in statuses.0 {
            responses[status] = json!({"description":"请求成功"});
        }
    }
    result["responses"] = responses;
    result
}

fn wrapped(ty: &Type) -> &Type {
    let Type::Path(p) = ty else { unreachable!() };
    arguments(&p.path.segments.last().unwrap().arguments)[0]
}

#[derive(Default)]
struct Statuses(std::collections::BTreeSet<&'static str>);

impl<'ast> Visit<'ast> for Statuses {
    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        let mut parts = node.path.segments.iter().rev();
        if let (Some(code), Some(kind)) = (parts.next(), parts.next())
            && kind.ident == "StatusCode"
        {
            let status = match code.ident.to_string().as_str() {
                "OK" => "200",
                "CREATED" => "201",
                "ACCEPTED" => "202",
                "NO_CONTENT" => "204",
                _ => return,
            };
            self.0.insert(status);
        }
    }
}

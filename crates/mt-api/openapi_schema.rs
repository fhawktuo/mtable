//! Generates schemas for the Serde types used directly by our Axum handlers.
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, fs, path::Path};
use syn::{Attribute, Fields, GenericArgument, Item, PathArguments, Type, UseTree};

#[derive(Default)]
pub struct Sources {
    files: BTreeMap<String, Module>,
    pub schemas: Map<String, Value>,
}

#[derive(Default)]
struct Module {
    imports: BTreeMap<String, Vec<String>>,
    items: BTreeMap<String, Item>,
}

#[derive(Default)]
struct Serde {
    name: Option<String>,
    case: Option<String>,
    fields_case: Option<String>,
    tag: Option<String>,
    content: Option<String>,
    untagged: bool,
    default: bool,
    skip: bool,
    flatten: bool,
    optional: bool,
    deny_unknown: bool,
}

fn serde(attrs: &[Attribute], request: bool) -> Serde {
    let mut result = Serde::default();
    for attr in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        attr.parse_nested_meta(|meta| {
            let key = meta.path.get_ident().unwrap().to_string();
            let mut value = None;
            if meta.input.peek(syn::Token![=]) {
                value = Some(meta.value()?.parse::<syn::LitStr>()?.value());
            } else if meta.input.peek(syn::token::Paren) {
                meta.parse_nested_meta(|inner| {
                    let v = inner.value()?.parse::<syn::LitStr>()?.value();
                    if inner
                        .path
                        .is_ident(if request { "deserialize" } else { "serialize" })
                    {
                        value = Some(v);
                    }
                    Ok(())
                })?;
            }
            match key.as_str() {
                "rename" => result.name = value,
                "rename_all" => result.case = value,
                "rename_all_fields" => result.fields_case = value,
                "tag" => result.tag = value,
                "content" => result.content = value,
                "untagged" => result.untagged = true,
                "default" => result.default = true,
                "deny_unknown_fields" => result.deny_unknown = true,
                "flatten" => result.flatten = true,
                "skip" => result.skip = true,
                "skip_serializing" if !request => result.skip = true,
                "skip_deserializing" if request => result.skip = true,
                "skip_serializing_if" if !request => result.optional = true,
                _ => {}
            }
            Ok(())
        })
        .unwrap_or_else(|e| panic!("Serde 属性无法读取: {e}"));
    }
    result
}

fn rename(name: &str, case: Option<&str>, variant: bool) -> String {
    let mut words = name.trim_start_matches("r#").to_owned();
    if variant {
        let mut snake = String::new();
        for (i, c) in words.chars().enumerate() {
            if i != 0 && c.is_ascii_uppercase() {
                snake.push('_');
            }
            snake.push(c.to_ascii_lowercase());
        }
        words = snake;
    }
    let name = name.trim_start_matches("r#");
    match case {
        Some("lowercase") => name.to_ascii_lowercase(),
        Some("UPPERCASE") => name.to_ascii_uppercase(),
        Some("snake_case") => words,
        Some("SCREAMING_SNAKE_CASE") => words.to_ascii_uppercase(),
        Some("kebab-case") => words.replace('_', "-"),
        Some("SCREAMING-KEBAB-CASE") => words.replace('_', "-").to_ascii_uppercase(),
        Some("camelCase" | "PascalCase") => words
            .split('_')
            .enumerate()
            .map(|(i, p)| {
                if i == 0 && case == Some("camelCase") {
                    return p.to_owned();
                }
                let mut chars = p.chars();
                chars
                    .next()
                    .map(|ch| ch.to_ascii_uppercase().to_string() + chars.as_str())
                    .unwrap_or_default()
            })
            .collect(),
        _ => name.to_owned(),
    }
}

fn imports(out: &mut BTreeMap<String, Vec<String>>, prefix: Vec<String>, tree: &UseTree) {
    match tree {
        UseTree::Path(p) => {
            let mut prefix = prefix;
            prefix.push(p.ident.to_string());
            imports(out, prefix, &p.tree);
        }
        UseTree::Group(g) => g.items.iter().for_each(|t| imports(out, prefix.clone(), t)),
        UseTree::Name(n) => {
            let mut path = prefix;
            let name = n.ident.to_string();
            if name == "self" {
                if let Some(last) = path.last().cloned() {
                    out.insert(last, path);
                }
            } else {
                path.push(name.clone());
                out.insert(name, path);
            }
        }
        UseTree::Rename(n) => {
            let mut path = prefix;
            if n.ident != "self" {
                path.push(n.ident.to_string());
            }
            out.insert(n.rename.to_string(), path);
        }
        UseTree::Glob(_) => {}
    }
}

impl Sources {
    pub fn load(root: &Path, module: &str) -> Self {
        let mut result = Self::default();
        result.load_module(&root.join("lib.rs"), module);
        result
    }

    pub fn load_module(&mut self, file: &Path, module: &str) {
        println!("cargo:rerun-if-changed={}", file.display());
        let content = fs::read_to_string(file).unwrap();
        let children = if matches!(file.file_stem().unwrap().to_str(), Some("lib" | "mod")) {
            file.parent().unwrap().to_owned()
        } else {
            file.with_extension("")
        };
        self.index(syn::parse_file(&content).unwrap().items, &children, module);
    }

    fn index(&mut self, items: Vec<Item>, children: &Path, module: &str) {
        let mut current = Module::default();
        for item in items {
            let name = match &item {
                Item::Use(item) => {
                    imports(&mut current.imports, vec![], &item.tree);
                    continue;
                }
                Item::Mod(item) => {
                    let name = item.ident.to_string();
                    let child = format!("{module}::{name}");
                    if let Some((_, items)) = &item.content {
                        if name != "tests" {
                            self.index(items.clone(), &children.join(&name), &child);
                        }
                    } else {
                        let direct = children.join(format!("{name}.rs"));
                        let sub = children.join(&name).join("mod.rs");
                        if direct.is_file() {
                            self.load_module(&direct, &child);
                        } else if sub.is_file() {
                            self.load_module(&sub, &child);
                        }
                    }
                    continue;
                }
                Item::Struct(s) => &s.ident,
                Item::Enum(e) => &e.ident,
                Item::Type(t) => &t.ident,
                Item::Fn(f) => &f.sig.ident,
                _ => continue,
            };
            current.items.insert(name.to_string(), item);
        }
        self.files.insert(module.to_owned(), current);
    }

    pub fn handler(&self, name: &str) -> syn::ItemFn {
        let (module, function) = name.rsplit_once("::").unwrap();
        let Item::Fn(item) = &self.files[module].items[function] else {
            unreachable!()
        };
        item.clone()
    }

    fn resolve(&self, module: &str, path: &[String]) -> Option<(String, Item)> {
        let mut expanded = self
            .files
            .get(module)?
            .imports
            .get(&path[0])
            .cloned()
            .unwrap_or_else(|| vec![path[0].clone()]);
        expanded.extend_from_slice(&path[1..]);
        let name = expanded.pop()?;
        let mut parent = if expanded.first().is_some_and(|p| p == "crate") {
            expanded.remove(0);
            vec![module.split("::").next()?.to_owned()]
        } else if expanded.first().is_some_and(|p| p.starts_with("mt_")) {
            vec![]
        } else {
            let mut parts: Vec<_> = module.split("::").map(str::to_owned).collect();
            if expanded.first().is_some_and(|p| p == "self") {
                expanded.remove(0);
            }
            while expanded.first().is_some_and(|p| p == "super") {
                expanded.remove(0);
                parts.pop();
            }
            parts
        };
        parent.extend(expanded);
        let parent = parent.join("::");
        if let Some(item) = self.files.get(&parent).and_then(|m| m.items.get(&name)) {
            return Some((format!("{parent}::{name}"), item.clone()));
        }
        // 支持 lib.rs 中对其他模块类型的再导出，例如 mt_db::Page。
        if let Some(m) = self.files.get(&parent).filter(|_| parent != module)
            && m.imports.contains_key(&name)
        {
            return self.resolve(&parent, &[name]);
        }
        None
    }

    pub fn schema(&mut self, module: &str, ty: &Type, request: bool) -> Value {
        self.type_schema(module, ty, request, &BTreeMap::new())
    }

    fn type_schema(
        &mut self,
        module: &str,
        ty: &Type,
        request: bool,
        vars: &BTreeMap<String, Value>,
    ) -> Value {
        let p = match ty {
            Type::Reference(ty) => return self.type_schema(module, &ty.elem, request, vars),
            Type::Slice(ty) => {
                return json!({"type":"array", "items":self.type_schema(module, &ty.elem, request, vars)});
            }
            Type::Array(ty) => {
                return json!({"type":"array", "items":self.type_schema(module, &ty.elem, request, vars)});
            }
            Type::Tuple(ty) if ty.elems.is_empty() => return json!({"type":"null"}),
            Type::Tuple(ty) => {
                return tuple(
                    ty.elems
                        .iter()
                        .map(|item| self.type_schema(module, item, request, vars))
                        .collect(),
                );
            }
            Type::Path(p) => p,
            _ => panic!("未识别的 OpenAPI 类型: {}", quote::quote!(#ty)),
        };
        let last = p.path.segments.last().unwrap();
        let name = last.ident.to_string();
        let args = arguments(&last.arguments);
        if let Some(schema) = vars.get(&name) {
            return schema.clone();
        }
        match name.as_str() {
            "Value" | "JsonValue" => json!({}),
            "Uuid" => json!({"type":"string","format":"uuid"}),
            "DateTime" => json!({"type":"string","format":"date-time"}),
            "NaiveDate" => json!({"type":"string","format":"date"}),
            "NaiveTime" => json!({"type":"string","format":"time"}),
            "String" | "str" | "Tz" | "SmolStr" => json!({"type":"string"}),
            "bool" => json!({"type":"boolean"}),
            "i8" | "i16" | "i32" | "i64" | "isize" => json!({"type":"integer"}),
            "u8" | "u16" | "u32" | "u64" | "usize" => json!({"type":"integer","minimum":0}),
            "f32" | "f64" => json!({"type":"number"}),
            "Option" | "Maybe" => {
                json!({"anyOf":[self.type_schema(module,args[0],request,vars),{"type":"null"}]})
            }
            "Vec" | "HashSet" | "BTreeSet" => {
                json!({"type":"array","items":self.type_schema(module,args[0],request,vars)})
            }
            "Box" | "Arc" | "Cow" => self.type_schema(module, args[0], request, vars),
            "HashMap" | "BTreeMap" | "IndexMap" | "Map" => {
                json!({"type":"object","additionalProperties":self.type_schema(module,args[1],request,vars)})
            }
            _ => {
                let path: Vec<_> = p
                    .path
                    .segments
                    .iter()
                    .map(|seg| seg.ident.to_string())
                    .collect();
                let (qualified, item) = self.resolve(module, &path).unwrap_or_else(|| {
                    panic!("{module} 中未识别的 OpenAPI 类型: {}", quote::quote!(#ty))
                });
                let (owner, _) = qualified.rsplit_once("::").unwrap();
                let params = match &item {
                    Item::Struct(item) => &item.generics,
                    Item::Enum(item) => &item.generics,
                    Item::Type(item) => &item.generics,
                    _ => panic!("OpenAPI 类型 {qualified} 不是结构体、枚举或类型别名"),
                };
                let vars: BTreeMap<_, _> = params
                    .type_params()
                    .zip(args)
                    .map(|(param, arg)| {
                        (
                            param.ident.to_string(),
                            self.type_schema(module, arg, request, vars),
                        )
                    })
                    .collect();
                if !vars.is_empty() {
                    return self.item_schema(owner, &item, request, &vars);
                }
                let key = format!(
                    "{}{}",
                    qualified.replace("::", "."),
                    if request { ".input" } else { "" }
                );
                if !self.schemas.contains_key(&key) {
                    self.schemas.insert(key.clone(), Value::Null);
                    let shape = self.item_schema(owner, &item, request, &vars);
                    self.schemas.insert(key.clone(), shape);
                }
                json!({"$ref":format!("#/components/schemas/{key}")})
            }
        }
    }

    fn item_schema(
        &mut self,
        module: &str,
        item: &Item,
        request: bool,
        vars: &BTreeMap<String, Value>,
    ) -> Value {
        match item {
            Item::Type(alias) => self.type_schema(module, &alias.ty, request, vars),
            Item::Struct(item) => {
                let meta = serde(&item.attrs, request);
                self.fields(module, &item.fields, request, vars, &meta)
            }
            Item::Enum(item) => {
                let m = serde(&item.attrs, request);
                let shapes = item
                    .variants
                    .iter()
                    .filter_map(|variant| {
                        let attr = serde(&variant.attrs, request);
                        if attr.skip {
                            return None;
                        }
                        let name = attr.name.unwrap_or_else(|| {
                            rename(&variant.ident.to_string(), m.case.as_deref(), true)
                        });
                        let tags = m.tag.as_ref().map(|tag| {
                            object(
                                Map::from_iter([(tag.clone(), json!({"const":name}))]),
                                vec![tag.clone()],
                            )
                        });
                        if matches!(variant.fields, Fields::Unit) {
                            return Some(if m.untagged || attr.untagged {
                                json!({"type":"null"})
                            } else {
                                tags.unwrap_or_else(|| json!({"type":"string","const":name}))
                            });
                        }
                        let fields = self.fields(
                            module,
                            &variant.fields,
                            request,
                            vars,
                            &Serde {
                                case: attr.case.or_else(|| m.fields_case.clone()),
                                ..Default::default()
                            },
                        );
                        Some(if m.untagged || attr.untagged {
                            fields
                        } else if let Some(tag) = tags {
                            let body = if let Some(content) = &m.content {
                                object(
                                    Map::from_iter([(content.clone(), fields)]),
                                    vec![content.clone()],
                                )
                            } else {
                                fields
                            };
                            json!({"allOf":[tag,body]})
                        } else {
                            object(Map::from_iter([(name.clone(), fields)]), vec![name])
                        })
                    })
                    .collect::<Vec<_>>();
                json!({"anyOf":shapes})
            }
            _ => unreachable!(),
        }
    }

    fn fields(
        &mut self,
        module: &str,
        fields: &Fields,
        request: bool,
        vars: &BTreeMap<String, Value>,
        parent: &Serde,
    ) -> Value {
        match fields {
            Fields::Named(fields) => {
                let mut props = Map::new();
                let mut required = vec![];
                let mut flattened = vec![];
                for f in &fields.named {
                    let attr = serde(&f.attrs, request);
                    if attr.skip {
                        continue;
                    }
                    let shape = self.type_schema(module, &f.ty, request, vars);
                    if attr.flatten {
                        flattened.push(shape);
                        continue;
                    }
                    let key = attr.name.unwrap_or_else(|| {
                        rename(
                            &f.ident.as_ref().unwrap().to_string(),
                            parent.case.as_deref(),
                            false,
                        )
                    });
                    if !(attr.optional
                        || request && (parent.default || attr.default || is_type(&f.ty, "Option")))
                    {
                        required.push(key.clone());
                    }
                    props.insert(key, shape);
                }
                let mut own = object(props, required);
                if request && parent.deny_unknown && flattened.is_empty() {
                    own["additionalProperties"] = json!(false);
                }
                if flattened.is_empty() {
                    own
                } else {
                    flattened.push(own);
                    json!({"allOf":flattened})
                }
            }
            Fields::Unnamed(fields) => {
                let types: Vec<_> = fields
                    .unnamed
                    .iter()
                    .map(|f| self.type_schema(module, &f.ty, request, vars))
                    .collect();
                if types.len() == 1 {
                    types.into_iter().next().unwrap()
                } else {
                    tuple(types)
                }
            }
            Fields::Unit => json!({"type":"null"}),
        }
    }
}

pub fn arguments(args: &PathArguments) -> Vec<&Type> {
    match args {
        PathArguments::AngleBracketed(args) => args
            .args
            .iter()
            .filter_map(|v| match v {
                GenericArgument::Type(ty) => Some(ty),
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

pub fn is_type(ty: &Type, name: &str) -> bool {
    matches!(ty, Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == name))
}

fn object(properties: Map<String, Value>, required: Vec<String>) -> Value {
    if required.is_empty() {
        json!({"type":"object","properties":properties})
    } else {
        json!({"type":"object","properties":properties,"required":required})
    }
}

fn tuple(items: Vec<Value>) -> Value {
    json!({"type":"array", "minItems":items.len(), "maxItems":items.len(), "prefixItems":items})
}

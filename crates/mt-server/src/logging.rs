//! 进程日志（方案 docs/LLM调用数据与日志方案.md §4.2 a）：
//! [ ]MT_LOG_FORMAT=text|json]，默认 text。json 时一行一个对象：timestamp / level 在顶层，
//! 当前 span 的字段（request_id、method、path、user_id、run_id…）和事件字段都拍平到顶层，字段名 snake_case。
//! tracing-subscriber 自带的 json 把 span 字段嵌在 "span" 下，Docker / Loki 里不好查，所以事件格式自己写。
use std::fmt;

use serde_json::{Map, Value, json};
use tracing::{
    Event, Subscriber,
    field::{Field, Visit},
};
use tracing_subscriber::{
    EnvFilter,
    fmt::{FmtContext, FormatEvent, FormatFields, FormattedFields, format::Writer},
    registry::LookupSpan,
};

/// 一行 JSON：`"timestamp","level", …span 字段, …事件字段`；同名时内层 span 覆盖外层、事件覆盖 span。
#[derive(Default, Clone, Copy)]
struct FlatJson;

impl<S, N> FormatEvent<S, N> for FlatJson
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut out = Map::new();
        out.insert(
            "timestamp".into(),
            json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        );
        out.insert("level".into(), json!(event.metadata().level().to_string()));
        if let Some(scope) = ctx.event_scope() {
            for span in scope.from_root() {
                let ext = span.extensions();
                if let Some(fields) = ext.get::<FormattedFields<N>>() {
                    merge(&mut out, fields.as_str());
                }
            }
        }
        let mut fields = Collect(out);
        event.record(&mut fields);
        // serde_json 序列化 Map 不会失败；真失败了就写一行降级的
        let mut line =
            serde_json::to_string(&Value::Object(fields.0)).unwrap_or_else(|_| "{}".into());
        line.push('\n');
        writer.write_str(&line)
    }
}

/// 把一段 JSON 对象并进 out，跳过 span 的 name（没有信息量）。
fn merge(out: &mut Map<String, Value>, text: &str) {
    if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(text) {
        for (k, v) in m {
            if k != "name" {
                out.insert(k, v);
            }
        }
    }
}

/// 事件字段收进一个 JSON 对象；%x（Display）进来的值按 Debug 打出来就是原样文本。
struct Collect(Map<String, Value>);

impl Visit for Collect {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().into(), json!(value));
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0.insert(field.name().into(), json!(value));
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0.insert(field.name().into(), json!(value));
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0.insert(field.name().into(), json!(value));
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.0.insert(field.name().into(), json!(value));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0
            .insert(field.name().into(), json!(format!("{value:?}")));
    }
}

/// RUST_LOG 过滤（默认 info,sqlx=warn）+ MT_LOG_FORMAT 选格式。
pub fn init() {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn"));
    let json = std::env::var("MT_LOG_FORMAT")
        .map(|v| v.eq_ignore_ascii_case("json"))
        .unwrap_or(false);
    if json {
        tracing_subscriber::fmt()
            .json()
            .flatten_event(true)
            .event_format(FlatJson)
            .with_env_filter(filter)
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(false)
            .init();
    }
}

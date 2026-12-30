//! 仪表盘（合同 §2.7）：Base 下与表平级的独立资源。这里只放形状与校验，不碰库。
//!
//! - 布局是 12 栅格；组件是否重叠服务端不管，前端整理好再整份 PUT。
//! - 组件的数据源 source 是按组件类型区分的对象：写入时校验形状，算数据时再按源表的 schema 校验引用。

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::agg_formula::AggFormula;
use crate::error::AppError;
use crate::field::{FieldDef, FieldType, invalid};
use crate::query::{FilterGroup, Maybe, SortItem};
use crate::record::TableSchema;
use crate::stats::{Aggregate, Granularity, GroupBy, GroupByOrId, is_date_like};

/// 12 栅格。
pub const GRID_COLS: i64 = 12;
/// 组件最大高度（行数）。
pub const MAX_WIDGET_H: i64 = 40;
pub const MAX_WIDGET_TITLE: usize = 200;
/// 文本块最多多少字。
pub const MAX_TEXT_WIDGET: usize = 20_000;
/// 图表最多取多少个点；日期粒度时忽略（按区间补齐）。
pub const MAX_CHART_POINTS: u64 = 200;
pub const DEFAULT_CHART_POINTS: u64 = 50;
/// 表格组件最多多少行。
pub const MAX_TABLE_ROWS: u64 = 100;
pub const DEFAULT_TABLE_ROWS: u64 = 10;

/// 组件种类。传输名是小写（hbar 不是 hBar）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WidgetType {
    Gauge,
    Funnel,
    Radar,
    Scatter,
    Metric,
    Bar,
    HBar,
    Pie,
    Line,
    Area,
    Table,
    Pivot,
    Text,
}

impl WidgetType {
    pub fn as_str(self) -> &'static str {
        match self {
            WidgetType::Gauge => "gauge",
            WidgetType::Funnel => "funnel",
            WidgetType::Radar => "radar",
            WidgetType::Scatter => "scatter",
            WidgetType::Metric => "metric",
            WidgetType::Bar => "bar",
            WidgetType::HBar => "hbar",
            WidgetType::Pie => "pie",
            WidgetType::Line => "line",
            WidgetType::Area => "area",
            WidgetType::Table => "table",
            WidgetType::Pivot => "pivot",
            WidgetType::Text => "text",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            WidgetType::Gauge,
            WidgetType::Funnel,
            WidgetType::Radar,
            WidgetType::Scatter,
            WidgetType::Metric,
            WidgetType::Bar,
            WidgetType::HBar,
            WidgetType::Pie,
            WidgetType::Line,
            WidgetType::Area,
            WidgetType::Table,
            WidgetType::Pivot,
            WidgetType::Text,
        ]
        .into_iter()
        .find(|t| t.as_str() == s)
    }

    /// 这种组件的数据源长什么样（校验形状用）。
    fn source_kind(self) -> SourceKind {
        match self {
            WidgetType::Gauge | WidgetType::Metric => SourceKind::Metric,
            WidgetType::Funnel
            | WidgetType::Radar
            | WidgetType::Bar
            | WidgetType::Pie
            | WidgetType::HBar => SourceKind::Chart { dated: false },
            WidgetType::Line | WidgetType::Area => SourceKind::Chart { dated: true },
            WidgetType::Scatter | WidgetType::Table => SourceKind::Table,
            WidgetType::Pivot => SourceKind::Pivot,
            WidgetType::Text => SourceKind::Text,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    Metric,
    Chart { dated: bool },
    Table,
    Pivot,
    Text,
}

/// 12 栅格里的位置。省略时用 x 0、y 0、w 6、h 8。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Layout {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

impl Default for Layout {
    fn default() -> Self {
        Layout {
            x: 0,
            y: 0,
            w: 6,
            h: 8,
        }
    }
}

impl Layout {
    /// x 0–11、w 1–12 且 x + w 不超过 12、y 不小于 0、h 1–40。
    pub fn validate(&self, field: &str) -> Result<(), AppError> {
        let ok = (0..GRID_COLS).contains(&self.x)
            && (1..=GRID_COLS).contains(&self.w)
            && self.x + self.w <= GRID_COLS
            && self.y >= 0
            && (1..=MAX_WIDGET_H).contains(&self.h);
        if ok {
            Ok(())
        } else {
            Err(invalid(
                field,
                format!(
                    "布局越界：x 0–{}、w 1–{} 且 x+w ≤ {}、y ≥ 0、h 1–{}",
                    GRID_COLS - 1,
                    GRID_COLS,
                    GRID_COLS,
                    MAX_WIDGET_H
                ),
            ))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dashboard {
    pub id: Uuid,
    pub base_id: Uuid,
    pub name: String,
    pub position: i64,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "crate::time::ts_ms")]
    pub updated_at: DateTime<Utc>,
}

pub const MAX_DASHBOARD_NAME: usize = 100;

fn clean_dashboard_name(raw: &str) -> Result<String, AppError> {
    let s = raw.trim();
    if s.is_empty() || s.chars().count() > MAX_DASHBOARD_NAME {
        return Err(invalid("name", format!("名称 1–{MAX_DASHBOARD_NAME} 字")));
    }
    Ok(s.to_string())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateDashboard {
    pub name: String,
}

impl CreateDashboard {
    pub fn validate(self) -> Result<String, AppError> {
        clean_dashboard_name(&self.name)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchDashboard {
    #[serde(default)]
    pub name: Maybe<String>,
}

impl PatchDashboard {
    pub fn apply_name(&self, current: &str) -> Result<String, AppError> {
        match &self.name {
            Maybe::Skip => Ok(current.to_string()),
            Maybe::Set(v) => clean_dashboard_name(v.as_deref().unwrap_or_default()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Widget {
    pub id: Uuid,
    pub dashboard_id: Uuid,
    #[serde(rename = "type")]
    pub ty: WidgetType,
    pub title: String,
    pub source: Value,
    pub layout: Layout,
    #[serde(with = "crate::time::ts_ms")]
    pub created_at: DateTime<Utc>,
    #[serde(with = "crate::time::ts_ms")]
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateWidget {
    #[serde(rename = "type")]
    pub ty: WidgetType,
    #[serde(default)]
    pub title: Option<String>,
    pub source: Value,
    #[serde(default)]
    pub layout: Option<Layout>,
}

fn clean_widget_title(raw: &str) -> Result<String, AppError> {
    let s = raw.trim();
    if s.chars().count() > MAX_WIDGET_TITLE {
        return Err(invalid(
            "title",
            format!("组件标题最多 {MAX_WIDGET_TITLE} 字"),
        ));
    }
    Ok(s.to_string())
}

impl CreateWidget {
    /// 标题、数据源（形状合法）、布局。
    pub fn build(self) -> Result<(WidgetType, String, Value, Layout), AppError> {
        let title = clean_widget_title(self.title.as_deref().unwrap_or_default())?;
        WidgetSource::parse(self.ty, &self.source)?;
        let layout = self.layout.unwrap_or_default();
        layout.validate("layout")?;
        Ok((self.ty, title, self.source, layout))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchWidget {
    #[serde(default)]
    pub title: Maybe<String>,
    #[serde(default)]
    pub source: Option<Value>,
    #[serde(default)]
    pub layout: Option<Layout>,
}

impl PatchWidget {
    pub fn apply_title(&self, current: &str) -> Result<String, AppError> {
        match &self.title {
            Maybe::Skip => Ok(current.to_string()),
            Maybe::Set(v) => clean_widget_title(v.as_deref().unwrap_or_default()),
        }
    }

    /// 没传 source = Ok(None)（不改）。传了就按组件类型校验形状。
    pub fn apply_source(&self, ty: WidgetType) -> Result<Option<Value>, AppError> {
        match &self.source {
            None => Ok(None),
            Some(v) => WidgetSource::parse(ty, v).map(|_| Some(v.clone())),
        }
    }
}

/// PUT /dashboards/:id/layout 的请求体：必须带上全部组件。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayoutItem {
    pub id: Uuid,
    #[serde(flatten)]
    pub layout: Layout,
}

/// 图表的排序：按聚合值降序（默认）/ 升序 / 标签 / 键。日期粒度时固定按键升序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartSort {
    #[default]
    ValueDesc,
    ValueAsc,
    Label,
    Key,
}

/// 单系列图表的配色（合同 §2.7 `colorMode`）。缺省 `single`，与旧组件一致：柱体同一个主题色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ColorMode {
    #[default]
    Single,
    /// 分类轴每一类一个调色板色（有选项色的分组仍用选项色）
    Category,
    /// 同一个色的深浅按值渐变，值越大越深
    Gradient,
    /// 只给最大的一根上色，其余用浅灰
    Highlight,
}

/// 图表的一个点（合同 §2.7 Point）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Point {
    pub key: Option<String>,
    pub label: Option<String>,
    pub color: Option<String>,
    /// 选中这个点的筛选规则，下钻用。
    pub filter: Option<crate::query::FilterRule>,
    pub count: i64,
    /// 该组的聚合值：数字或 ISO 时间文本；无定义为 null。
    pub agg: Option<Value>,
}

/// 解析后的数据源（内部用；对外只出现 source 的原始 JSON）。
#[derive(Debug, Clone, PartialEq)]
pub enum WidgetSource {
    Metric {
        table_id: Uuid,
        filter: Option<FilterGroup>,
        aggregate: MetricAggregate,
    },
    Chart {
        table_id: Uuid,
        filter: Option<FilterGroup>,
        group_by: GroupBy,
        series_by: Vec<GroupBy>,
        aggregate: Aggregate,
        additional_aggregates: Vec<Aggregate>,
        sort: Option<ChartSort>,
        limit: Option<u64>,
        from: Option<String>,
        to: Option<String>,
        color_mode: Option<ColorMode>,
        /// 调色板颜色键（见 [crate::field::PALETTE]），作为 single / gradient 的主色
        color: Option<String>,
    },
    Table {
        table_id: Uuid,
        filter: Option<FilterGroup>,
        field_ids: Vec<Uuid>,
        scatter: bool,
        scatter_group_field_id: Option<Uuid>,
        sort: Vec<SortItem>,
        limit: Option<u64>,
    },
    Pivot {
        table_id: Uuid,
        filter: Option<FilterGroup>,
        row_field_id: Uuid,
        col_field_id: Uuid,
        col_granularity: Option<Granularity>,
        aggregate: Aggregate,
    },
    Text {
        text: String,
    },
}

/// 指标卡的汇总：单个字段的汇总，或由多个汇总项组成的公式（见 [crate::agg_formula]）。
#[derive(Debug, Clone, PartialEq)]
pub enum MetricAggregate {
    Simple(Aggregate),
    Formula(AggFormula),
}

impl MetricAggregate {
    /// 公式里的汇总项（单字段汇总就是它自己）。
    pub fn aggregates(&self) -> &[Aggregate] {
        match self {
            Self::Simple(a) => std::slice::from_ref(a),
            Self::Formula(f) => f.aggregates(),
        }
    }
}

/// 合同里 aggregate 的两种写法：`{fieldId, fn}` 或 `{expr}`。反序列化只做分派，
/// 公式语法留到 [MetricAggregateSrc::parse] 再查，错误才能指到 source.aggregate.expr。
#[derive(Debug, Clone, PartialEq)]
enum MetricAggregateSrc {
    Simple(Aggregate),
    Expr(String),
}

impl<'de> Deserialize<'de> for MetricAggregateSrc {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        if v.get("expr").is_some() {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct ExprSrc {
                expr: String,
            }
            let src = ExprSrc::deserialize(v).map_err(<D::Error as serde::de::Error>::custom)?;
            return Ok(Self::Expr(src.expr));
        }
        Ok(Self::Simple(
            Aggregate::deserialize(v).map_err(<D::Error as serde::de::Error>::custom)?,
        ))
    }
}

impl MetricAggregateSrc {
    fn parse(self) -> Result<MetricAggregate, AppError> {
        match self {
            Self::Simple(a) => Ok(MetricAggregate::Simple(a)),
            Self::Expr(source) => AggFormula::parse(&source)
                .map(MetricAggregate::Formula)
                .map_err(|e| invalid("source.aggregate.expr", e)),
        }
    }
}

// 各组件数据源的原始形状（只用来反序列化；键与合同 §2.7 一一对应）
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MetricSrc {
    table_id: Uuid,
    #[serde(default)]
    filter: Option<FilterGroup>,
    aggregate: MetricAggregateSrc,
    min: Option<f64>,
    max: Option<f64>,
    #[serde(default)]
    thresholds: Vec<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChartSrc {
    #[serde(default)]
    stage_order: Vec<String>,
    #[serde(default)]
    axis_ranges: Vec<Option<AxisRange>>,
    table_id: Uuid,
    #[serde(default)]
    filter: Option<FilterGroup>,
    /// 字段 id 或对象都行，与 stats 的 groupBy 一致
    group_by: GroupByOrId,
    #[serde(default)]
    series_by: Vec<GroupBy>,
    aggregate: Aggregate,
    #[serde(default)]
    additional_aggregates: Vec<Aggregate>,
    /// 折线和面积图的展示设置，统计数据仍按原值返回。
    #[serde(default)]
    stacked: bool,
    #[serde(default)]
    sort: Option<ChartSort>,
    #[serde(default)]
    limit: Option<u64>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    color_mode: Option<ColorMode>,
    #[serde(default)]
    color: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AxisRange {
    min: f64,
    max: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TableSrc {
    table_id: Uuid,
    #[serde(default)]
    filter: Option<FilterGroup>,
    #[serde(default)]
    field_ids: Vec<Uuid>,
    scatter_group_field_id: Option<Uuid>,
    #[serde(default)]
    sort: Vec<SortItem>,
    #[serde(default)]
    limit: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PivotSrc {
    table_id: Uuid,
    #[serde(default)]
    filter: Option<FilterGroup>,
    row_field_id: Uuid,
    col_field_id: Uuid,
    #[serde(default)]
    col_granularity: Option<Granularity>,
    aggregate: Aggregate,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TextSrc {
    text: String,
}

impl WidgetSource {
    /// 按组件类型校验 source 的形状（不管字段是否真的存在——那是 validate 的事）。
    pub fn parse(ty: WidgetType, v: &Value) -> Result<Self, AppError> {
        let shape = |e: serde_json::Error| {
            invalid(
                "source",
                format!("不符合 {} 组件的数据源：{e}", ty.as_str()),
            )
        };
        Ok(match ty.source_kind() {
            SourceKind::Metric => {
                let s: MetricSrc = serde_json::from_value(v.clone()).map_err(shape)?;
                let (lo, hi) = (s.min.unwrap_or(0.), s.max.unwrap_or(100.));
                if ty != WidgetType::Gauge
                    && (s.min.is_some() || s.max.is_some() || !s.thresholds.is_empty())
                    || lo >= hi
                    || s.thresholds.len() > 2
                    || s.thresholds.iter().any(|x| *x <= lo || *x >= hi)
                    || s.thresholds.windows(2).any(|x| x[0] >= x[1])
                {
                    return Err(invalid(
                        "source.thresholds",
                        "仪表量程必须递增，最多两个递增阈值且在量程内",
                    ));
                }
                WidgetSource::Metric {
                    table_id: s.table_id,
                    filter: s.filter,
                    aggregate: s.aggregate.parse()?,
                }
            }
            SourceKind::Chart { dated } => {
                let s: ChartSrc = serde_json::from_value(v.clone()).map_err(shape)?;
                if !s.axis_ranges.is_empty()
                    && (ty != WidgetType::Radar
                        || s.axis_ranges.len() != 1 + s.additional_aggregates.len()
                        || s.axis_ranges
                            .iter()
                            .flatten()
                            .any(|r| !r.min.is_finite() || !r.max.is_finite() || r.min >= r.max))
                {
                    return Err(invalid(
                        "source.axisRanges",
                        "雷达轴范围须与指标一一对应，最小值小于最大值",
                    ));
                }
                if !s.stage_order.is_empty()
                    && (ty != WidgetType::Funnel
                        || s.stage_order.len() > 200
                        || s.stage_order
                            .iter()
                            .collect::<std::collections::HashSet<_>>()
                            .len()
                            != s.stage_order.len())
                {
                    return Err(invalid(
                        "source.stageOrder",
                        "漏斗阶段必须唯一且不超过 200 项",
                    ));
                }
                if ty == WidgetType::Funnel
                    && (!s.additional_aggregates.is_empty() || !s.series_by.is_empty())
                    || ty == WidgetType::Radar
                        && (s.additional_aggregates.len() < 2 || !s.series_by.is_empty())
                {
                    return Err(invalid(
                        "source.additionalAggregates",
                        "漏斗仅支持一个指标，雷达需要三个以上指标，两者限一个分组",
                    ));
                }
                if s.stacked && !matches!(ty, WidgetType::Line | WidgetType::Area) {
                    return Err(invalid("source.stacked", "只有折线 / 面积图支持堆叠"));
                }
                if let Some(n) = s.limit
                    && (n == 0 || n > MAX_CHART_POINTS)
                {
                    return Err(invalid(
                        "source.limit",
                        format!("图表点数 1–{MAX_CHART_POINTS}"),
                    ));
                }
                if let (false, Some(k)) = (
                    dated,
                    s.from
                        .as_ref()
                        .map(|_| "from")
                        .or(s.to.as_ref().map(|_| "to")),
                ) {
                    return Err(invalid(
                        &format!("source.{k}"),
                        "只有折线 / 面积图能指定区间",
                    ));
                }
                let group_by = s.group_by.0;
                if s.series_by.len() > 2 {
                    return Err(invalid("source.seriesBy", "最多选择两个系列分组字段"));
                }
                let mut ids = std::collections::HashSet::from([group_by.field_id]);
                for group in &s.series_by {
                    if !ids.insert(group.field_id) {
                        return Err(invalid("source.seriesBy", "分组字段不能重复"));
                    }
                }
                if s.additional_aggregates.len() > 3 {
                    return Err(invalid("source.additionalAggregates", "最多添加三个汇总项"));
                }
                for (i, aggregate) in s.additional_aggregates.iter().enumerate() {
                    if aggregate == &s.aggregate || s.additional_aggregates[..i].contains(aggregate)
                    {
                        return Err(invalid("source.additionalAggregates", "汇总项不能重复"));
                    }
                }
                if dated {
                    // 日期轴可以指定桶范围，普通分类轴不使用日期范围。
                    if group_by.granularity.is_none() && (s.from.is_some() || s.to.is_some()) {
                        return Err(invalid(
                            "source.groupBy.granularity",
                            "指定起止桶键时必须选择日期粒度",
                        ));
                    }
                    let gran = group_by.granularity.unwrap_or_default();
                    for (key, v) in [("from", &s.from), ("to", &s.to)] {
                        if let Some(b) = v
                            && gran.normalize_key(b).is_none()
                        {
                            return Err(invalid(
                                &format!("source.{key}"),
                                format!("不是这种粒度的桶键：{b}"),
                            ));
                        }
                    }
                }
                if let Some(color) = &s.color
                    && !crate::field::is_palette_key(color)
                {
                    return Err(invalid("source.color", "配色必须是调色板里的颜色"));
                }
                let bars = matches!(ty, WidgetType::Bar | WidgetType::HBar);
                if s.color.is_some() && !bars {
                    return Err(invalid("source.color", "只有柱状图 / 条形图支持指定 color"));
                }
                if let Some(mode) = s.color_mode {
                    let multi = !s.series_by.is_empty() || !s.additional_aggregates.is_empty();
                    let reason = match mode {
                        ColorMode::Single => None,
                        _ if multi => Some("多系列图表按系列配色，不能指定 colorMode"),
                        ColorMode::Gradient if !bars => Some("只有柱状图 / 条形图支持渐变配色"),
                        ColorMode::Category | ColorMode::Highlight
                            if !bars && ty != WidgetType::Pie =>
                        {
                            Some("只有柱状图 / 条形图 / 饼图支持按分类或高亮配色")
                        }
                        _ => None,
                    };
                    if let Some(reason) = reason {
                        return Err(invalid("source.colorMode", reason));
                    }
                }
                WidgetSource::Chart {
                    table_id: s.table_id,
                    filter: s.filter,
                    group_by,
                    series_by: s.series_by,
                    aggregate: s.aggregate,
                    additional_aggregates: s.additional_aggregates,
                    sort: s.sort,
                    limit: s.limit,
                    from: s.from,
                    to: s.to,
                    color_mode: s.color_mode,
                    color: s.color,
                }
            }
            SourceKind::Table => {
                let s: TableSrc = serde_json::from_value(v.clone()).map_err(shape)?;
                if s.scatter_group_field_id.is_some() && ty != WidgetType::Scatter {
                    return Err(invalid("source.scatterGroupFieldId", "只用于散点图"));
                }
                if let Some(n) = s.limit
                    && (n == 0 || n > MAX_TABLE_ROWS)
                {
                    return Err(invalid(
                        "source.limit",
                        format!("表格行数 1–{MAX_TABLE_ROWS}"),
                    ));
                }
                WidgetSource::Table {
                    table_id: s.table_id,
                    filter: s.filter,
                    field_ids: s.field_ids,
                    scatter: ty == WidgetType::Scatter,
                    scatter_group_field_id: s.scatter_group_field_id,
                    sort: s.sort,
                    limit: s.limit,
                }
            }
            SourceKind::Pivot => {
                let s: PivotSrc = serde_json::from_value(v.clone()).map_err(shape)?;
                WidgetSource::Pivot {
                    table_id: s.table_id,
                    filter: s.filter,
                    row_field_id: s.row_field_id,
                    col_field_id: s.col_field_id,
                    col_granularity: s.col_granularity,
                    aggregate: s.aggregate,
                }
            }
            SourceKind::Text => {
                let s: TextSrc = serde_json::from_value(v.clone()).map_err(shape)?;
                if s.text.chars().count() > MAX_TEXT_WIDGET {
                    return Err(invalid(
                        "source.text",
                        format!("文本块最多 {MAX_TEXT_WIDGET} 字"),
                    ));
                }
                WidgetSource::Text { text: s.text }
            }
        })
    }

    /// 数据源引用的表（文本块没有）。
    pub fn table_id(&self) -> Option<Uuid> {
        match self {
            WidgetSource::Metric { table_id, .. }
            | WidgetSource::Chart { table_id, .. }
            | WidgetSource::Table { table_id, .. }
            | WidgetSource::Pivot { table_id, .. } => Some(*table_id),
            WidgetSource::Text { .. } => None,
        }
    }

    /// 按源表的 schema 校验引用：字段必须存在、函数必须适用、粒度只对日期类有意义。
    /// details.field 形如 source.aggregate.fieldId。
    pub fn validate(&self, schema: &TableSchema) -> Result<(), AppError> {
        let field = |key: &str, id: Uuid| -> Result<&FieldDef, AppError> {
            schema
                .get(id)
                .ok_or_else(|| invalid(&format!("source.{key}"), format!("字段不属于这张表：{id}")))
        };
        let agg = |key: &str, a: &Aggregate| -> Result<(), AppError> {
            let f = field(key, a.field_id)?;
            if !a.func.applies_to_field(f) {
                return Err(invalid(
                    &format!("source.{key}"),
                    format!("{} 不能用于 {} 类型的字段", a.func.as_str(), f.name),
                ));
            }
            Ok(())
        };
        let group = |key: &str, g: &GroupBy| -> Result<(), AppError> {
            let f = field(key, g.field_id)?;
            if matches!(f.ty, FieldType::Button | FieldType::Attachment) {
                return Err(invalid(
                    &format!("source.{key}"),
                    format!("{} 没有可分组的值", f.name),
                ));
            }
            if g.granularity.is_some() && !is_date_like(f.value_type()) {
                return Err(invalid(
                    &format!("source.{key}.granularity"),
                    format!("{} 不是日期类字段，不能按粒度分组", f.name),
                ));
            }
            Ok(())
        };
        match self {
            WidgetSource::Metric { aggregate, .. } => match aggregate {
                MetricAggregate::Simple(a) => agg("aggregate.fieldId", a),
                MetricAggregate::Formula(f) => f.validate(schema),
            },
            WidgetSource::Chart {
                group_by,
                series_by,
                aggregate,
                additional_aggregates,
                ..
            } => {
                agg("aggregate.fieldId", aggregate)?;
                for (i, a) in additional_aggregates.iter().enumerate() {
                    agg(&format!("additionalAggregates[{i}]"), a)?;
                }
                group("groupBy.fieldId", group_by)?;
                for (i, dimension) in series_by.iter().enumerate() {
                    group(&format!("seriesBy[{i}].fieldId"), dimension)?;
                }
                Ok(())
            }
            WidgetSource::Table {
                field_ids,
                sort,
                scatter,
                scatter_group_field_id,
                ..
            } => {
                if *scatter
                    && (field_ids.len() != 2
                        || field_ids[0] == field_ids[1]
                        || field_ids.iter().any(|id| {
                            !schema
                                .get(*id)
                                .is_some_and(|f| crate::stats::AggFn::Sum.applies_to_field(f))
                        }))
                {
                    return Err(invalid("source.fieldIds", "散点图请选择两个不同的数值字段"));
                }
                for id in field_ids {
                    field("fieldIds", *id)?;
                }
                if let Some(id) = scatter_group_field_id {
                    group(
                        "scatterGroupFieldId",
                        &GroupBy {
                            field_id: *id,
                            granularity: None,
                            order: None,
                        },
                    )?;
                }
                crate::query::compile_sort(schema, sort, &mut Default::default()).map_err(|e| {
                    AppError::new(e.code, e.message)
                        .with_details(serde_json::json!({ "field": "source.sort" }))
                })
            }
            WidgetSource::Pivot {
                row_field_id,
                col_field_id,
                col_granularity,
                aggregate,
                ..
            } => {
                agg("aggregate.fieldId", aggregate)?;
                group(
                    "rowFieldId",
                    &GroupBy {
                        order: None,
                        field_id: *row_field_id,
                        granularity: None,
                    },
                )?;
                group(
                    "colFieldId",
                    &GroupBy {
                        order: None,
                        field_id: *col_field_id,
                        granularity: None,
                    },
                )?;
                if col_granularity.is_some() {
                    let col = field("colFieldId", *col_field_id)?;
                    if !is_date_like(col.value_type()) {
                        return Err(invalid(
                            "source.colGranularity",
                            format!("{} 不是日期类字段，不能按粒度分列", col.name),
                        ));
                    }
                }
                Ok(())
            }
            WidgetSource::Text { .. } => Ok(()),
        }
    }
}

/// GET /dashboards/:id/data 的一项：算出来了给 data，算不出来给 error（不影响别的组件）。
/// 线上形状不带变体名（untagged）。
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum WidgetData {
    Ok {
        id: Uuid,
        data: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        filter: Option<FilterGroup>,
        #[serde(rename = "notFiltered", skip_serializing_if = "Option::is_none")]
        not_filtered: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        grain: Option<Granularity>,
    },
    NeedsValue {
        id: Uuid,
        #[serde(rename = "needsValue")]
        needs_value: Value,
    },
    Failed {
        id: Uuid,
        error: WidgetError,
    },
}

#[derive(Debug, Serialize)]
pub struct WidgetError {
    pub code: String,
    pub message: String,
}

/// 一个分组（合同 §2.2）。透视表的行 / 列、图表的点也都是这个形状。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupStat {
    pub key: Option<String>,
    pub value: Value,
    pub label: Option<String>,
    pub color: Option<String>,
    pub count: i64,
    /// 选中这一组记录的筛选规则；空值组是 is_empty。
    pub filter: Option<crate::query::FilterRule>,
    /// 各汇总函数的结果：stats 里键是 aggregates 的下标，透视表里键是列的 key。
    pub values: BTreeMap<String, Option<Value>>,
}

/// 透视图的数据。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PivotData {
    pub columns: Vec<GroupStat>,
    pub rows: Vec<GroupStat>,
    /// 合计：按明细重算（行合计只按行字段分组、列合计只按列字段分组、总计不分组），
    /// 与 rows / columns 的顺序一一对应；没有可见记录时为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totals: Option<PivotTotals>,
}

/// 透视表的行合计 / 列合计 / 总计。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PivotTotals {
    pub row: Vec<Option<Value>>,
    pub col: Vec<Option<Value>>,
    pub grand: Option<Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::AggFn;
    use serde_json::json;

    fn id(n: u8) -> Uuid {
        Uuid::from_u128(u128::from(n))
    }

    #[test]
    fn layout_bounds() {
        Layout::default().validate("layout").unwrap();
        for bad in [
            Layout {
                x: -1,
                y: 0,
                w: 6,
                h: 8,
            },
            Layout {
                x: 12,
                y: 0,
                w: 1,
                h: 8,
            },
            Layout {
                x: 7,
                y: 0,
                w: 6,
                h: 8,
            },
            Layout {
                x: 0,
                y: 0,
                w: 0,
                h: 8,
            },
            Layout {
                x: 0,
                y: 0,
                w: 13,
                h: 8,
            },
            Layout {
                x: 0,
                y: -1,
                w: 6,
                h: 8,
            },
            Layout {
                x: 0,
                y: 0,
                w: 6,
                h: 0,
            },
            Layout {
                x: 0,
                y: 0,
                w: 6,
                h: 41,
            },
        ] {
            assert!(bad.validate("layout").is_err(), "bad layout {bad:?}");
        }
        Layout {
            x: 11,
            y: 999,
            w: 1,
            h: 40,
        }
        .validate("layout")
        .unwrap();
        assert_eq!(
            serde_json::to_value(Layout::default()).unwrap(),
            json!({"x": 0, "y": 0, "w": 6, "h": 8})
        );
    }

    #[test]
    fn widget_wire_names() {
        assert_eq!(serde_json::to_value(WidgetType::HBar).unwrap(), "hbar");
        assert_eq!(WidgetType::parse("pivot"), Some(WidgetType::Pivot));
        assert_eq!(WidgetType::parse("hBar"), None);
        let w: CreateWidget = serde_json::from_value(json!({
            "type": "metric",
            "source": {"tableId": id(1), "aggregate": {"fieldId": id(2), "fn": "sum"}}
        }))
        .unwrap();
        let (ty, title, _, layout) = w.build().unwrap();
        assert_eq!((ty, title.as_str()), (WidgetType::Metric, ""));
        assert_eq!(layout, Layout::default());
        let w: CreateWidget = serde_json::from_value(json!({
            "type": "metric", "title": "  总收入 ",
            "layout": {"x": 6, "y": 0, "w": 6, "h": 4},
            "source": {"tableId": id(1), "aggregate": {"fieldId": id(2), "fn": "sum"}}
        }))
        .unwrap();
        assert_eq!(w.build().unwrap().1, "总收入");
        // 形状不对 / 布局越界 / 带了别的键
        let w: CreateWidget =
            serde_json::from_value(json!({"type": "metric", "source": {"tableId": id(1)}}))
                .unwrap();
        assert!(w.build().is_err(), "指标卡必须有 aggregate");
        let w: CreateWidget = serde_json::from_value(json!({
            "type": "text", "source": {"text": "hi"},
            "layout": {"x": 8, "y": 0, "w": 6, "h": 8}
        }))
        .unwrap();
        assert!(w.build().is_err());
        let w: CreateWidget = serde_json::from_value(json!({
            "type": "metric",
            "source": {"tableId": id(1), "aggregate": {"fieldId": id(2), "fn": "sum"}, "foo": 1}
        }))
        .unwrap();
        assert!(w.build().is_err(), "数据源不认识的键");
        assert!(
            serde_json::from_value::<CreateWidget>(json!({"type": "unknown", "source": {}}))
                .is_err()
        );
        assert_eq!(
            serde_json::to_value(ChartSort::default()).unwrap(),
            "value_desc"
        );
        // PATCH：type 不能改
        assert!(serde_json::from_value::<PatchWidget>(json!({"type": "bar"})).is_err());
        let p: PatchWidget = serde_json::from_value(json!({"source": {"text": "hi"}})).unwrap();
        assert!(p.apply_source(WidgetType::Text).unwrap().is_some());
        assert!(p.apply_source(WidgetType::Metric).is_err());
        assert!(
            PatchWidget::default()
                .apply_source(WidgetType::Text)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn chart_sources() {
        let line = json!({
            "tableId": id(1),
            "groupBy": {"fieldId": id(3), "granularity": "month"},
            "aggregate": {"fieldId": id(2), "fn": "sum"},
            "from": "2026-11", "to": "2026-12"
        });
        WidgetSource::parse(WidgetType::Line, &line).unwrap();
        WidgetSource::parse(WidgetType::Area, &line).unwrap();
        let mut stacked = line.clone();
        stacked["stacked"] = json!(true);
        WidgetSource::parse(WidgetType::Line, &stacked).unwrap();
        WidgetSource::parse(WidgetType::Area, &stacked).unwrap();
        let mut stacked_bar = stacked.clone();
        stacked_bar.as_object_mut().unwrap().remove("from");
        stacked_bar.as_object_mut().unwrap().remove("to");
        assert_eq!(
            WidgetSource::parse(WidgetType::Bar, &stacked_bar)
                .unwrap_err()
                .details
                .unwrap()["field"],
            "source.stacked"
        );
        // 分类轴无需日期粒度，指定桶范围时需要粒度。
        let mut bad = line.clone();
        bad["groupBy"] = json!({"fieldId": id(3)});
        assert!(WidgetSource::parse(WidgetType::Line, &bad).is_err());
        bad.as_object_mut().unwrap().remove("from");
        bad.as_object_mut().unwrap().remove("to");
        WidgetSource::parse(WidgetType::Line, &bad).unwrap();
        let mut bad = line.clone();
        bad["to"] = json!("下个月");
        let err = WidgetSource::parse(WidgetType::Line, &bad).unwrap_err();
        assert_eq!(err.details.unwrap()["field"], "source.to");
        // 柱状图：粒度可省；limit 1–200；sort 默认 value_desc
        let bar = json!({
            "tableId": id(1), "groupBy": {"fieldId": id(4)},
            "aggregate": {"fieldId": id(2), "fn": "count"}, "sort": "label", "limit": 10
        });
        assert_eq!(
            WidgetSource::parse(WidgetType::Bar, &bar).unwrap(),
            WidgetSource::Chart {
                table_id: id(1),
                filter: None,
                group_by: GroupBy {
                    order: None,
                    field_id: id(4),
                    granularity: None
                },
                series_by: vec![],
                additional_aggregates: vec![],
                aggregate: Aggregate {
                    field_id: id(2),
                    func: AggFn::Count
                },
                sort: Some(ChartSort::Label),
                limit: Some(10),
                from: None,
                to: None,
                color_mode: None,
                color: None,
            }
        );
        let mut bad = bar.clone();
        bad["limit"] = json!(201);
        assert!(WidgetSource::parse(WidgetType::Pie, &bad).is_err());
        let mut bad = bar.clone();
        bad["from"] = json!("2026-11");
        assert!(
            WidgetSource::parse(WidgetType::Pie, &bad).is_err(),
            "柱状图不认 from"
        );
        let mut multi = line.clone();
        multi["seriesBy"] = json!([{ "fieldId": id(4) }, { "fieldId": id(5) }]);
        WidgetSource::parse(WidgetType::Line, &multi).unwrap();
        multi["seriesBy"] = json!([{ "fieldId": id(3) }]);
        assert!(WidgetSource::parse(WidgetType::Line, &multi).is_err());
        multi["seriesBy"] = json!([{ "fieldId": id(4) }, { "fieldId": id(4) }]);
        assert!(WidgetSource::parse(WidgetType::Line, &multi).is_err());
        multi["seriesBy"] =
            json!([{ "fieldId": id(4) }, { "fieldId": id(5) }, { "fieldId": id(6) }]);
        assert!(WidgetSource::parse(WidgetType::Line, &multi).is_err());
        multi["seriesBy"] = json!([]);
        multi["additionalAggregates"] = json!([{ "fieldId": id(2), "fn": "count" }]);
        WidgetSource::parse(WidgetType::Line, &multi).unwrap();
        multi["additionalAggregates"] = json!([{ "fieldId": id(2), "fn": "sum" }]);
        assert!(WidgetSource::parse(WidgetType::Line, &multi).is_err());
        // 配色：分类 / 高亮限柱、条、饼；渐变限柱、条；多系列按系列配色不接受 colorMode。
        let mut colored = bar.clone();
        colored["colorMode"] = json!("category");
        colored["color"] = json!("green");
        match WidgetSource::parse(WidgetType::Bar, &colored).unwrap() {
            WidgetSource::Chart {
                color_mode, color, ..
            } => {
                assert_eq!(color_mode, Some(ColorMode::Category));
                assert_eq!(color.as_deref(), Some("green"));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(
            WidgetSource::parse(WidgetType::Pie, &colored).is_err(),
            "饼图不接受 color"
        );
        colored.as_object_mut().unwrap().remove("color");
        WidgetSource::parse(WidgetType::Pie, &colored).unwrap();
        colored["colorMode"] = json!("gradient");
        assert!(WidgetSource::parse(WidgetType::Pie, &colored).is_err());
        WidgetSource::parse(WidgetType::HBar, &colored).unwrap();
        let mut multi = bar.clone();
        multi["seriesBy"] = json!([{ "fieldId": id(5) }]);
        multi["colorMode"] = json!("highlight");
        let err = WidgetSource::parse(WidgetType::Bar, &multi).unwrap_err();
        assert_eq!(err.details.as_ref().unwrap()["field"], "source.colorMode");
        let mut bad = bar.clone();
        bad["color"] = json!("#ff0000");
        let err = WidgetSource::parse(WidgetType::Bar, &bad).unwrap_err();
        assert_eq!(err.details.as_ref().unwrap()["field"], "source.color");
    }

    #[test]
    fn table_pivot_text_sources() {
        let t = json!({
            "tableId": id(1), "fieldIds": [id(2)],
            "sort": [{"fieldId": id(2), "direction": "desc"}], "limit": 5
        });
        assert_eq!(
            WidgetSource::parse(WidgetType::Table, &t)
                .unwrap()
                .table_id(),
            Some(id(1))
        );
        let mut bad = t.clone();
        bad["limit"] = json!(0);
        assert!(WidgetSource::parse(WidgetType::Table, &bad).is_err());
        let p = json!({
            "tableId": id(1), "rowFieldId": id(4), "colFieldId": id(3), "colGranularity": "month",
            "aggregate": {"fieldId": id(2), "fn": "sum"}
        });
        WidgetSource::parse(WidgetType::Pivot, &p).unwrap();
        let mut bad = p.clone();
        bad["colGranularity"] = json!("century");
        assert!(WidgetSource::parse(WidgetType::Pivot, &bad).is_err());
        assert_eq!(
            WidgetSource::parse(WidgetType::Text, &json!({"text": "hi"}))
                .unwrap()
                .table_id(),
            None
        );
        let long = json!({"text": "长".repeat(MAX_TEXT_WIDGET + 1)});
        assert!(WidgetSource::parse(WidgetType::Text, &long).is_err());
    }

    #[test]
    fn sources_are_validated_against_the_table() {
        use crate::field::{FieldType, NewField};
        let mk = |n: u8, key: &str, ty: FieldType| {
            let mut f = FieldDef::validate_new(NewField {
                table_id: id(9),
                id: id(n),
                name: format!("f{n}"),
                ty,
                options: None,
                is_required: false,
                default_value: None,
                description: None,
                position: i64::from(n),
            })
            .unwrap();
            f.key = key.to_string();
            f
        };
        let schema = TableSchema::new(
            id(9),
            vec![mk(2, "amt", FieldType::Number), mk(3, "d", FieldType::Date)],
        );

        let s = WidgetSource::parse(
            WidgetType::Metric,
            &json!({"tableId": id(1), "aggregate": {"fieldId": id(3), "fn": "sum"}}),
        )
        .unwrap();
        let err = s.validate(&schema).unwrap_err();
        assert_eq!(err.details.unwrap()["field"], "source.aggregate.fieldId");
        let s = WidgetSource::parse(
            WidgetType::Bar,
            &json!({"tableId": id(1), "groupBy": {"fieldId": id(2), "granularity": "month"}, "aggregate": {"fieldId": id(2), "fn": "sum"}}),
        )
        .unwrap();
        let err = s.validate(&schema).unwrap_err();
        assert_eq!(
            err.details.unwrap()["field"],
            "source.groupBy.fieldId.granularity"
        );
        let s = WidgetSource::parse(
            WidgetType::Table,
            &json!({"tableId": id(1), "fieldIds": [id(77)], "sort": [{"fieldId": id(77), "direction": "asc"}]}),
        )
        .unwrap();
        let err = s.validate(&schema).unwrap_err();
        assert_eq!(err.details.unwrap()["field"], "source.fieldIds");
        let s = WidgetSource::parse(
            WidgetType::Table,
            &json!({"tableId": id(1), "sort": [{"fieldId": id(77), "direction": "asc"}]}),
        )
        .unwrap();
        let err = s.validate(&schema).unwrap_err();
        assert_eq!(err.details.unwrap()["field"], "source.sort");
        WidgetSource::parse(
            WidgetType::Pivot,
            &json!({"tableId": id(1), "rowFieldId": id(2), "colFieldId": id(3), "colGranularity": "year", "aggregate": {"fieldId": id(2), "fn": "sum"}}),
        )
        .unwrap()
        .validate(&schema)
        .unwrap();
        // 指标卡的聚合公式：语法错误在建组件时就指到 source.aggregate.expr；字段按 schema 校验
        let err = WidgetSource::parse(
            WidgetType::Metric,
            &json!({"tableId": id(1), "aggregate": {"expr": format!("{{{}}} + 1", id(2))}}),
        )
        .unwrap_err();
        assert_eq!(err.details.unwrap()["field"], "source.aggregate.expr");
        let s = WidgetSource::parse(
            WidgetType::Metric,
            &json!({"tableId": id(1), "aggregate": {"expr": format!("ROUND(SUM({{{}}}) / COUNT(), 2) + SUM({{{}}})", id(2), id(77))}}),
        )
        .unwrap();
        assert!(matches!(
            s,
            WidgetSource::Metric {
                aggregate: MetricAggregate::Formula(_),
                ..
            }
        ));
        let err = s.validate(&schema).unwrap_err();
        assert_eq!(err.details.unwrap()["field"], "source.aggregate.expr");
        // 公式只给指标卡：图表的 aggregate 仍是单字段
        assert!(
            WidgetSource::parse(
                WidgetType::Bar,
                &json!({"tableId": id(1), "groupBy": id(2), "aggregate": {"expr": "COUNT()"}})
            )
            .is_err()
        );
        // 仪表盘名
        assert_eq!(
            CreateDashboard {
                name: " 看板 ".into()
            }
            .validate()
            .unwrap(),
            "看板"
        );
        assert!(
            CreateDashboard {
                name: "长".repeat(101)
            }
            .validate()
            .is_err()
        );
        let p: PatchDashboard = serde_json::from_value(json!({"name": "新名"})).unwrap();
        assert_eq!(p.apply_name("旧").unwrap(), "新名");
        assert!(
            serde_json::from_value::<PatchDashboard>(json!({"name": "x", "extra": 1})).is_err()
        );
    }
}

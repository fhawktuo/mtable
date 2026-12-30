/**
 * M2 视图合同（docs/API-M2.md §1–§2.6、§3）的 TypeScript 类型。形状以合同为准，这里不手改服务端的形状。
 * 与 types.ts 的关系：View / ViewConfig / SearchParams 等基础类型仍在 types.ts，这里放 M2 新增的部分。
 */
import type {
  FieldOptions, FieldType, FilterGroup, FilterNode, RecordItem, View, ViewConfig, ViewConfigBase,
} from './types';
import type { PaletteColorKey } from '../theme/palette';

/* ---------- 视图类型 ---------- */

export type ViewType = 'grid' | 'kanban' | 'gallery' | 'calendar' | 'gantt' | 'form';

/** 网格行高 px（合同 §1.1） */
export type RowHeight = 36 | 56 | 88;

/* ---------- 分组与汇总（§2.2） ---------- */

/** 日期类字段的分桶粒度；周从周一开始 */
export type DateGranularity = 'day' | 'week' | 'month' | 'quarter' | 'year';

export interface GroupBySpec {
  order?: 'default' | 'count_asc' | 'count_desc';
  fieldId: string;
  /** 缺省 day；只对日期类字段有意义 */
  granularity?: DateGranularity;
}

/** 请求里的 groupBy：一个字段 id 或 §2.2 的对象；M2 只支持一层分组 */
export type GroupByInput = string | GroupBySpec | GroupBySpec[];

/** 汇总函数白名单（适用类型见 shared/groupStats.ts 的 SUMMARY_FNS_BY_TYPE） */
export type SummaryFn =
  | 'count'
  | 'empty'
  | 'distinct'
  | 'sum'
  | 'avg'
  | 'min'
  | 'max'
  | 'median'
  | 'std_dev'
  | 'range'
  | 'checked'
  | 'unchecked'
  | 'earliest'
  | 'latest';

export interface StatsAggregate {
  fieldId: string;
  fn: SummaryFn;
}

export interface StatsParams {
  /** 省略或 [] = 不分组的总计（恰好一个组，key 为 null） */
  groupBy?: GroupByInput;
  /** 最多 20 项；结果按下标放进 values */
  aggregates: StatsAggregate[];
  /** 不传 → 用视图保存的；传 null → 明确不用 */
  filter?: FilterGroup | null;
  timeZone?: string;
}

/** 组的原值：选项 id / true·false / 桶键 / 文本 / 数字；空值组为 null */
export type GroupValue = string | number | boolean | null;

/** 分组规格（已归一化）：M2 只支持一层 */
export interface GroupSpec {
  order?: 'default' | 'count_asc' | 'count_desc';
  fieldId: string;
  granularity: DateGranularity;
}

export interface StatsGroup {
  /** 组的稳定标识；分组记录列表（recordGroups）用它对齐；空值组为 null */
  key: string | null;
  value: GroupValue;
  /** 单选 / 多选 = 选项名字；复选框 = 已勾选 / 未勾选；其余与 value 相同；空值组为 null */
  label: GroupValue;
  /** 单选 / 多选 = 选项的调色板键；其余 null */
  color: PaletteColorKey | null;
  /** 组内记录数（多选按「含有该选项」计，一条记录可同时在多组） */
  count: number;
  /** 选中这一组记录的筛选规则：下钻时直接 AND 到查询上；不分组的总计是一个空 AND 组（恒真） */
  filter: FilterNode | null;
  /** 各汇总函数的结果，键是 aggregates 的下标；数字或 ISO 时间文本，空集无定义为 null */
  values: Record<string, number | string | null>;
}

export interface StatsResponse {
  groups: StatsGroup[];
}

/* ---------- 看板（§2.4） ---------- */

export interface KanbanParams {
  filter?: FilterGroup | null;
  /** 单列续页，服务端负责追加分组条件，空值列使用 null。 */
  page?: { key: string | null; cursor: string };
  /** 每列条数，默认 100，最大 500 */
  limit?: number;
  timeZone?: string;
}

export interface KanbanStack extends Omit<StatsGroup, 'values'> {
  /** 没配 stackFieldId + stackFn 时为 null */
  values: Record<string, number | string | null> | null;
  records: RecordItem[];
  nextCursor: string | null;
}

export interface KanbanResponse {
  stacks: KanbanStack[];
}

/* ---------- 日历与甘特共用的事件（§2.5） ---------- */

export interface EventsParams {
  /** 闭区间 [from, to]，YYYY-MM-DD；跨度最多 92 天 */
  from: string;
  to: string;
  filter?: FilterGroup | null;
  /** 默认 1000，最大 5000 */
  limit?: number;
  /** 日期时间按此时区落到日历日期，缺省使用服务端时区 */
  timeZone?: string;
}

export interface ViewEvent {
  recordId: string;
  version: number;
  /** date 字段：YYYY-MM-DD；dateTime / createdAt / updatedAt：RFC3339 */
  start: string;
  /** 没配结束字段、或该记录结束日期为空时为 null（单日事件） */
  end: string | null;
  allDay: boolean;
  /** displayFieldId（没配取主字段）的文本；为空时是空串 */
  title: string;
  /** 按标题字段顺序返回的原值，用于按字段类型展示。 */
  titleParts?: { fieldId: string; value: unknown }[];
}

export interface EventsResponse {
  events: ViewEvent[];
  /** 为真表示区间内事件太多被截断，界面要提示「只显示前 N 条」 */
  truncated: boolean;
  /** 日期对应按配置顺序排列的统计值，统计不受事件条数上限影响。 */
  dailySummaries?: Record<string, (number | null)[]>;
  /** V2 甘特依赖连线（§2.5 dependencies）：两端都可见才返回；视图没配前置字段时没有这个键 */
  dependencies?: DependencyEdge[];
  /** V2 依赖冲突（只提示不改期） */
  conflicts?: DependencyConflict[];
}

/* ---------- 甘特依赖（V2；合同 API-M2 §2.5 / §2.6、API-M7 §1.7） ---------- */

/** FS 完成→开始（默认）、SS 开始→开始、FF 完成→完成、SF 开始→完成 */
export type DependencyKind = 'FS' | 'SS' | 'FF' | 'SF';

export interface DependencyEdge {
  fieldId: string;
  /** 前置记录 */
  fromRecordId: string;
  /** 当前（后继）记录 */
  toRecordId: string;
  kind: DependencyKind;
  /** 缓冲天数，可负（允许重叠 N 天）；默认 0 */
  lagDays: number;
  /** 哪一端不在这次返回的记录里（窗口外 / 被筛掉 / 没有日期）：前端把截断线画到边缘 */
  truncated?: 'from' | 'to';
}

/** 一次冲突：后继的实际锚点 actual 早于允许的最早日 earliest（都是视图时区的日历日） */
export interface DependencyConflict extends DependencyEdge {
  earliest: string;
  actual: string;
}

/** POST /views/:id/dependencies（甘特整表依赖）：不走日期窗口，与甘特条形同一集合 */
export interface DependenciesParams {
  /** 省略 → 用视图保存的；传 null → 明确不用 */
  filter?: FilterGroup | null;
  /** 默认 1000，最大 5000 */
  limit?: number;
  timeZone?: string;
}

export interface DependenciesResponse {
  /** 视图当前的前置字段；没配（或对当前身份不可见）时其余全空 */
  fieldId: string;
  dependencies: DependencyEdge[];
  conflicts: DependencyConflict[];
  truncated: boolean;
}

/** PUT /views/:id/dependencies/:from/:to：给哪个改哪个 */
export interface PatchDependencyInput {
  kind?: DependencyKind;
  lagDays?: number;
}

export interface DailySummary {
  fn: 'count' | 'sum' | 'avg';
  /** count 为记录数，省略或传 null。 */
  fieldId?: string | null;
}

/* ---------- 表单配置（§1.3）与公开面（§2.6） ---------- */

export interface FormGroupField {
  fieldId: string;
  /** null 时用字段自己的名字 */
  label: string | null;
  /** null 时用字段自己的描述 */
  help: string | null;
  /** 对字段必填性的覆盖：只能收紧不能放宽 */
  required: boolean;
}

export interface ViewFormConfig {
  title: string;
  description: string | null;
  /** 顺序 = 填写顺序 */
  fields: FormGroupField[];
  successMessage: string | null;
  submitAnother: boolean;
  /** 手动停止接收；截止时间由 expiresAt 单独表示。 */
  closed: boolean;
  /** RFC3339 时刻或 null；过期后停止提交，但与手动 closed 区分 */
  expiresAt: string | null;
  /** X2 品牌图：本表上传的图片文件 id（PNG / JPEG / WebP / GIF，≤ 2 MB）；没配就不出现 */
  logoAssetId?: string | null;
  bannerAssetId?: string | null;
  /** X2 提交成功后跳转：站内路径（/thanks）或管理员允许的 https:// 域名 */
  redirectUrl?: string | null;
  /** X2 回执邮箱字段：表单里一个邮箱格式的单行文本字段 */
  receiptEmailFieldId?: string | null;
  /** X2 有新提交时站内通知的成员（创建者总是收到） */
  notifyMemberIds?: string[];
}

export interface FormPublicField {
  fieldId: string;
  name: string;
  type: FieldType;
  /** 原样带出（选项与颜色、数字精度） */
  options: FieldOptions | null;
  /** 关联目标表已删除时为 true；编辑器只显示失效提示。 */
  invalidated?: boolean;
  label: string | null;
  help: string | null;
  required: boolean;
}

export interface FormPublic {
  title: string;
  description: string | null;
  fields: FormPublicField[];
  successMessage: string | null;
  submitAnother: boolean;
  /** 手动停止接收；截止时间由 expiresAt 单独表示。 */
  closed: boolean;
  expiresAt: string | null;
  table: { id: string; name: string };
  /** X2：匿名可见的品牌图地址（经表单 token 校验的公开端点）与跳转；没配就不出现 */
  logoUrl?: string;
  bannerUrl?: string;
  redirectUrl?: string;
  /** 配了回执字段时为 true（只告诉页面会发确认邮件，不暴露字段） */
  receipt?: boolean;
}

export interface ShareResponse {
  token: string;
}

export interface SubmitResponse {
  recordId: string;
}

/* ---------- 各类型视图的 config（§1.1） ---------- */

export interface KanbanViewConfig extends ViewConfigBase {
  /** 分列字段；null = 不分组。必填且只能 singleSelect / multiSelect / checkbox */
  groupFieldId: string | null;
  /** 卡片上显示的字段（主字段永远显示，不必列；最多 10 个，缺省为空） */
  cardFieldIds?: string[];
  /** 列底汇总的字段与函数（两个都传才生效） */
  stackFieldId: string | null;
  stackFn: SummaryFn | null;
  /** 是否收起空列，默认 false */
  hideEmptyStacks: boolean;
}

/** 画册卡片：附件字段的首张图片作为封面，未配置时显示主字段。 */
export interface GalleryViewConfig extends ViewConfigBase {
  coverFieldId?: string | null;
  /** 主字段始终显示，最多额外显示 10 个字段。 */
  cardFieldIds?: string[];
}

/** 日历、甘特共用同一套「日期区间」 */
export interface CalendarViewConfig extends ViewConfigBase {
  /** 开始字段，必填 */
  startFieldId: string | null;
  /** 结束字段，可空（空 = 单日） */
  endFieldId: string | null;
  /** 事件标题取哪个字段；null = 主字段 */
  displayFieldId: string | null;
  /** 依次组合标题字段，空数组或未配置时使用 displayFieldId。 */
  titleFieldIds?: string[] | null;
  titleSeparator?: string | null;
  dailySummaries?: DailySummary[] | null;
}

export interface GanttViewConfig extends Omit<CalendarViewConfig, 'dailySummaries'> {
  /** 是否画周末列，默认 true */
  includeWeekends: boolean;
  /** V2 前置字段：本表、多条、单向的 link；null = 不画依赖线 */
  predecessorFieldId?: string | null;
}

export interface FormViewConfig extends ViewConfigBase {
  /** PATCH 时整体替换 */
  form: ViewFormConfig;
}

/** 各种视图 config 的并集；PATCH / 建视图时按类型取其中一种的部分字段 */
export type AnyViewConfig = ViewConfig | KanbanViewConfig | GalleryViewConfig | CalendarViewConfig | GanttViewConfig | FormViewConfig;

/** 某一种类型的视图（按 type 收窄） */
export type ViewOfType<T extends ViewType> = Extract<View, { type: T }>;

/* ---------- V3 复制视图（合同 API-M2 §2.1.1） ---------- */

/**
 * 复制视图时可保留的配置维度。字段显隐 / 顺序 / 列宽 / 行高只对网格有意义，分组是网格与看板，
 * 汇总是网格与日历，类型专属设置是网格之外的视图；对哪类视图适用见 shared/viewCopy.ts。
 */
export type ViewCopyPart =
  | 'fieldVisibility'
  | 'fieldOrder'
  | 'columnWidth'
  | 'rowHeight'
  | 'filter'
  | 'grouping'
  | 'sort'
  | 'summaries'
  | 'typeSpecific';

/**
 * POST /views/{id}/duplicate：副本同表、新 ID、位置排末；不继承公开链接、跳转、回执与通知，
 * 不复制记录与历史。parts 不传或为空 = 不带任何配置，只得到一个默认视图。
 */
export interface DuplicateViewInput {
  /** 1–100 字 */
  name: string;
  parts?: ViewCopyPart[];
}

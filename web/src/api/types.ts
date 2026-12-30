/** 接口合同（docs/API-M1.md v1）的 TypeScript 类型。形状以合同为准，这里不手改服务端的形状。 */
import type { PaletteColorKey } from '@/theme/palette';

// 其它类型文件（如 types-m2-dash）也从这里取色板键
export type { PaletteColorKey };
import type { Dashboard } from './types-m2-dash';
import type {
  AnyViewConfig, CalendarViewConfig, FormViewConfig, GalleryViewConfig, GanttViewConfig, GroupByInput, KanbanViewConfig, RowHeight,
  SummaryFn, ViewType,
} from './types-m2-views';

/* ---------- 通用 ---------- */

export interface ApiErrorBody {
  error: { code: string; message: string; details?: unknown };
}

/** M1 用到的错误码（合同 §0）。 */
export type ApiErrorCode =
  | 'VALIDATION_FAILED'
  | 'RESOURCE_NOT_FOUND'
  | 'DUPLICATE_VALUE'
  | 'DISPLAY_FIELD_IN_USE'
  | 'REQUIRED_NULL_VALUES'
  | 'WRITE_CONFLICT'
  | 'FILTER_FIELD_UNKNOWN'
  | 'SORT_FIELD_UNKNOWN'
  | 'CURSOR_INVALID'
  | 'CURSOR_STALE'
  | 'PAYLOAD_TOO_LARGE'
  | 'UNSUPPORTED_MEDIA_TYPE'
  /* M2 */
  | 'LAST_VIEW'
  | 'FORM_CLOSED';

export interface ListResponse<T> {
  items: T[];
}

/* ---------- Base ---------- */

export interface Base {
  id: string;
  name: string;
  /** emoji 或空串 */
  icon: string;
  color: PaletteColorKey;
  createdAt: string;
  updatedAt: string;
}

export interface BaseDetail {
  base: Base;
  tables: Table[];
  /** M2：Base 下的仪表盘（按 position） */
  dashboards: Dashboard[];
}

export interface CreateBaseInput {
  name: string;
  icon?: string;
  color?: PaletteColorKey;
}
export type UpdateBaseInput = Partial<CreateBaseInput>;

/* ---------- Field ---------- */

export type FieldType =
  | 'singleLineText'
  | 'longText'
  | 'number'
  | 'collaborator' | 'createdBy' | 'updatedBy'
  | 'autoNumber'
  | 'singleSelect'
  | 'multiSelect'
  | 'checkbox'
  | 'date'
  | 'dateTime'
  | 'createdAt'
  | 'updatedAt'
  /** M3：按钮（合同 API-M3 §5）——没有值，点一下触发绑定的自动化 */
  | 'button'
  /** M5：附件（合同 API-M5 §3）——值是文件清单 FileRef[]，在记录抽屉里上传 */
  | 'attachment'
  /** M7-A：关联（合同 API-M7 §1）——值是目标记录 uuid 数组，去重保序 */
  | 'link'
  /** M7-B：汇总（合同 API-M7 §2）——值由关联记录现算，顶层 derived 带出 */
  | 'rollup'
  /** M7-C：条件汇总（合同 API-M7 §3）——不建关联跨表聚合，筛选值可取本行字段 */
  | 'conditionalRollup'
  | 'formula';

export type FormulaType = 'number' | 'text' | 'boolean' | 'date';

/** 数字显示格式（合同 F1）：数字字段自身的 options.format；公式 / 汇总的 options.display.format 不含 number */
export type NumberFormat = 'number' | 'currency' | 'percent' | 'progress' | 'rating';

/** 单行文本的格式（合同 F3）：只有 singleLineText 的 options.format 取这些值；plain 等于空 options */
export type TextFormat = 'barcode' | 'barcode_ean8' | 'barcode_upca' | 'location' | 'markdown' | 'ai' | 'plain' | 'email' | 'url' | 'phone';

/** 公式 / 汇总 / 条件汇总的显示配置（合同 F1 §3）：只有数值结果能配；不配就是普通数字 */
export interface DisplayOptions {
  format: Exclude<NumberFormat, 'number'>;
  /** 仅 currency：非空、≤12 个 Unicode 标量、无控制字符；缺省 ¥ */
  symbol?: string;
  /** 仅 progress（正有限数，默认 1）/ rating（整数 1..10，默认 5） */
  max?: number;
  /** 0–8；缺省 2 */
  precision?: number;
}

/** 建表时可选的主字段类型；公式文本仍未实现。 */
export type PrimaryFieldType = Extract<FieldType, 'singleLineText' | 'autoNumber'>;

/** 建表预置字段可直接配置的类型；其余类型需要依赖已建表结构或额外配置。 */
export type CreateTableFieldType = Exclude<FieldType, 'button' | 'link' | 'rollup' | 'conditionalRollup' | 'formula'>;

/** 附件字段值里的一项：服务端登记的正本（合同 API-M5 §3.1）；写入时只需要给 id */
export interface FileRef {
  id: string;
  name: string;
  size: number;
  mimeType: string;
  width: number | null;
  height: number | null;
  uploadedBy: string;
  /** RFC3339 */
  uploadedAt: string;
}

/** 按钮的颜色（合同 §5） */
export type ButtonColor = 'blue' | 'green' | 'red' | 'yellow' | 'purple' | 'gray';

export interface Choice {
  /** 字段内唯一的 8 位短码，服务端生成 */
  id: string;
  name: string;
  color: PaletteColorKey | null;
}

export interface LinkFilter {
  targetFieldId: string;
  sourceFieldId: string;
}

export interface FormulaSource {
  tableId: string;
  targetFieldId: string;
  filter?: FilterGroup | null;
}

export interface FieldOptions {
  expression?: string;
  source?: FormulaSource;
  sources?: Record<string, FormulaSource>;
  resultType?: FormulaType;
  /** number：0–8，默认 2 */
  precision?: number;
  /* ---------- number 显示格式（合同 F1 §1；序列化只在非默认时输出） ---------- */
  /** 缺省 number；响应里 number 格式不带这个键（旧 {"precision":0} 往返不变）。
   *  singleLineText 字段则取 TextFormat（合同 F3），响应里 plain 同样不带这个键 */
  format?: NumberFormat | TextFormat;
  /** 仅 currency；缺省 ¥ */
  symbol?: string;
  /** 仅 progress / rating 的满值 */
  max?: number;
  /** 公式（结果为数字）/ 汇总 / 条件汇总（agg 为 sum / avg / min / max）的显示配置 */
  display?: DisplayOptions;
  /** singleSelect / multiSelect */
  choices?: Choice[];
  /* ---------- button（四个键恒在） ---------- */
  /** 1–20 字 */
  label?: string;
  color?: ButtonColor;
  /** 绑定的自动化；null = 没绑（点击 409 BUTTON_UNBOUND） */
  automationId?: string | null;
  /** 点击前的确认文案；null = 不确认 */
  confirm?: string | null;
  /* ---------- link（合同 API-M7 §1.1） ---------- */
  /** 指向的目标表 id（同 Base）：link 与 conditionalRollup（合同 §3）共用同一个键 */
  tableId?: string;
  /** 每条记录是否可关联多条目标记录；旧字段缺省按 true 处理 */
  multiple?: boolean;
  /** 双向：对端表里有反向字段，reverseFieldId 互相指 */
  bidirectional?: boolean;
  /** 反向字段 id；由服务端在建字段事务里回填，请求里不能带 */
  reverseFieldId?: string | null;
  /** link 的动态关联条件，或 conditionalRollup 的筛选条件。 */
  filter?: FilterGroup | LinkFilter | null;
  /* ---------- rollup（合同 API-M7 §2.1，四个键恒在） ---------- */
  /** 本表的 link 字段：从它取关联记录 */
  linkFieldId?: string;
  /** 目标表里被汇总的原值字段（rollup / conditionalRollup 共用） */
  targetFieldId?: string;
  /** 聚合函数；values = 查找引用（Lookup） */
  agg?: RollupAgg;
}

/** rollup 的聚合函数（合同 API-M7 §2.1） */
export type RollupAgg =
  | 'sum'
  | 'avg'
  | 'min'
  | 'max'
  | 'count'
  | 'countFilled'
  | 'countEmpty'
  | 'countUnique'
  /** 查找引用：把被汇总字段的值按目标表 position 排成数组（截 100） */
  | 'values';

/** 写入时的选项：新增选项不带 id（由服务端生成），已有选项带 id */
export interface ChoiceInput {
  id?: string;
  name: string;
  color: PaletteColorKey | null;
}

export interface FieldOptionsInput {
  expression?: string;
  source?: FormulaSource;
  sources?: Record<string, FormulaSource>;
  resultType?: FormulaType;
  precision?: number;
  /** number 显示格式（合同 F1）：currency 带 symbol，progress / rating 带 max，number 只带 precision；
   *  singleLineText 带 TextFormat（合同 F3），只能带这一个键 */
  format?: NumberFormat | TextFormat;
  symbol?: string;
  max?: number;
  /** 公式 / 汇总 / 条件汇总的显示配置（合同 F1 §3） */
  display?: DisplayOptions;
  choices?: ChoiceInput[];
  label?: string;
  color?: ButtonColor;
  automationId?: string | null;
  confirm?: string | null;
  /** link：前端发 tableId / multiple / bidirectional；reverseFieldId 由服务端回填 */
  tableId?: string;
  multiple?: boolean;
  bidirectional?: boolean;
  /** rollup：前端发这三个键；filter 首版不做（与 link 同） */
  linkFieldId?: string;
  targetFieldId?: string;
  agg?: RollupAgg;
  /** conditionalRollup（合同 API-M7 §3）：前端发 tableId / targetFieldId / agg + 可选 filter（不传 = 全表聚合） */
  filter?: FilterGroup | LinkFilter | null;
}

export interface Field {
  readOnly?: boolean;
  id: string;
  tableId: string;
  name: string;
  type: FieldType;
  options: FieldOptions | null;
  isPrimary: boolean;
  isRequired: boolean;
  isUnique: boolean;
  defaultValue: unknown;
  description: string | null;
  position: number;
  createdAt: string;
  updatedAt: string;
  /** M7-A（D14）：读时判定的失效布尔——link 的目标表在回收站时为 true，其余恒 false */
  invalidated?: boolean;
}

export interface CreateFieldInput {
  name: string;
  type: FieldType;
  options?: FieldOptionsInput | null;
  isRequired?: boolean;
  isUnique?: boolean;
  defaultValue?: unknown;
  description?: string | null;
}
/** M1 不支持改 type */
export type UpdateFieldInput = Partial<Omit<CreateFieldInput, 'type'>>;

/* ---------- Table / View ---------- */

export interface Table {
  allowImport?: boolean; allowExport?: boolean;
  restricted?: boolean;
  id: string;
  baseId: string;
  name: string;
  description: string | null;
  primaryFieldId: string;
  position: number;
  fields: Field[];
  views: View[];
  createdAt: string;
  updatedAt: string;
}

export interface CreateTableFieldInput {
  name: string;
  type: CreateTableFieldType;
  options?: FieldOptionsInput | null;
  isRequired?: boolean;
}

export interface CreateTableInput {
  name: string;
  description?: string | null;
  /** 默认「标题」 */
  primaryFieldName?: string;
  /** 主字段类型，默认单行文本；自动编号由系统生成。 */
  primaryFieldType?: PrimaryFieldType;
  fields?: CreateTableFieldInput[];
}

export interface UpdateTableInput {
  name?: string;
  description?: string | null;
}

/** 全部视图类型都有的查询配置（同 M1：null / [] 表示没有） */
export interface ViewConfigBase {
  filter: FilterGroup | null;
  sort: SortItem[];
}

/** 网格视图配置（M1 的键 + M2 的行高 / 行分组 / 列底汇总） */
export interface ViewConfig extends ViewConfigBase {
  /** 只列可见字段；不在列表里的字段排在最后 */
  fieldOrder: string[];
  hiddenFieldIds: string[];
  columnWidth: Record<string, number>;
  /** 36（默认）/ 56 / 88 */
  rowHeight: RowHeight;
  /** 行分组字段；null = 不分组 */
  groupFieldId: string | null;
  groupOrder?: 'default' | 'count_asc' | 'count_desc';
  /** 列底汇总 { 字段id: fn } */
  summaries: Record<string, SummaryFn>;
}

export type WorkspaceRole = 'viewer' | 'commenter' | 'editor' | 'admin' | 'owner';

interface ViewBase {
  id: string;
  tableId: string;
  name: string;
  position: number;
  createdAt: string;
  updatedAt: string;
  /** A3：null/缺省 = 表内现有访问；数组 = 仅这些角色可见，admin/owner 可恢复 */
  visibleRoles?: WorkspaceRole[] | null;
  /** V4 视图锁：collaborative 协作（默认，谁都能改配置）/ locked 锁定（管理员先解锁才能改）；旧数据可能没有这个键 */
  lock?: ViewLock;
  /** V4 配置版本：保存配置 / 锁变化 / 系统清理各 +1；PATCH 带上页面加载时的版本，过期 → 412 VERSION_CONFLICT */
  configVersion?: number;
}

export interface GridView extends ViewBase {
  type: 'grid';
  config: ViewConfig;
}
export interface KanbanView extends ViewBase {
  type: 'kanban';
  config: KanbanViewConfig;
}
export interface GalleryView extends ViewBase {
  type: 'gallery';
  config: GalleryViewConfig;
}
export interface CalendarView extends ViewBase {
  type: 'calendar';
  config: CalendarViewConfig;
}
export interface GanttView extends ViewBase {
  type: 'gantt';
  config: GanttViewConfig;
}
export interface FormView extends ViewBase {
  type: 'form';
  config: FormViewConfig;
  /** GET /views/:viewId 对表单视图多返回 shareToken（没生成过为 null）；列表接口里可能没有 */
  shareToken?: string | null;
}

/** 视图：类型在建视图时定下、之后不能改（按 type 区分 config 的形状） */
export type View = GridView | KanbanView | GalleryView | CalendarView | GanttView | FormView;

export interface CreateViewInput {
  type: ViewType;
  /** 1–100 字，同一表内可以重名 */
  name: string;
  /** 没传的键由服务端补默认值 */
  config?: Partial<AnyViewConfig>;
}

/** config 是顶层键的部分合并：只替换出现的键；嵌套对象（目前只有 form）整体替换 */
export interface UpdateViewInput {
  name?: string;
  config?: Partial<AnyViewConfig>;
  /** 页面加载视图时拿到的 configVersion；与服务端不一致 → 412，锁着 → 409 VIEW_LOCKED */
  configVersion?: number;
}

/* ---------- 视图锁（V4，合同 API-M2 §2.1.2） ---------- */

export type LockMode = 'collaborative' | 'locked';

export interface ViewLock {
  mode: LockMode;
  /** 锁定者；解锁后只剩 mode */
  lockedBy?: string;
  lockedAt?: string;
}

export interface SetViewLockInput {
  mode: LockMode;
}

export interface ViewLockResponse {
  lock: ViewLock;
  /** 锁着时为 false：所有人（含管理员）都要先解锁才能改配置 */
  canConfigure: boolean;
}

export interface ReorderViewsInput {
  /** 必须恰好是这张表全部未删视图 */
  viewIds: string[];
}

/* ---------- Record ---------- */

export type CellValue = string | number | boolean | string[] | FileRef[] | null;
export type RecordData = Record<string, CellValue>;

export interface RecordItem {
  id: string;
  tableId: string;
  /** 从 1 起，每次写 +1，乐观锁依据 */
  version: number;
  data: RecordData;
  /** M7-B（D8）：rollup / conditionalRollup 的读时计算值，键 = 派生字段短键（与 data 同键规则）；不混进 data。表里没有派生字段时不出现 */
  derived?: Record<string, unknown>;
  formulaErrors?: Record<string, string>;
  createdAt: string;
  updatedAt: string;
  createdBy: string;
  updatedBy: string;
}

/* ---------- 筛选 / 排序 / 查询 ---------- */

export type FilterConj = 'and' | 'or';

export type FilterOp =
  | 'eq'
  | 'neq'
  | 'ieq'
  | 'nieq'
  | 'contains'
  | 'not_contains'
  | 'starts_with'
  | 'ends_with'
  | 'is_empty'
  | 'is_not_empty'
  | 'gt'
  | 'gte'
  | 'lt'
  | 'lte'
  | 'in'
  | 'not_in'
  | 'is_between'
  | 'is_within'
  | 'is_checked'
  | 'is_not_checked'
  | 'not_contains_all'
  | 'contains_all';

export interface FilterRule {
  fieldId: string;
  op: FilterOp;
  value?: unknown;
  value2?: unknown;
}

export interface FilterGroup {
  conj: FilterConj;
  children: FilterNode[];
}
export type FilterNode = FilterGroup | FilterRule;

export interface SortItem {
  fieldId: string;
  direction: 'asc' | 'desc';
}

export interface SearchParams {
  /** 不传 → 用视图保存的；传 null → 明确不用 */
  filter?: FilterGroup | null;
  sort?: SortItem[] | null;
  /** 默认 50，最大 1000 */
  limit?: number;
  cursor?: string | null;
  /** 浏览器 IANA 时区，用于相对日期区间 */
  timeZone?: string;
  /** M2：按字段分组（一个字段 id 或 §2.2 的对象）；不传时响应没有 recordGroups */
  groupBy?: GroupByInput;
}

export interface SearchPage {
  orderVersion?: number;
  limit: number;
  nextCursor: string | null;
  /** 只在第一页返回 */
  total: number | null;
}

export interface SearchResponse {
  records: RecordItem[];
  page: SearchPage;
  /** 与 records 等长、一一对应的组 key（§2.2）；只在带 groupBy 查询时出现 */
  recordGroups?: (string | null)[];
}

/* ---------- 批量 ---------- */

export interface BulkInput {
  inserts?: { data: RecordData }[];
  updates?: { id: string; expectedVersion?: number; data: RecordData }[];
  deletes?: { id: string; expectedVersion?: number }[];
}

export interface BulkResponse {
  inserted: RecordItem[];
  updated: RecordItem[];
  deleted: string[];
}

/* ---------- 链接候选 picker（合同 API-M7 §1.4） ---------- */

export interface LinkCandidate {
  /** 目标记录 id */
  id: string;
  /** 主字段显示文本 */
  primary: string;
}

export interface LinkCandidatesPage {
  items: LinkCandidate[];
  /** 翻页游标；null = 没有下一页 */
  nextCursor: string | null;
}

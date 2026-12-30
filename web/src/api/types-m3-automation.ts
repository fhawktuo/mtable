/** 接口合同（docs/API-M3.md §4 自动化、§5 按钮点击）的 TypeScript 类型。 */
import type { FilterGroup, SortItem } from './types';
import type { Conditions, PlanConfig, ProcessingStep } from './importPlans';
import type { WebhookReceivedConfig } from './types-m12-hooks';

/* ---------- 触发器 ---------- */

export type TriggerType =
  | 'manual'
  | 'file_uploaded'
  | 'record_created'
  | 'record_deleted'
  | 'record_updated'
  | 'record_enters_condition'
  | 'schedule'
  | 'form_submitted'
  | 'button_clicked'
  | 'relative_date'
  | 'webhook_received';

/** 收到 Webhook（合同 API-M12 §2）：触发器声明输入字段，外部系统向入站端点 POST JSON */
export type WebhookReceivedTrigger = { type: 'webhook_received'; config: WebhookReceivedConfig };

export interface RecordCreatedConfig {
  /** after 满足才触发 */
  condition: FilterGroup | null;
}

export interface RecordUpdatedConfig {
  /** null / 空数组 = 任意字段变化 */
  watchFieldIds: string[] | null;
  condition: FilterGroup | null;
}

export interface RecordEntersConditionConfig {
  /** 修改后满足、修改前不满足的那一次 */
  condition: FilterGroup | null;
}

export interface ScheduleConfig {
  every: 'day' | 'week' | 'month';
  /** HH:MM，按服务端时区 */
  time: string;
  /** 1 = 周一 … 7 = 周日；every = week 时必填 */
  weekday?: number;
  /** 1–28；every = month 时必填 */
  monthDay?: number;
}

export interface FormSubmittedConfig {
  viewId: string;
}

export interface ButtonClickedConfig {
  fieldId: string;
}

export interface RelativeDateConfig {
  /** 日期 / 日期时间字段 */
  fieldId: string;
  /** 0–365：日期 = 今天 + daysBefore 的记录各触发一次 */
  daysBefore: number;
  time: string;
}

/** 手动 / 文件上传触发器声明的运行时变量：立即运行时填写，步骤里用 {{vars.key}} 取值 */
export interface AutomationVariable {
  key: string;
  description?: string;
  required?: boolean;
  default?: string;
}

export type Trigger =
  | { type: 'manual'; config: { variables?: AutomationVariable[] } }
  | { type: 'file_uploaded'; config: { sampleColumns?: string[]; variables?: AutomationVariable[] } }
  | { type: 'record_created'; config: RecordCreatedConfig }
  | { type: 'record_deleted'; config: RecordCreatedConfig }
  | { type: 'record_updated'; config: RecordUpdatedConfig }
  | { type: 'record_enters_condition'; config: RecordEntersConditionConfig }
  | { type: 'schedule'; config: ScheduleConfig }
  | { type: 'form_submitted'; config: FormSubmittedConfig }
  | { type: 'button_clicked'; config: ButtonClickedConfig }
  | { type: 'relative_date'; config: RelativeDateConfig }
  | WebhookReceivedTrigger;

/* ---------- 步骤 ---------- */

export type StepType = 'run_automation' | 'ai_generate' | 'update_record' | 'create_record' | 'find_records' | 'send_notification' | 'http_request' | 'process_data' | 'filter_data' | 'join_data' | 'deduplicate' | 'drop_columns' | 'import_records' | 'branch' | 'loop';

export type HttpMethod = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';

/** 更新谁：触发记录 / 指定记录（可用模板）/ 前面某个「查询记录」步骤查到的每一条 */
export type UpdateTarget =
  | { kind: 'trigger' }
  | { kind: 'record'; recordId: string }
  | { kind: 'step'; stepKey: string };

/** 字段 id → 值；字符串值可以带 {{…}} 模板（整个值恰是一个占位符时保留类型） */
export type StepFields = Record<string, unknown>;

export interface UpdateRecordConfig {
  tableId: string;
  target: UpdateTarget;
  fields: StepFields;
}

export interface CreateRecordConfig {
  tableId: string;
  fields: StepFields;
}

export interface FindRecordsConfig {
  tableId: string;
  /** 筛选值也可以带模板 */
  filter: FilterGroup | null;
  sort: SortItem[];
  /** 1–100 */
  limit: number;
}

export type NotifyTo = { kind: 'base' } | { kind: 'users'; userIds: string[] };
export type NotificationChannel = 'in_app' | 'email' | 'dingtalk' | 'wecom';

export interface SendNotificationConfig {
  to: NotifyTo;
  channels?: NotificationChannel[];
  title: string;
  body: string | null;
  /** 通知能点回的那条记录（可用模板） */
  recordId: string | null;
}

export interface HttpRequestConfig {
  url: string;
  method: HttpMethod;
  headers: Record<string, string> | null;
  body: string | null;
}

export type BranchSource = { kind: 'trigger' } | { kind: 'item' } | { kind: 'step'; stepKey: string; index: number };

interface StepBase {
  /** ^[a-z][a-z0-9_]{0,31}$，一条自动化内唯一；后面的步骤用 {{steps.<key>.…}} 引用输出 */
  key: string;
  name: string | null;
}

export type Step =
  | (StepBase & { type: 'process_data'; config: { input: string; operations: ProcessingStep[] } })
  | (StepBase & { type: 'filter_data'; config: { input: string; conditions: Conditions } })
  | (StepBase & { type: 'join_data'; config: RowMatchConfig })
  | (StepBase & { type: 'deduplicate'; config: RowMatchConfig })
  | (StepBase & { type: 'drop_columns'; config: { input: string; columns: string[] } })
  | (StepBase & { type: 'import_records'; config: { input: string; plan: PlanConfig } })
  | (StepBase & { type: 'update_record'; config: UpdateRecordConfig })
  | (StepBase & { type: 'create_record'; config: CreateRecordConfig })
  | (StepBase & { type: 'find_records'; config: FindRecordsConfig })
  | (StepBase & { type: 'run_automation'; config: { automationId: string; variables: Record<string,string> } })
  | (StepBase & { type: 'ai_generate'; config: { connectionId: string; prompt: string; inputFields: string[]; maxTokens: number; outputKeys: string[] } })
  | (StepBase & { type: 'send_notification'; config: SendNotificationConfig })
  | (StepBase & { type: 'http_request'; config: HttpRequestConfig })
  | (StepBase & { type: 'branch'; config: { source: BranchSource; condition: FilterGroup; thenSteps: Step[]; elseSteps: Step[] } })
  | (StepBase & { type: 'loop'; config: { findStepKey: string; steps: Step[] } });

export interface FlowGraph {
  positions: Record<string, { x: number; y: number }>;
  edges: { source: string; target: string }[];
}

/* ---------- 自动化 ---------- */

export interface Automation {
  id: string;
  baseId: string;
  /** 触发器的上下文表 */
  tableId: string;
  name: string;
  description: string | null;
  /** 编辑中的版本：有草稿是草稿，没有是线上的 */
  trigger: Trigger;
  steps: Step[];
  graph?: FlowGraph | null;
  /** 已发布且 active 才会触发 */
  active: boolean;
  /** null = 从未发布 */
  publishedAt: string | null;
  hasDraft: boolean;
  lastRunAt: string | null;
  lastRunStatus: RunStatus | null;
  /** 定时 / 临近日期触发器的下一次时间：按线上版本算，已发布且启用才有值 */
  nextRunAt: string | null;
  createdAt: string;
  updatedAt: string;
}

/** 新建 / 整体替换（PUT）的请求体 */
export interface AutomationInput {
  tableId: string;
  name: string;
  description?: string | null;
  trigger: Trigger;
  steps: Step[];
  graph?: FlowGraph | null;
}

export interface UpdateAutomationMeta {
  name?: string;
  description?: string | null;
  /** true 需要已发布，否则 409 AUTOMATION_NOT_PUBLISHED */
  active?: boolean;
}

/* ---------- 运行 ---------- */

export type RunStatus = 'queued' | 'running' | 'review' | 'success' | 'failed';
export type StepRunStatus = 'success' | 'failed' | 'skipped';

/** 这次运行的触发上下文；键恒在，没有就 null */
export interface RunTrigger {
  type: TriggerType;
  recordId: string | null;
  fieldId: string | null;
  time: string | null;
  /** YYYY-MM-DD（相对日期） */
  date: string | null;
  viewId: string | null;
  /** 手动跑 / 重新运行的是 true */
  manual: boolean;
}

export interface StepResult {
  key: string;
  /** 节点名称（运行时的），旧日志里没有 */
  name?: string | null;
  type: StepType;
  status: StepRunStatus;
  ms: number;
  /** 人话，只写路径名和原因，不写值 */
  error: string | null;
  /** 只放状态码这类非业务值 */
  detail: unknown;
}

export interface Run {
  id: string;
  automationId: string;
  status: RunStatus;
  trigger: RunTrigger;
  /** queued 时是 [] */
  steps: StepResult[];
  /** step 为空表示还没跑到任何节点（触发阶段）；stepName 是节点名称 */
  error: { step: string; stepName?: string | null; message: string } | null;
  createdAt: string;
  startedAt: string | null;
  finishedAt: string | null;
}

export interface RunPage {
  runs: Run[];
  nextCursor: string | null;
}

export interface RunParams {
  limit?: number;
  cursor?: string | null;
  status?: RunStatus;
}

/* ---------- 按钮点击 ---------- */

export interface ClickResult {
  runId: string;
  /** true = 1 秒内的重复点击被合并，runId 与上一次相同 */
  merged: boolean;
}

interface RowMatchConfig {
    input: string; keys: string[]; sourceKeys: string[]; tableId?: string | null;
    mappings: {source: string; output: string}[]; when?: Conditions | null; candidates?: Conditions | null; reviewMissing?: boolean;
  }

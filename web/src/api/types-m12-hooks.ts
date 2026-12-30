/** 接口合同（docs/API-M12.md 入站 Webhook 触发）的 TypeScript 类型。 */

/* ---------- 触发器配置 ---------- */

export type HookMode = 'bearer' | 'signature';
export type HookFieldType = 'string' | 'number' | 'boolean';

/** 触发器声明的一个输入字段：名字规则同步骤 key；maxLength 只对 string 有意义（字符数，默认 1000） */
export interface HookField {
  name: string;
  type: HookFieldType;
  required: boolean;
  maxLength?: number;
}

/** `webhook_received` 的 config：字段 1–32 个、至少一个必填；retentionDays 1–90（默认 7）；sample 只校验映射 */
export interface WebhookReceivedConfig {
  fields: HookField[];
  retentionDays?: number;
  sample?: Record<string, unknown> | null;
}

/* ---------- 入站端点（管理面；合同 API-M12 §3） ---------- */

export interface HookEndpointInfo {
  endpointId: string;
  automationId: string;
  mode: HookMode;
  status: 'enabled' | 'disabled';
  version: number;
  /** 发布版触发器的字段快照 */
  fields: HookField[];
  retentionDays: number;
  /** `/api/v1/public/hooks/<id>`，拼上站点地址就是投递地址 */
  path: string;
  createdAt: string;
  rotatedAt: string | null;
  disabledAt: string | null;
  createdBy: { id: string | null; name: string | null };
}

/** 创建 / 重新生成：credential 只在这个响应里出现一次 */
export interface HookEndpointCreated extends HookEndpointInfo {
  credential: string;
}

export interface HookEndpointRotated {
  endpointId: string;
  version: number;
  credential: string;
}

/* ---------- 公开面（匿名；合同 API-M12 §4） ---------- */

export interface HookReceived {
  /** 受理号 */
  receipt: string;
  /** 同事件号同内容重投：true，受理号与第一次相同 */
  duplicate: boolean;
}

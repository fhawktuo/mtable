import { http } from './client';

/** 断点原因（合同 docs/API-M10.md §1.1）：链本身的三个、日志行的三个。 */
export type AuditReason = 'CHAIN_GAP' | 'CHAIN_BROKEN' | 'CHAIN_HEAD_MISMATCH' | 'ROW_CHANGED' | 'ROW_MISSING' | 'UNKNOWN_ALGO';

export interface AuditBroken {
  seq: number;
  rowId: string | null;
  reason: AuditReason;
}

/** 一条链（= 一张日志表）的校验结果 */
export interface AuditChainStatus {
  chain: string;
  /** 链头 seq（入链了多少条） */
  seq: number;
  head: string;
  verifiedSeq: number;
  verifiedHead: string;
  ok: number;
  /** 行没了，但入链时间早于保留期：按期清理 */
  purged: number;
  /** 行没了，但删之前入过链 release：回收站彻底删除 */
  released: number;
  brokenTotal: number;
  /** 断点明细（最多 200 条） */
  broken: AuditBroken[];
  /** 日志表里有、链里没有的行数 */
  unlinked: number;
  lastVerifiedAt: string;
}

/** 锚点状况（合同 §1.5）：worker 的锚点循环每轮更新 */
export interface AnchorHealth {
  /** 最新锚点的 seq；一个都没有 = 0 */
  latestSeq: number;
  latestAt: string | null;
  /** 链头比最新锚点新，等下一个节拍 */
  pending: boolean;
  /** 链头变了却超过告警时长没有新锚点：页面亮红条 */
  overdue: boolean;
  /** 启用中的锚点目标：objectLock / dingtalk */
  sinks: string[];
  /** 还没写到所有启用目标上的锚点数 */
  unpublished: number;
  /** 最近一次写锚点 / 发布失败的原因 */
  error: string | null;
}

/** 从数据库之外核对锚点的结果（合同 §1.4）：只认状态不抛错 */
export interface RecordGap {
  tableId: string;
  tableName: string;
  recordId: string;
  version: number;
  revisions: number;
}

export interface ReconcileReport {
  checkedAt: string;
  records: number;
  gapTotal: number;
  gaps: RecordGap[];
  error: string | null;
}

export interface ExternalCheck {
  ok: boolean;
  checkedAt: string;
  /** 比对了几个锚点 */
  compared: number;
  /** 桶里读回来的和库里记的不一样 */
  mismatched: number[];
  /** 库里有、桶里没有 */
  missing: number[];
  /** 桶里有、库里没有 */
  extra: number[];
  error: string | null;
}

export interface AuditStatus {
  chains: AuditChainStatus[];
  /** 最近一次是不是从头校验 */
  full: boolean;
  checkedAt: string | null;
  ok: boolean;
  /** 校验本身没跑完时的原因；有它时 chains 可能是半截的 */
  error: string | null;
  anchor: AnchorHealth;
  /** 数据库内锚点链和链头的校验结果 */
  anchorVerification?: { ok: boolean; broken: number[]; headMismatches: string[] } | null;
  /** 对账（P4）：记录的 version 和变更历史行数对不对得上；没跑过是 null */
  reconcile?: ReconcileReport | null;
  /** 最近一次从数据库之外核对的结果；没核对过是 null */
  external: ExternalCheck | null;
}

export interface AuditAnchor {
  seq: number;
  /** 打包进去的链头：{ 链名: { seq, head } } */
  heads: Record<string, { seq: number; head: string }>;
  prevHash: string;
  hash: string;
  createdAt: string;
  /** 已经发布到了哪里，各自的时间 */
  published: { sink: string; at: string }[];
}

export interface AuditAnchorPage {
  anchors: AuditAnchor[];
  nextCursor: string | null;
}

/** 最近一次校验的结果；worker 启动时全量、之后每 10 秒增量，页面只读不算 */
export function getAuditStatus(): Promise<AuditStatus> {
  return http.get<AuditStatus>('/audit/status');
}

/** 立即校验一次。full = 从头对（大库慢）；external = 顺便把最新 50 个锚点从数据库之外读回来核对 */
export function verifyAudit(full: boolean, external = false): Promise<AuditStatus> {
  return http.get<AuditStatus>('/audit/verify', { full: full ? '1' : '0', ...(external ? { external: '1' } : {}) });
}

export function listAuditAnchors(limit = 50, cursor?: string): Promise<AuditAnchorPage> {
  return http.get<AuditAnchorPage>('/audit/anchors', { limit: String(limit), ...(cursor ? { cursor } : {}) });
}

/** 操作日志里的一行（合同 "1.3）：谁、在什么时候、对什么、做了什么、改了哪些键 */
export interface AuditActor {
  id: string | null;
  /** user | public_form | automation | system */
  kind: string;
  /** 当时的名字快照；用户已删或没有身份时为 null */
  name: string | null;
}

export interface AuditLogItem {
  id: string;
  createdAt: string;
  baseId: string | null;
  baseName: string | null;
  actor: AuditActor;
  action: string;
  targetType: string;
  targetId: string | null;
  targetName: string | null;
  before: Record<string, unknown> | null;
  after: Record<string, unknown> | null;
  source: { ip?: string; userAgent?: string; requestId?: string; mcpKeyId?: string } | null;
  requestId: string | null;
}

export interface AuditLogPage {
  items: AuditLogItem[];
  nextCursor: string | null;
}

export interface AuditLogQuery {
  baseId?: string;
  actorId?: string;
  actorKind?: string;
  action?: string;
  targetType?: string;
  since?: string;
  until?: string;
  limit?: number;
  cursor?: string;
}

/** 操作日志，新的在前；cursor 不透明，翻页时原样带回 */
export function listAuditLogs(q: AuditLogQuery = {}): Promise<AuditLogPage> {
  const params: Record<string, string> = {};
  for (const [k, v] of Object.entries(q)) if (v !== undefined && v !== '') params[k] = String(v);
  return http.get<AuditLogPage>('/audit/logs', params);
}

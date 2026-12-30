import type { AuditLogItem, AuditStatus } from '@/api/audit';

/** 链名 = 日志表名；页面上说人话 */
export const CHAIN_LABELS: Record<string, string> = {
  record_revision: '记录变更历史',
  app_setting_log: '系统设置修改',
  mcp_call: 'MCP 调用',
  llm_call: '模型调用',
  audit_log: '操作日志',
};

export const REASON_LABELS: Record<string, string> = {
  CHAIN_GAP: '链断了一截（有链行被删）',
  CHAIN_BROKEN: '链哈希对不上（链行被改）',
  CHAIN_HEAD_MISMATCH: '链头和链尾不一致（删了链尾又改回链头）',
  ROW_CHANGED: '日志行被改过',
  ROW_MISSING: '日志行不见了',
  UNKNOWN_ALGO: '不认识的哈希算法版本',
};

/** 锚点目标名 = 设置里的键 */
export const SINK_LABELS: Record<string, string> = {
  objectLock: '对象存储 Object Lock',
  dingtalk: '钉钉审计群',
};

/** 断点 + 游离，页面上的那个总数 */
export function brokenTotal(s: AuditStatus): number {
  return s.chains.reduce((n, c) => n + c.brokenTotal + c.unlinked, 0)
    + (s.anchorVerification?.broken.length ?? 0) + (s.anchorVerification?.headMismatches.length ?? 0);
}

export const chainLabel = (chain: string) => CHAIN_LABELS[chain] ?? chain;
export const reasonLabel = (reason: string) => REASON_LABELS[reason] ?? reason;
export const sinkLabel = (sink: string) => SINK_LABELS[sink] ?? sink;
export const shortHash = (h: string) => (h.length > 16 ? `${h.slice(0, 16)}…` : h);

/** 动作词表（方案 "6.2，只增不改） */
export const ACTION_LABELS: Record<string, string> = {
  create: '新建',
  update: '修改',
  delete: '删除',
  restore: '恢复',
  purge: '彻底删除',
  grant: '授权',
  revoke: '收回',
  role_change: '改角色',
  login: '登录',
  logout: '登出',
  login_failed: '登录失败',
  password_change: '改密码',
  export: '导出',
  share: '分享',
  unshare: '取消分享',
  override: '人工修正',
  publish: '发布',
  unpublish: '取消发布',
  apply: '应用',
};

export const TARGET_LABELS: Record<string, string> = {
  base: '数据空间',
  table: '表',
  field: '字段',
  view: '视图',
  dashboard: '仪表盘',
  dashboard_filter: '仪表盘筛选',
  dashboard_widget: '仪表盘组件',
  automation: '自动化',
  webhook: 'Webhook',
  hook_endpoint: '入站 Webhook 端点',
  mcp_key: 'MCP key',
  import_plan: '导入方案',
  member: '成员',
  user: '用户',
  setting: '系统设置',
  llm_connection: '模型连接',
  llm_call: '模型调用',
};

export const ACTOR_KIND_LABELS: Record<string, string> = { user: '用户', public_form: '公开表单', automation: '自动化', system: '系统' };

/** before / after 里常见的键；不在表里的原样显示键名 */
const KEY_LABELS: Record<string, string> = {
  name: '名称', icon: '图标', color: '颜色', description: '说明', role: '角色', email: '邮箱', type: '类型',
  config: '配置', url: '地址', method: '方法', active: '启用', isRequired: '必填', isUnique: '唯一', shared: '分享',
  rotated: '已轮换', revoked: '已撤销', draftDiscarded: '草稿已丢弃', scopes: '权限范围', hasSecret: '带密钥', secret: '密钥',
  fileName: '文件', tableId: '表', viewId: '视图', changedPaths: '改动的设置项', model: '模型', finalValue: '最终值', runId: '运行',
  rowNumber: '行号', outputColumn: '输出列', rows: '行数', title: '标题',
};

export const actionLabel = (a: string) => ACTION_LABELS[a] ?? a;
export const targetLabel = (t: string) => TARGET_LABELS[t] ?? t;
export const actorLabel = (a: { kind: string; name: string | null }) =>
  a.name ?? (a.kind === 'user' ? '（无身份）' : (ACTOR_KIND_LABELS[a.kind] ?? a.kind));

/** 改了哪些键：取 before / after 键的并集（密钥类只记路径，正好） */
export function changeSummary(item: Pick<AuditLogItem, 'before' | 'after'>): string {
  const keys = new Set<string>();
  for (const o of [item.before, item.after]) if (o) for (const k of Object.keys(o)) keys.add(k);
  return [...keys].map((k) => KEY_LABELS[k] ?? k).join('、');
}

export const ACTION_OPTIONS = Object.entries(ACTION_LABELS).map(([value, label]) => ({ value, label }));
export const TARGET_OPTIONS = Object.entries(TARGET_LABELS).map(([value, label]) => ({ value, label }));

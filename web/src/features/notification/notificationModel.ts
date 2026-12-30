import type { Notification } from '@/api/notifications';

const pad2 = (n: number) => String(n).padStart(2, '0');

const MIN = 60_000;
const HOUR = 3_600_000;
const DAY = 86_400_000;

const startOfDay = (ms: number) => {
  const d = new Date(ms);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
};

/** 相对时间：刚刚 / N 分钟前 / N 小时前（今天内）/ 昨天 HH:mm / MM-DD HH:mm / YYYY-MM-DD */
export function relativeTime(iso: string, now: number = Date.now()): string {
  const ms = Date.parse(iso);
  if (Number.isNaN(ms)) return iso;
  const diff = now - ms;
  if (diff < MIN) return '刚刚';
  if (diff < HOUR) return `${Math.floor(diff / MIN)} 分钟前`;
  const d = new Date(ms);
  const hm = `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
  const days = Math.round((startOfDay(now) - startOfDay(ms)) / DAY);
  if (days < 1) return `${Math.floor(diff / HOUR)} 小时前`;
  if (days === 1) return `昨天 ${hm}`;
  const md = `${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
  return d.getFullYear() === new Date(now).getFullYear() ? `${md} ${hm}` : `${d.getFullYear()}-${md}`;
}

/** 点开一条通知去哪：有表和记录 → 表页，用 ?record= 打开这条记录的抽屉；否则到数据空间 */
export function notificationLink(n: Pick<Notification, 'baseId' | 'tableId' | 'recordId'> & { kind?: Notification['kind']; commentId?: string | null }): string {
  // 评论里被提及 / 回复：直接开到记录的「评论」页签，带到那一串（comment 定位，高亮并滚过去）
  // 导入做完 / 导出可以下了：到数据空间设置的「导入导出」页签
  if (n.kind === 'import_finished' || n.kind === 'export_ready') return `/bases/${n.baseId}/settings/import-export`;
  if (n.tableId && n.recordId) {
    const comment = n.kind === 'mention' && n.commentId ? `&comment=${n.commentId}` : '';
    return `/bases/${n.baseId}/${n.tableId}?record=${n.recordId}${n.kind === 'mention' ? '&comments=1' : ''}${comment}`;
  }
  return `/bases/${n.baseId}`;
}

/** 列表里「哪来的」：Base 名 · 自动化名（已删的说明一下）；其它来源写明是哪一类 */
export function notificationSource(n: Pick<Notification, 'baseName' | 'automationName' | 'kind' | 'actor'>): string {
  const base = n.baseName ?? '已删除的数据空间';
  if (n.kind === 'automation') return n.automationName ? `${base} · ${n.automationName}` : base;
  return `${base} · ${KIND_LABEL[n.kind]}`;
}

/** 通知来源的名字（铃铛里按 kind 换图标 / 文案） */
export const KIND_LABEL: Record<Notification['kind'], string> = {
  automation: '自动化',
  mention: '评论',
  record_updated: '关注的记录',
  form_submitted: '公开表单',
  import_finished: '导入',
  export_ready: '导出',
};

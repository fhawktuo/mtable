import type { Dashboard, DashboardLayout, Widget, WidgetSource, WidgetType } from '../src/api/types-m2-dash.js';
import type { FilterGroup } from '../src/api/types.js';
import { isDeleted, liveFields, liveTables, type MockDb } from './db.js';
import { nowIso, uuid7 } from './util.js';
import type { DashStore } from './dash-store.js';

/**
 * 给演示 Base「家庭经营」预置两个仪表盘，覆盖八种组件。
 * 表 / 字段 / 选项都按名字找，找不到的组件直接跳过，这样种子数据改了也不会预置出算不出数的组件。
 */

interface SeedCtx {
  tableId: (name: string) => string | undefined;
  fieldId: (table: string, field: string) => string | undefined;
  choice: (table: string, field: string, name: string) => string | null;
}

interface SeedWidget {
  type: WidgetType;
  title: string;
  layout: DashboardLayout;
  /** 依赖的表 / 字段不存在时返回 null，这个组件就不预置 */
  source: (c: SeedCtx) => WidgetSource | null;
}

/** 收支流水里要用的字段 id；任何一个缺失就放弃这个组件 */
function ledger(c: SeedCtx, fn: (i: { table: string; amount: string; kind: string; cat: string; tags: string; date: string; summary: string; expense: string }) => WidgetSource | null): WidgetSource | null {
  const table = c.tableId('收支流水');
  if (!table) return null;
  const ids = {
    table,
    amount: c.fieldId('收支流水', '金额'),
    kind: c.fieldId('收支流水', '类型'),
    cat: c.fieldId('收支流水', '分类'),
    tags: c.fieldId('收支流水', '标签'),
    date: c.fieldId('收支流水', '日期'),
    summary: c.fieldId('收支流水', '摘要'),
    expense: c.choice('收支流水', '类型', '支出') ?? undefined,
  };
  if (Object.values(ids).some((v) => !v)) return null;
  return fn(ids as { table: string; amount: string; kind: string; cat: string; tags: string; date: string; summary: string; expense: string });
}

function tasks(c: SeedCtx, fn: (i: { table: string; task: string; status: string; owner: string; due: string; done: string }) => WidgetSource | null): WidgetSource | null {
  const table = c.tableId('任务');
  if (!table) return null;
  const ids = {
    table,
    task: c.fieldId('任务', '标题'),
    status: c.fieldId('任务', '状态'),
    owner: c.fieldId('任务', '负责人'),
    due: c.fieldId('任务', '截止日'),
    done: c.choice('任务', '状态', '完成') ?? undefined,
  };
  if (Object.values(ids).some((v) => !v)) return null;
  return fn(ids as { table: string; task: string; status: string; owner: string; due: string; done: string });
}

/** 类型 = 支出 */
const expenseFilter = (i: { kind: string; expense: string }): FilterGroup => ({
  conj: 'and',
  children: [{ fieldId: i.kind, op: 'eq', value: i.expense }],
});

const SEED_NOTE = [
  '## 看板怎么用',
  '',
  '- **每月 1 号结账**：先核对「已对账」，再看 *本月支出* 的变化。',
  '- 点柱状图的扇区、柱子或透视表的格子可以 **下钻** 看原始记录。',
  '- 数据来自 [收支流水](/bases) ，新增记录后点右上角 **刷新**。',
].join('\n');

const SEED: { name: string; widgets: SeedWidget[] }[] = [
  {
    name: '家庭看板',
    widgets: [
      {
        type: 'metric', title: '本月支出', layout: { x: 0, y: 0, w: 3, h: 2 },
        source: (c) => ledger(c, (i) => ({
          tableId: i.table,
          filter: { conj: 'and', children: [{ fieldId: i.date, op: 'is_within', value: 'this_month' }, { fieldId: i.kind, op: 'eq', value: i.expense }] },
          aggregate: { fieldId: i.amount, fn: 'sum' },
        })),
      },
      {
        type: 'bar', title: '各类别支出', layout: { x: 3, y: 0, w: 6, h: 4 },
        source: (c) => ledger(c, (i) => ({ tableId: i.table, filter: expenseFilter(i), groupBy: { fieldId: i.cat }, aggregate: { fieldId: i.amount, fn: 'sum' } })),
      },
      {
        type: 'pie', title: '支出标签构成', layout: { x: 9, y: 0, w: 3, h: 4 },
        source: (c) => ledger(c, (i) => ({ tableId: i.table, filter: expenseFilter(i), groupBy: { fieldId: i.tags }, aggregate: { fieldId: i.amount, fn: 'sum' }, limit: 6 })),
      },
      {
        type: 'line', title: '每周支出趋势', layout: { x: 0, y: 4, w: 8, h: 4 },
        source: (c) => ledger(c, (i) => ({ tableId: i.table, filter: expenseFilter(i), groupBy: { fieldId: i.date, granularity: 'week' }, aggregate: { fieldId: i.amount, fn: 'sum' } })),
      },
      {
        type: 'text', title: '说明', layout: { x: 8, y: 4, w: 4, h: 4 },
        source: () => ({ text: SEED_NOTE }),
      },
      {
        type: 'table', title: '最近 5 笔支出', layout: { x: 0, y: 8, w: 4, h: 6 },
        source: (c) => ledger(c, (i) => ({
          tableId: i.table,
          filter: expenseFilter(i),
          fieldIds: [i.summary, i.cat, i.amount, i.date],
          sort: [{ fieldId: i.date, direction: 'desc' }],
          limit: 5,
        })),
      },
      {
        type: 'pivot', title: '类别 × 月份支出', layout: { x: 4, y: 8, w: 8, h: 6 },
        source: (c) => ledger(c, (i) => ({ tableId: i.table, filter: expenseFilter(i), rowFieldId: i.cat, colFieldId: i.date, colGranularity: 'month', aggregate: { fieldId: i.amount, fn: 'sum' } })),
      },
    ],
  },
  {
    name: '项目进度',
    widgets: [
      {
        type: 'metric', title: '未完成任务', layout: { x: 0, y: 0, w: 4, h: 2 },
        source: (c) => tasks(c, (i) => ({ tableId: i.table, filter: { conj: 'and', children: [{ fieldId: i.status, op: 'not_in', value: [i.done] }] }, aggregate: { fieldId: i.task, fn: 'count' } })),
      },
      {
        type: 'hbar', title: '按负责人看任务数', layout: { x: 0, y: 2, w: 4, h: 4 },
        source: (c) => tasks(c, (i) => ({ tableId: i.table, groupBy: { fieldId: i.owner }, aggregate: { fieldId: i.task, fn: 'count' } })),
      },
      {
        type: 'area', title: '每月到期任务', layout: { x: 4, y: 0, w: 8, h: 4 },
        source: (c) => tasks(c, (i) => ({ tableId: i.table, groupBy: { fieldId: i.due, granularity: 'month' }, aggregate: { fieldId: i.task, fn: 'count' } })),
      },
      {
        type: 'pivot', title: '负责人 × 状态', layout: { x: 0, y: 6, w: 8, h: 6 },
        source: (c) => tasks(c, (i) => ({ tableId: i.table, rowFieldId: i.owner, colFieldId: i.status, aggregate: { fieldId: i.task, fn: 'count' } })),
      },
    ],
  },
];

export function seedDashboards(db: MockDb, store: DashStore): void {
  for (const base of db.bases.values()) {
    if (isDeleted(db, base.id) || base.name !== '家庭经营') continue;
    // 只在这个 Base 还没有任何仪表盘时预置，避免重复调用时重复建
    if ([...store.dashboards.values()].some((d) => d.baseId === base.id)) continue;
    const tables = liveTables(db, base.id);
    const tableByName = (name: string) => tables.find((t) => t.name === name);
    const ctx: SeedCtx = {
      tableId: (name) => tableByName(name)?.id,
      fieldId: (table, field) => {
        const meta = tableByName(table);
        return meta ? liveFields(db, meta.id).find((f) => f.name === field)?.id : undefined;
      },
      choice: (table, field, name) => {
        const meta = tableByName(table);
        const f = meta ? liveFields(db, meta.id).find((x) => x.name === field) : undefined;
        return f?.options?.choices?.find((ch) => ch.name === name)?.id ?? null;
      },
    };
    SEED.forEach((seed, si) => {
      const ts = nowIso(db.clock());
      const dashboard: Dashboard = { id: uuid7(db.clock()), baseId: base.id, name: seed.name, position: 1024 * (si + 1), createdAt: ts, updatedAt: ts };
      store.dashboards.set(dashboard.id, dashboard);
      for (const spec of seed.widgets) {
        const source = spec.source(ctx);
        if (!source) continue;
        const wts = nowIso(db.clock());
        const widget: Widget = { id: uuid7(db.clock()), dashboardId: dashboard.id, type: spec.type, title: spec.title, source, layout: spec.layout, createdAt: wts, updatedAt: wts };
        store.widgets.set(widget.id, widget);
      }
    });
  }
}
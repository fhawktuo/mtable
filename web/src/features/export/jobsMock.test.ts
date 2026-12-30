import type { ServerResponse } from 'node:http';
import { describe, expect, it } from 'vitest';
import type { CalendarView } from '@/api/types';
import { createDb, liveFields, liveRecords, liveViews, type MockDb } from '../../../mock/db';
import { registerJobRoutes } from '../../../mock/handlers-jobs';
import { Router } from '../../../mock/router';
import { identity, rules } from '../../../mock/permissions';
import { HttpError } from '../../../mock/util';

/**
 * mock 的导出接口对 .ics 的规则（预览用；真后端的规则由 crates/mt-api/tests/x1_ics_export.rs 真库验证）：
 * 只认日历视图、区间必填且合法、同步直接给 text/calendar、跳过条数走 X-Export-Skipped。
 */

function fakeRes(): ServerResponse & { headers: Record<string, string>; body: string } {
  const res = { headers: {} as Record<string, string>, body: '', statusCode: 0 };
  return Object.assign(res, {
    setHeader(k: string, v: unknown) { res.headers[k.toLowerCase()] = String(v); },
    end(chunk?: unknown) { res.body += chunk === undefined ? '' : String(chunk); },
    writeHead() {},
  }) as unknown as ServerResponse & { headers: Record<string, string>; body: string };
}

async function exportIcs(db: MockDb, viewId: string, body: Record<string, unknown>): Promise<{ res: ReturnType<typeof fakeRes>; err: HttpError | null }> {
  const r = new Router();
  registerJobRoutes(r, db);
  const resolved = r.resolve('POST', '/views/x/export');
  if (!('route' in resolved)) throw new Error('route not found');
  const res = fakeRes();
  try {
    await resolved.route.handler({ headers: {} } as never, res, { viewId }, new URLSearchParams(), body);
  } catch (err) {
    if (err instanceof HttpError) return { res, err };
    throw err;
  }
  return { res, err: null };
}

function setup(): { db: MockDb; calendar: string; other: string; tableId: string; titleId: string } {
  const db = createDb();
  const cal = [...db.views.values()].find((v) => v.type === 'calendar' && !db.deleted.has(v.id))!;
  const other = liveViews(db, cal.tableId).find((v) => v.type !== 'calendar')!;
  const titleId = liveFields(db, cal.tableId).find((f) => f.isPrimary)!.id;
  return { db, calendar: cal.id, other: other.id, tableId: cal.tableId, titleId };
}

describe('mock 导出 .ics', () => {
  it('同步导出：text/calendar、.ics 文件名、事件数与 VEVENT 一致、全天事件次日排他', async () => {
    const { db, calendar } = setup();
    const { res, err } = await exportIcs(db, calendar, { format: 'ics', from: '2026-12-01', to: '2026-12-31' });
    expect(err).toBeNull();
    expect(res.statusCode).toBe(200);
    expect(res.headers['content-type']).toBe('text/calendar; charset=utf-8');
    expect(res.headers['content-disposition']).toContain('.ics');
    const rows = Number(res.headers['x-export-rows']);
    expect(rows).toBe(14);
    expect(res.headers['x-export-skipped']).toBeUndefined();
    expect(res.body.startsWith('BEGIN:VCALENDAR\r\n')).toBe(true);
    expect(res.body).toContain('X-WR-CALNAME:日历\r\n');
    expect(res.body.split('BEGIN:VEVENT').length - 1).toBe(rows);
    // 种子里 12-31 没有事件；12-25 的「报税资料整理」结束为 12-26
    expect(res.body).toContain('DTSTART;VALUE=DATE:20261225\r\nDTEND;VALUE=DATE:20261226');
    expect(res.body).not.toContain('\uFEFF');
    const job = db.jobs.at(-1)!;
    expect(job).toMatchObject({ format: 'ics', status: 'done', rows: 14, range: { from: '2026-12-01', to: '2026-12-31' }, skipped: { noTitle: 0 } });
    expect(job.fileName.endsWith('.ics')).toBe(true);
  });

  it('标题为空的事件跳过并计数；异步走任务', async () => {
    const { db, calendar, tableId, titleId } = setup();
    const some = liveRecords(db, tableId)[0]!;
    db.records.set('r-empty', { ...some, id: 'r-empty', position: 999, data: { ...some.data, [titleId]: '  ', [liveFields(db, tableId).find((f) => f.name === '截止日')!.id]: '2026-12-30' } });
    const { res, err } = await exportIcs(db, calendar, { format: 'ics', from: '2026-12-29', to: '2026-12-31' });
    expect(err).toBeNull();
    expect(res.headers['x-export-rows']).toBe('0');
    expect(res.headers['x-export-skipped']).toBe('1');
    expect(res.body.split('BEGIN:VEVENT').length - 1).toBe(0);
    const job = db.jobs.at(-1)!;
    expect(job.skipped).toEqual({ noTitle: 1 });
    // async: true → 202 + 任务行
    const { res: r2 } = await exportIcs(db, calendar, { format: 'ics', from: '2026-12-01', to: '2026-12-31', async: true });
    expect(r2.statusCode).toBe(202);
    expect(JSON.parse(r2.body)).toMatchObject({ format: 'ics', status: 'queued', rows: 14, range: { from: '2026-12-01', to: '2026-12-31' } });
  });

  it('拒绝：非日历视图、缺区间、区间颠倒、日期不合法', async () => {
    const { db, calendar, other } = setup();
    expect((await exportIcs(db, other, { format: 'ics', from: '2026-12-01', to: '2026-12-31' })).err).toMatchObject({ status: 400, message: '只有日历视图能导出 .ics', details: { field: 'format' } });
    expect((await exportIcs(db, calendar, { format: 'ics', to: '2026-12-31' })).err).toMatchObject({ status: 400, message: '导出 .ics 需要指定开始日期', details: { field: 'from' } });
    expect((await exportIcs(db, calendar, { format: 'ics', from: '2026-12-01' })).err).toMatchObject({ status: 400, message: '导出 .ics 需要指定结束日期', details: { field: 'to' } });
    expect((await exportIcs(db, calendar, { format: 'ics', from: '2026-12-31', to: '2026-12-01' })).err).toMatchObject({ status: 400, message: '不能早于 from', details: { field: 'to' } });
    expect((await exportIcs(db, calendar, { format: 'ics', from: '2026-02-30', to: '2026-12-01' })).err).toMatchObject({ status: 400, message: '日期格式应为 YYYY-MM-DD', details: { field: 'from' } });
    expect((await exportIcs(db, calendar, { format: 'ics', from: '2000-01-01', to: '2026-12-01' })).err).toMatchObject({ status: 400, message: '一次最多导出 3680 天（约 10 年）', details: { field: 'to' } });
    expect((await exportIcs(db, calendar, { format: 'pdf' })).err).toMatchObject({ status: 400, message: 'format 只能是 csv、xlsx 或 ics' });
    expect(db.jobs).toHaveLength(0);
  });

  it('列权限：多个标题字段只藏掉一部分照常导出（标题只由可见的拼成）；全藏掉、结束字段藏掉才拒', async () => {
    const { db, calendar, tableId, titleId } = setup();
    const user = 'user-x1';
    db.auth.members.set(user, { role: 'editor', joinedAt: new Date().toISOString() });
    const fields = liveFields(db, tableId);
    const note = fields.find((f) => f.name === '备注')!;
    const start = fields.find((f) => f.name === '开始日')!;
    const cal = liveViews(db, tableId).find((v) => v.id === calendar)! as CalendarView;
    cal.config.titleFieldIds = [titleId, note.id];
    cal.config.endFieldId = start.id;
    const policy = (hiddenFieldIds: string[]) =>
      rules(db).set(tableId + '/editor', { tableId, role: 'editor', revision: 1, rowMode: 'all', filter: null, hiddenFieldIds, readOnlyFieldIds: [] });
    const run = () => identity.run(user, () => exportIcs(db, calendar, { format: 'ics', from: '2026-12-01', to: '2026-12-31' }));
    // 备注列藏掉：标题字段还剩主字段可见 → 200，标题不含备注
    policy([note.id]);
    const partial = await run();
    expect(partial.err).toBeNull();
    expect(partial.res.statusCode).toBe(200);
    expect(partial.res.body).toContain('SUMMARY:年度保险续费\r\n');
    expect(partial.res.body).not.toContain('全家意外险');
    // 主字段也藏掉：一个可见的标题字段都没有 → 400
    policy([note.id, titleId]);
    expect((await run()).err).toMatchObject({ status: 400, message: '标题字段不在可见范围内，无法导出日历', details: { field: 'format' } });
    // 结束字段藏掉 → 400（和真后端 check_visible 一致）
    policy([start.id]);
    expect((await run()).err).toMatchObject({ status: 400, message: '结束日期字段不在可见范围内，无法导出日历', details: { field: 'format' } });
  });
});

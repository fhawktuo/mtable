import type { ServerResponse } from 'node:http';
import type { JobProgress } from '../src/api/exports.js';
import type { LiveActor, LiveEntity, LiveEvent, PresenceState } from '../src/api/live.js';
import type { MockDb } from './db.js';
import { OWNER_ID, requestUser, type AuthedRequest } from './handlers-auth.js';
import { identity } from './permissions.js';
import type { Router } from './router.js';
import { badRequest, isObject, notFound, sendNoContent } from './util.js';

/**
 * mock 的实时总线（合同 API-M4 §4）：dev server 里一条内存总线，GET /events 挂成 SSE。
 * 真后端是 pg_notify → LISTEN → 攒 150 毫秒广播；这里写完库立刻发。
 * 覆盖：records.changed（所有写记录的路径）、meta.changed（Base / 表 / 字段 / 视图）、notifications.changed、presence。
 * 仪表盘 / 自动化 / Webhook 的结构变更不发（编辑器自己刷新就够）。
 */
export interface MockLive {
  emit(ev: LiveEvent): void;
  attach(res: ServerResponse): void;
}

function frame(ev: LiveEvent): string {
  return 'event: ' + ev.type + '\ndata: ' + JSON.stringify(ev) + '\n\n';
}

export function createLive(): MockLive {
  const clients = new Set<ServerResponse>();
  return {
    attach(res) {
      res.writeHead(200, {
        'Content-Type': 'text/event-stream; charset=utf-8',
        'Cache-Control': 'no-cache, no-transform',
        Connection: 'keep-alive',
        'X-Accel-Buffering': 'no',
      });
      res.write(frame({ type: 'ready' }));
      clients.add(res);
      res.on('close', () => {
        clients.delete(res);
      });
    },
    emit(ev) {
      const f = frame(ev);
      for (const c of clients) if (!c.writableEnded) c.write(f);
    },
  };
}

export function mockActor(db: MockDb): LiveActor | null {
  const u = db.auth.users.get(identity.getStore() ?? OWNER_ID);
  return u ? { id: u.id, kind: 'user', name: u.name } : null;
}

export function emitRecords(db: MockDb, tableId: string, recordIds: string[], op: string, actor = mockActor(db)): void {
  db.live.emit({
    type: 'records.changed',
    tableId,
    recordIds,
    truncated: false,
    ops: { [op]: recordIds.length },
    actor,
    at: new Date().toISOString(),
  });
}

export function emitMeta(db: MockDb, entity: LiveEntity, op: string, id: string, baseId: string, tableId: string | null): void {
  db.live.emit({ type: 'meta.changed', baseId, tableId, entity, id, op, actor: mockActor(db) });
}

/** 某条记录的评论变了：打开着这条记录的抽屉重取评论、网格重算角标 */
export function emitComments(db: MockDb, c: { tableId: string; recordId: string; id: string }, op: string): void {
  db.live.emit({ type: 'comments.changed', tableId: c.tableId, recordId: c.recordId, commentId: c.id, op });
}

/** 导入 / 导出任务变了：打开着「导入导出」页的刷新列表（合同 API-M5 §2.6） */
export function emitJobs(db: MockDb, job: { id: string; baseId: string; jobType: string; status: string; progress: JobProgress | null }): void {
  db.live.emit({ type: 'jobs.changed', baseId: job.baseId, jobId: job.id, jobType: job.jobType, status: job.status, progress: job.progress });
}

export function emitNotifications(db: MockDb): void {
  db.live.emit({ type: 'notifications.changed' });
}

const STATES: PresenceState[] = ['viewing', 'editing', 'gone'];

export function registerLiveRoutes(r: Router, db: MockDb): void {
  r.get('/events', async (_req, res) => {
    db.live.attach(res);
  });
  const presence = async (req: AuthedRequest, res: ServerResponse, body: unknown, fallback: PresenceState) => {
    if (!isObject(body)) throw badRequest('请求体必须是 JSON 对象');
    const tableId = typeof body.tableId === 'string' ? body.tableId : '';
    const meta = db.tables.get(tableId);
    if (!meta || db.deleted.has(tableId)) throw notFound('表');
    const state = body.state === undefined ? fallback : body.state;
    if (!STATES.includes(state as PresenceState)) throw badRequest('state 只能是 viewing / editing / gone', { field: 'state' });
    const user = requestUser(req, db);
    db.live.emit({
      type: 'presence',
      tableId,
      recordId: typeof body.recordId === 'string' ? body.recordId : null,
      fieldId: typeof body.fieldId === 'string' ? body.fieldId : null,
      userId: user.id,
      userName: user.name,
      state: state as PresenceState,
    });
    sendNoContent(res);
  };
  r.put('/presence', async (req, res, _p, _q, body) => presence(req as AuthedRequest, res, body, 'viewing'));
  r.delete('/presence', async (req, res, _p, _q, body) => presence(req as AuthedRequest, res, body, 'gone'));
}

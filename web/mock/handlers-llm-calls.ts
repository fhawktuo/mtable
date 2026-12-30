import type { LlmCall, LlmCallTaskStats } from '../src/api/llmCalls.js';
import type { MockDb } from './db.js';
import type { Router } from './router.js';
import { requestUser, roleOf, type AuthedRequest } from './handlers-auth.js';
import { forbidden, sendJson, uuid7 } from './util.js';

export function sumTokens(rows: Pick<LlmCall, 'promptTokens' | 'completionTokens'>[], key: 'promptTokens' | 'completionTokens') {
  return rows.reduce<number | null>((sum, row) => row[key] === null ? sum : (sum ?? 0) + row[key], null);
}

/** 仅供开发预览的模型调用样例，随内存服务重启重建。 */
export function registerLlmCallRoutes(r: Router, db: MockDb) {
  const calls: LlmCall[] = [];
  const base = [...db.bases.values()][0];
  if (base) for (let i = 0; i < 18; i++) {
    const category = ['交通', '餐饮', '教育'][i % 3]!;
    const failed = i % 7 === 0;
    const overridden = !failed && i % 5 === 0;
    const time = db.clock() - i * 3_600_000;
    calls.push({
      id: uuid7(time), createdAt: new Date(time).toISOString(), origin: i % 3 ? 'automation' : 'import_plan',
      runId: null, rowNumber: i + 1, stepId: 'classify', stepName: i % 2 ? '流水分类' : '费用分类',
      outputColumn: '分类', attempt: 1, baseId: base.id, actorId: null, connectionId: 'mock-connection',
      model: '示例分类模型', endpointHost: 'example.test', responseModel: '示例分类模型', responseId: null,
      input: { 摘要: ['地铁充值', '午餐', '兴趣班'][i % 3] }, instructions: '根据摘要选择分类',
      candidates: ['交通', '餐饮', '教育'].map((name) => ({ id: name, name, path: [name] })),
      promptVariant: 'default', promptVersion: 1, taskKey: i % 2 ? 'flow-classify' : 'import-classify',
      status: failed ? 'invalid' : 'success', httpStatus: 200, rawContent: failed ? '其他' : category,
      category: failed ? null : category, categoryPath: failed ? null : [category],
      errorCode: failed ? 'MODEL_OUT_OF_RANGE' : null, error: failed ? '类别不在候选里' : null,
      latencyMs: 450 + i * 125, promptTokens: 70 + i, completionTokens: 4 + i % 4,
      overridden, finalValue: overridden ? '其他' : null,
    });
  }
  const filtered = (req: AuthedRequest, q: URLSearchParams, exporting = false) => {
    if (!['admin', 'owner'].includes(roleOf(db, requestUser(req, db).id) ?? '')) throw forbidden('只有管理员能看模型调用记录');
    return calls.filter((c) =>
      (!q.get('baseId') || c.baseId === q.get('baseId')) &&
      (!q.get('runId') || c.runId === q.get('runId')) &&
      (!q.get('taskKey') || c.taskKey === q.get('taskKey')) &&
      (!q.get('origin') || c.origin === q.get('origin')) &&
      (!q.get('connectionId') || c.connectionId === q.get('connectionId')) &&
      (!(q.get('status') || exporting) || c.status === (q.get('status') || 'success')) &&
      (!q.has('overridden') || c.overridden === (q.get('overridden') === 'true')) &&
      (!q.get('from') || c.createdAt >= q.get('from')!) && (!q.get('to') || c.createdAt <= q.get('to')!));
  };
  const summary = (rows: LlmCall[]) => {
    const times = rows.map((c) => c.latencyMs).sort((a, b) => a - b);
    const percentile = (p: number) => {
      if (!times.length) return 0;
      const index = (times.length - 1) * p, low = Math.floor(index);
      return times[low]! + (times[Math.ceil(index)]! - times[low]!) * (index - low);
    };
    const success = rows.filter((c) => c.status === 'success').length;
    const overridden = rows.filter((c) => c.overridden).length;
    return { calls: rows.length, success, overridden, successRate: rows.length ? success / rows.length : 0,
      overriddenRate: success ? overridden / success : 0, p50Ms: percentile(.5), p95Ms: percentile(.95),
      promptTokens: sumTokens(rows, 'promptTokens'),
      completionTokens: sumTokens(rows, 'completionTokens') };
  };
  r.get('/llm-calls/stats', async (req, res, _p, q) => {
    const rows = filtered(req, q);
    const tasks: LlmCallTaskStats[] = [...new Set(rows.map((c) => c.taskKey))].map((taskKey) => {
      const group = rows.filter((c) => c.taskKey === taskKey), first = group[0]!;
      return { ...summary(group), taskKey, stepName: first.stepName, outputColumn: first.outputColumn,
        origin: first.origin, candidates: first.candidates.length, lastCalled: first.createdAt };
    });
    sendJson(res, 200, { tasks, total: summary(rows) });
  });
  r.get('/llm-calls/export', async (req, res, _p, q) => {
    const rows = filtered(req, q, true);
    res.setHeader('Content-Type', 'application/x-ndjson; charset=utf-8');
    res.setHeader('Content-Disposition', 'attachment; filename="llm-calls.ndjson"');
    res.setHeader('X-Export-Limit', '100000');
    res.end(rows.map((c) => JSON.stringify({ ...c, candidates: c.candidates.map((x) => x.name), label: c.category, labelPath: c.categoryPath })).join('\n') + (rows.length ? '\n' : ''));
  });
  r.get('/llm-calls', async (req, res, _p, q) => {
    const rows = filtered(req, q);
    const cursor = q.get('cursor'), index = cursor ? rows.findIndex((c) => c.id === cursor) + 1 : 0;
    const limit = Math.max(1, Math.min(200, Number(q.get('limit') ?? 50) || 50));
    const items = rows.slice(index, index + limit);
    sendJson(res, 200, { items, next: index + limit < rows.length ? items.at(-1)?.id : null });
  });
}

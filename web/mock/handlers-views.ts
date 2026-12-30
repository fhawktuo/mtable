import { identity, policyOf } from './permissions.js';
import type { Field, FilterGroup, FilterNode, FormView, View } from '../src/api/types.js';
import type { GanttViewConfig, GroupSpec, KanbanStack, StatsAggregate, ViewType } from '../src/api/types-m2-views.js';
import { randomBytes } from 'node:crypto';
import { matchesFilter, validateFilter } from '../src/shared/filterEval.js';
import { isFormWritable } from '../src/shared/fieldMeta.js';
import { aggregateAll, allGroupDefs, groupKeysOf, isSummaryFn, summaryFnsForField, parseGroupBy } from '../src/shared/groupStats.js';
import { dailySummariesOf, eventInRange, eventOfRecord } from '../src/shared/events.js';
import { diffDays } from '../src/shared/events.js';
import { assertViewUnlocked, BRAND_IMAGE_MIMES, cleanViewName, createViewEntity, decorateField, rowForRead, duplicateViewEntity, isDeleted, liveFields, liveRecords, liveViews, mergeViewConfig, requireVisibleView, STEP, toRecord, viewVisibleToCurrentUser, type MockDb, type RecordRow, type TableMeta } from './db.js';
import type { Router } from './router.js';
import { recordTrash } from './handlers-trash.js';
import { assertNoCycle, dependenciesOf, resetEdgeAttr, setEdgeAttr } from './dependencies.js';
import { andFilter } from '../src/features/view/viewQuery.js';
import { buildViewPlan, createRecord, cursorScope, requireTableMeta, resolveTimeZone, slicePage, sortEntries } from './handlers-records.js';
import { linkCandidates as findLinkCandidates } from './handlers-schema.js';
import { emitMeta } from './live.js';
import { requireAdmin } from './handlers-shares.js';
import { TINY_PNG } from './handlers-files.js';
import { badRequest, HttpError, isObject, notFound, nowIso, sendJson, sendNoContent } from './util.js';

const DEFAULT_STACK_LIMIT = 100;
const MAX_STACK_LIMIT = 500;
const DEFAULT_EVENT_LIMIT = 1000;
const MAX_EVENT_LIMIT = 5000;
const MAX_EVENT_SPAN_DAYS = 92;
const DAY_RE = /^\d{4}-\d{2}-\d{2}$/;

export function registerViewRoutes(r: Router, db: MockDb): void {
  /* ---------- 视图增删改（合同 §2.1） ---------- */
  r.post('/tables/:tableId/views', async (_req, res, params, _q, body) => {
    const meta = requireTableMeta(db, params.tableId!);
    const input = requireObject(body);
    // V2：把一个字段配成甘特前置前先扫既有边——已经有环的不许当依赖字段
    if (input.type === 'gantt' && isObject(input.config) && typeof input.config.predecessorFieldId === 'string') assertNoCycle(db, meta.id);
    const view = createViewEntity(db, meta.id, { type: input.type as ViewType, name: cleanViewName(input.name), config: input.config }, db.clock);
    emitMeta(db, 'view', 'create', view.id, meta.baseId, meta.id);
    sendJson(res, 201, view);
  });

  r.add('PUT', '/tables/:tableId/views/order', async (_req, res, params, _q, body) => {
    const meta = requireTableMeta(db, params.tableId!);
    const input = requireObject(body);
    if (!Array.isArray(input.viewIds) || !input.viewIds.every((id) => typeof id === 'string')) throw badRequest('viewIds 必须是字符串数组', { field: 'viewIds' });
    const ids = input.viewIds as string[];
    const views = liveViews(db, meta.id);
    const visible = views.filter((view) => viewVisibleToCurrentUser(db, view));
    const requested = [...ids].sort();
    const expected = visible.map((view) => view.id).sort();
    if (new Set(ids).size !== ids.length || requested.length !== expected.length || requested.some((id, i) => id !== expected[i])) {
      throw badRequest('viewIds 必须恰好包含你可见的视图', { field: 'viewIds' });
    }
    const order = [...ids];
    let nextVisible = 0;
    const fullOrder = views.map((view) => viewVisibleToCurrentUser(db, view) ? order[nextVisible++]! : view.id);
    // V4：锁着的视图位置不能变（下标必须与现在一致）
    const current = liveViews(db, meta.id);
    const movedLock = fullOrder.find((id, i) => current[i]?.id !== id && db.views.get(id)?.lock?.mode === 'locked');
    if (movedLock) throw new HttpError(409, 'VIEW_LOCKED', `视图「${db.views.get(movedLock)!.name}」已锁定，不能移动；请先解锁再调整顺序`);
    const ts = nowIso(db.clock());
    fullOrder.forEach((id, i) => {
      const view = db.views.get(id)!;
      view.position = STEP * (i + 1);
      view.updatedAt = ts;
    });
    sendJson(res, 200, { items: liveViews(db, meta.id).filter((view) => viewVisibleToCurrentUser(db, view)) });
  });

  r.get('/views/:viewId', async (_req, res, params) => {
    const view = requireView(db, params.viewId!);
    // 表单视图带回分享 token（没生成过为 null）
    sendJson(res, 200, view.type === 'form' ? { ...view, shareToken: view.shareToken ?? null } : view);
  });

  /* ---------- A3 视图可见角色（admin 会话） ---------- */
  r.get('/views/:viewId/visibility', async (_req, res, params) => {
    requireAdmin(db);
    const view = db.views.get(params.viewId!);
    if (!view || isDeleted(db, view.id)) throw notFound('视图');
    sendJson(res, 200, { visibleRoles: view.visibleRoles ?? null });
  });

  r.put('/views/:viewId/visibility', async (_req, res, params, _q, body) => {
    requireAdmin(db);
    const view = db.views.get(params.viewId!);
    if (!view || isDeleted(db, view.id)) throw notFound('视图');
    const input = requireObject(body);
    if (!Object.hasOwn(input, 'visibleRoles')) throw badRequest('visibleRoles 必须是角色数组或 null', { field: 'visibleRoles' });
    const validRoles = ['viewer', 'commenter', 'editor', 'admin', 'owner'];
    let roles: string[] | null;
    if (input.visibleRoles === null) roles = null;
    else if (Array.isArray(input.visibleRoles) && input.visibleRoles.every((r) => typeof r === 'string' && validRoles.includes(r))) {
      roles = [...new Set(input.visibleRoles as string[])];
    } else throw badRequest('visibleRoles 必须是固定角色数组或 null', { field: 'visibleRoles' });
    if (input.revokePublic !== undefined && typeof input.revokePublic !== 'boolean') throw badRequest('revokePublic 必须是布尔值', { field: 'revokePublic' });
    const revokePublic = input.revokePublic === true;
    const activePublic = [...db.publicShares.values()].filter((link) => link.viewId === view.id && !link.revokedAt && (!link.expiresAt || Date.parse(link.expiresAt) > Date.now()));
    const formShare = view.type === 'form' && !!view.shareToken;
    if (roles !== null && (formShare || activePublic.length > 0) && !revokePublic) {
      throw new HttpError(409, 'VIEW_SHARES_ACTIVE', '收紧可见角色会关闭现有公开链接，请确认后重试', { formShare, publicLinkCount: activePublic.length });
    }
    const changed = JSON.stringify(view.visibleRoles ?? null) !== JSON.stringify(roles);
    const revoke = roles !== null && revokePublic && (formShare || activePublic.length > 0);
    if (changed || revoke) {
      view.visibleRoles = roles as View['visibleRoles'];
      if (revoke) {
        if (view.type === 'form') view.shareToken = null;
        const revokedAt = nowIso(db.clock());
        for (const link of activePublic) { link.revokedAt = revokedAt; link.updatedAt = revokedAt; }
      }
      view.configVersion = (view.configVersion ?? 1) + 1;
      view.updatedAt = nowIso(db.clock());
      const table = requireTableMeta(db, view.tableId);
      emitMeta(db, 'view', 'update', view.id, table.baseId, view.tableId);
    }
    sendJson(res, 200, view);
  });

  r.patch('/views/:viewId', async (_req, res, params, _q, body) => {
    const view = requireView(db, params.viewId!);
    const meta0 = requireTableMeta(db, view.tableId);
    const input = requireObject(body);
    if (input.type !== undefined && input.type !== view.type) throw badRequest('视图类型建好后不能改', { field: 'type' });
    // V4：锁着的视图不能改（管理员先解锁）；带了页面版本且与服务端不一致 → 412，过期页面不覆盖
    assertViewUnlocked(view);
    if (input.configVersion !== undefined) {
      if (typeof input.configVersion !== 'number' || !Number.isInteger(input.configVersion)) throw badRequest('configVersion 必须是整数', { field: 'configVersion' });
      if (input.configVersion !== (view.configVersion ?? 1)) throw new HttpError(412, 'VERSION_CONFLICT', `视图「${view.name}」的配置已被别人修改，请刷新后重试`);
    }
    if (input.name !== undefined) view.name = cleanViewName(input.name);
    if (input.config !== undefined) {
      const fields = liveFields(db, view.tableId);
      const merged = mergeViewConfig(view.type, input.config, fields, view.config, { db, viewId: view.id }) as View['config'];
      // V2：换成别的前置字段前扫一遍既有边
      const gantt = merged as GanttViewConfig;
      if (view.type === 'gantt' && gantt.predecessorFieldId && gantt.predecessorFieldId !== (view.config as GanttViewConfig).predecessorFieldId) assertNoCycle(db, view.tableId);
      view.config = merged;
    }
    view.updatedAt = nowIso(db.clock());
    view.configVersion = (view.configVersion ?? 1) + 1;
    emitMeta(db, 'view', 'update', view.id, meta0.baseId, view.tableId);
    sendJson(res, 200, view);
  });

  r.delete('/views/:viewId', async (_req, res, params) => {
    const view = requireView(db, params.viewId!);
    assertViewUnlocked(view);
    if (liveViews(db, view.tableId).length <= 1) throw new HttpError(409, 'LAST_VIEW', '至少保留一个视图');
    recordTrash(db, 'view', view.id, view.name, requireTableMeta(db, view.tableId).baseId, view.tableId);
    db.deleted.add(view.id);
    emitMeta(db, 'view', 'delete', view.id, requireTableMeta(db, view.tableId).baseId, view.tableId);
    sendNoContent(res);
  });

  /* ---------- V3 复制视图（合同 API-M2 §2.1.1） ---------- */
  r.post('/views/:viewId/duplicate', async (_req, res, params, _q, body) => {
    const view = requireView(db, params.viewId!);
    const meta = requireTableMeta(db, view.tableId);
    const input = requireObject(body);
    // 与建视图一样：副本要带前置字段时先扫既有边，已经有环的不许当依赖字段
    if (view.type === 'gantt' && Array.isArray(input.parts) && input.parts.includes('typeSpecific') && (view.config as GanttViewConfig).predecessorFieldId) {
      assertNoCycle(db, view.tableId);
    }
    const copy = duplicateViewEntity(db, view, input, db.clock);
    emitMeta(db, 'view', 'create', copy.id, meta.baseId, view.tableId);
    sendJson(res, 201, copy);
  });

  /* ---------- V4 视图锁（合同 API-M2 §2.1.2）：管理员会话，幂等 ---------- */
  r.add('PUT', '/views/:viewId/lock', async (_req, res, params, _q, body) => {
    const userId = requireAdmin(db);
    const view = requireView(db, params.viewId!);
    const input = requireObject(body);
    if (input.mode !== 'locked' && input.mode !== 'collaborative') throw badRequest('mode 必须是 locked 或 collaborative', { field: 'mode' });
    if (view.lock?.mode !== input.mode) {
      view.lock = input.mode === 'locked' ? { mode: 'locked', lockedBy: userId, lockedAt: nowIso(db.clock()) } : { mode: 'collaborative' };
      view.configVersion = (view.configVersion ?? 1) + 1;
      view.updatedAt = nowIso(db.clock());
      emitMeta(db, 'view', 'update', view.id, requireTableMeta(db, view.tableId).baseId, view.tableId);
    }
    sendJson(res, 200, { lock: view.lock, canConfigure: input.mode !== 'locked' });
  });

  /* ---------- 汇总（§2.2） ---------- */
  r.post('/views/:viewId/stats', async (_req, res, params, _q, body) => {
    const view = requireView(db, params.viewId!);
    const input = requireObject(body);
    const { rows, fields, timeZone } = queryRows(db, view, input);
    const parsed = parseGroupBy(input.groupBy);
    if (parsed.error) throw badRequest(parsed.error, { field: 'groupBy' });
    const groupField = parsed.spec ? fields.find((f) => f.id === parsed.spec!.fieldId) : undefined;
    if (parsed.spec && !groupField) throw badRequest('分组引用了这张表没有的字段', { field: 'groupBy.fieldId' });
    const aggregates = parseAggregates(input.aggregates, fields);
    const groups = parsed.spec && groupField
      ? statsGroups(rows, fields, groupField, parsed.spec, aggregates, timeZone, false)
      : [{ key: null, value: null, label: null, color: null, count: rows.length, filter: { conj: 'and', children: [] }, values: aggregateAll(rows, fields, aggregates) }];
    sendJson(res, 200, { groups });
  });

  /* ---------- 看板（§2.4） ---------- */
  r.post('/views/:viewId/kanban', async (_req, res, params, _q, body) => {
    const view = requireView(db, params.viewId!);
    if (view.type !== 'kanban') throw badRequest('只有看板视图有看板数据', { field: 'type' });
    const input = isObject(body) ? body : {};
    const { rows, fields, timeZone, filter } = queryRows(db, view, input);
    const limit = integerInRange(input.limit, DEFAULT_STACK_LIMIT, 1, MAX_STACK_LIMIT, 'limit');
    const cfg = view.config;
    const groupField = fields.find((f) => f.id === cfg.groupFieldId);
    if (!groupField) throw badRequest('看板视图没有分组字段', { field: 'config.groupFieldId' });
    const spec: GroupSpec = { fieldId: groupField.id, granularity: 'day' };
    // 每个选项固定返回一列，未分组列仅在有空值记录时出现。
    const defs = allGroupDefs(rows, groupField, spec, timeZone);
    const order = buildViewPlan(view, fields, timeZone);
    const scope = cursorScope(order, view.tableId, filter, cfg.sort.length ? undefined : db.orderVersions.get(view.tableId), groupField.id);
    const aggregates = cfg.stackFieldId && cfg.stackFn ? [{ fieldId: cfg.stackFieldId, fn: cfg.stackFn }] : [];
    const paging = input.page;
    if (paging != null && (!isObject(paging) || (paging.key != null && typeof paging.key !== 'string') || typeof paging.cursor !== 'string')) {
      throw badRequest('看板续页参数无效', { field: 'page' });
    }
    const selected = paging ? defs.filter((def) => def.key === (paging.key ?? null)) : defs;
    const stacks: KanbanStack[] = selected.map((def) => {
      const members = rows.filter((row) => groupKeysOf(row, groupField, spec, timeZone).includes(def.key));
      const plan = { ...order, sig: JSON.stringify([scope, def.key]) };
      const { page, nextCursor } = slicePage(sortEntries(members.map((row) => ({ row })), plan), plan, limit, paging?.cursor);
      return {
        ...def,
        count: members.length,
        values: aggregates.length ? aggregateAll(members, fields, aggregates) : null,
        records: page.map((e) => toRecord(e.row)),
        nextCursor,
      };
    });
    sendJson(res, 200, { stacks });
  });

  /* ---------- 日历 / 甘特事件（§2.5） ---------- */
  r.post('/views/:viewId/events', async (_req, res, params, _q, body) => {
    const view = requireView(db, params.viewId!);
    if (view.type !== 'calendar' && view.type !== 'gantt') throw badRequest('只有日历 / 甘特视图有事件', { field: 'type' });
    const input = requireObject(body);
    const from = dayOf(input.from, 'from');
    const to = dayOf(input.to, 'to');
    if (from > to) throw badRequest('from 不能晚于 to', { field: 'from' });
    if (diffDays(from, to) >= MAX_EVENT_SPAN_DAYS) throw badRequest(`跨度最多 ${MAX_EVENT_SPAN_DAYS} 天`, { field: 'to' });
    const limit = integerInRange(input.limit, DEFAULT_EVENT_LIMIT, 1, MAX_EVENT_LIMIT, 'limit');
    const { rows, fields, timeZone } = queryRows(db, view, input);
    const cfg = view.config;
    const startField = fields.find((f) => f.id === cfg.startFieldId);
    if (!startField) throw badRequest('没有配置开始日期字段', { field: 'config.startFieldId' });
    const eventFields = {
      startField,
      endField: fields.find((f) => f.id === cfg.endFieldId) ?? null,
      displayField: fields.find((f) => f.id === cfg.displayFieldId) ?? null,
      primaryField: fields.find((f) => f.isPrimary) ?? null,
      titleFields: (cfg.titleFieldIds ?? []).flatMap((id) => fields.filter((f) => f.id === id)),
      titleSeparator: cfg.titleSeparator ?? undefined,
    };
    const matches = rows.flatMap((row) => {
      const record = toRecord(row);
      const event = eventOfRecord(record, eventFields, timeZone);
      return event && eventInRange(event, from, to, timeZone) ? [{ event, record }] : [];
    }).sort((a, b) => a.event.start.localeCompare(b.event.start) || a.event.recordId.localeCompare(b.event.recordId));
    const summaries = view.type === 'calendar' ? view.config.dailySummaries ?? [] : [];
    sendJson(res, 200, {
      events: matches.slice(0, limit).map((m) => m.event), truncated: matches.length > limit,
      dailySummaries: summaries.length ? dailySummariesOf(matches, fields, summaries, from, to, timeZone) : {},
    });
  });

  /* ---------- 甘特依赖连线（V2；合同 API-M7 §1.7） ---------- */
  r.post('/views/:viewId/dependencies', async (_req, res, params, _q, body) => {
    const view = requireView(db, params.viewId!);
    if (view.type !== 'gantt') throw notFound('视图');
    const input = requireObject(body);
    const limit = integerInRange(input.limit, DEFAULT_EVENT_LIMIT, 1, MAX_EVENT_LIMIT, 'limit');
    const { rows, fields, timeZone } = queryRows(db, view, input);
    const page = rows.slice().sort((a, b) => (a.data[view.config.startFieldId ?? ''] as string | null ?? '').localeCompare(b.data[view.config.startFieldId ?? ''] as string | null ?? '') || a.id.localeCompare(b.id)).slice(0, limit);
    const result = dependenciesOf(db, { id: view.id, tableId: view.tableId, type: view.type, config: view.config }, page, fields, timeZone);
    sendJson(res, 200, { ...result, truncated: rows.length > limit });
  });
  r.add('PUT', '/views/:viewId/dependencies/:from/:to', async (_req, res, params, _q, body) => {
    const view = requireView(db, params.viewId!);
    if (view.type !== 'gantt') throw notFound('视图');
    const input = requireObject(body);
    const fields = liveFields(db, view.tableId);
    sendJson(res, 200, setEdgeAttr(db, { id: view.id, tableId: view.tableId, type: view.type, config: view.config }, params.from!, params.to!, input, fields, resolveTimeZone(undefined)));
  });
  r.add('DELETE', '/views/:viewId/dependencies/:from/:to', async (_req, res, params) => {
    const view = requireView(db, params.viewId!);
    if (view.type !== 'gantt') throw notFound('视图');
    resetEdgeAttr(db, { id: view.id, tableId: view.tableId, type: view.type, config: view.config }, params.from!, params.to!, liveFields(db, view.tableId), resolveTimeZone(undefined));
    sendNoContent(res);
  });

  /* ---------- 表单分享（§2.6） ---------- */
  const requireFormView = (id: string): FormView => {
    const view = requireView(db, id);
    if (view.type !== 'form') throw badRequest('只有表单视图可以分享', { field: 'type' });
    return view;
  };
  // V4：锁着的表单不能改分享
  const requireUnlockedFormView = (id: string) => {
    const view = requireFormView(id);
    if (view.visibleRoles != null) throw badRequest('受限视图不能创建公开表单分享', { field: 'visibleRoles' });
    assertViewUnlocked(view);
    return view;
  };
  r.post('/views/:viewId/share', async (_req, res, params) => {
    const view = requireUnlockedFormView(params.viewId!);
    // 重复调用返回同一个 token
    if (!view.shareToken) view.shareToken = newToken();
    sendJson(res, 201, { token: view.shareToken });
  });
  r.post('/views/:viewId/share/rotate', async (_req, res, params) => {
    const view = requireUnlockedFormView(params.viewId!);
    view.shareToken = newToken();
    view.updatedAt = nowIso(db.clock());
    sendJson(res, 201, { token: view.shareToken });
  });
  r.delete('/views/:viewId/share', async (_req, res, params) => {
    requireUnlockedFormView(params.viewId!).shareToken = null;
    sendNoContent(res);
  });

  /* ---------- 公开表单（免登录） ---------- */
  r.get('/public/forms/:token', async (_req, res, params) => {
    const { view, fields, meta } = requirePublicForm(db, params.token!);
    const form = view.config.form;
    // X2：匿名只见可展示的资源（经本表单 token 的公开端点）与成功提示所需的信息；回执只告诉有或没有
    const assetUrl = (slot: 'logo' | 'banner', id: string) => `/api/v1/public/forms/${params.token}/assets/${slot}/${id}`;
    sendJson(res, 200, {
      ...(form.logoAssetId ? { logoUrl: assetUrl('logo', form.logoAssetId) } : {}),
      ...(form.bannerAssetId ? { bannerUrl: assetUrl('banner', form.bannerAssetId) } : {}),
      ...(form.redirectUrl ? { redirectUrl: form.redirectUrl } : {}),
      ...(form.receiptEmailFieldId ? { receipt: true } : {}),
      title: form.title,
      description: form.description,
      fields: form.fields.flatMap((ff) => {
        const field = fields.find((f) => f.id === ff.fieldId);
        if (!field) return [];
        return [{
          fieldId: field.id,
          name: field.name,
          type: field.type,
          options: field.options,
          invalidated: decorateField(db, field).invalidated,
          label: ff.label,
          help: ff.help,
          required: field.isRequired || ff.required,
        }];
      }),
      successMessage: form.successMessage,
      submitAnother: form.submitAnother,
      closed: form.closed,
      expiresAt: form.expiresAt,
      table: { id: meta.id, name: meta.name },
    });
  });

  /* X2 品牌图：只认当前绑在这张表单上的那张（换图 / 撤销后旧地址 404），不暴露任何记录附件 */
  r.get('/public/forms/:token/assets/:slot/:assetId', async (_req, res, params) => {
    const { view } = requirePublicForm(db, params.token!);
    const form = view.config.form;
    const bound = params.slot === 'logo' ? form.logoAssetId : params.slot === 'banner' ? form.bannerAssetId : null;
    const file = bound ? db.files.get(bound) : undefined;
    // 与服务端四道闸对齐：本表、未删、仍绑在本表单、类型是品牌图
    if (!bound || bound !== params.assetId || !file || file.deletedAt || file.formViewId !== view.id || file.tableId !== view.tableId || !BRAND_IMAGE_MIMES.has(file.mimeType)) {
      throw new HttpError(404, 'RESOURCE_NOT_FOUND', '品牌图不存在或已被替换');
    }
    res.statusCode = 200;
    res.setHeader('Content-Type', file.mimeType);
    res.setHeader('Content-Disposition', 'inline');
    res.setHeader('X-Content-Type-Options', 'nosniff');
    res.setHeader('Cache-Control', 'public, max-age=3600');
    const content = file.mimeType === 'image/png' ? TINY_PNG : Buffer.from(`mock image: ${file.name}`);
    res.setHeader('Content-Length', String(content.length));
    res.end(content);
  });

  r.get('/public/forms/:token/link-candidates', async (_req, res, params, query) => {
    const { view, fields, meta } = requirePublicForm(db, params.token!);
    const form = view.config.form;
    if (isFormClosed(form, db.clock())) {
      throw new HttpError(403, 'FORM_CLOSED', '表单已停止接收提交');
    }
    const fieldId = query.get('fieldId') ?? '';
    if (!form.fields.some((ff) => ff.fieldId === fieldId)) throw badRequest('字段不在这张公开表单里', { field: 'fieldId' });
    const field = fields.find((f) => f.id === fieldId);
    if (!field || field.type !== 'link') throw badRequest('字段不是关联字段', { field: 'fieldId' });
    const candidateQuery = new URLSearchParams(query);
    const filter = field.options?.filter;
    if (filter && 'sourceFieldId' in filter && !form.fields.some((ff) => ff.fieldId === filter.sourceFieldId)) {
      candidateQuery.delete('sourceValue');
    }
    candidateQuery.set('linkFieldId', field.id);
    sendJson(res, 200, findLinkCandidates(db, meta.id, candidateQuery));
  });

  r.post('/public/forms/:token/submit', async (_req, res, params, _q, body) => {
    const { view, fields, meta } = requirePublicForm(db, params.token!);
    const form = view.config.form;
    if (isFormClosed(form, db.clock())) {
      throw new HttpError(403, 'FORM_CLOSED', '表单已停止接收提交');
    }
    if (!isObject(body) || !isObject(body.data)) throw badRequest('请求体必须是 {"data":{…}}');
    // 只写表单里列出的字段，其它键忽略；必填 = 字段本身必填 ∪ 表单里的必填
    const row = createRecord(db, meta.id, body.data, {
      onlyFieldIds: new Set(form.fields.filter((ff) => fields.some((f) => f.id === ff.fieldId)).map((f) => f.fieldId)),
      requiredFieldIds: new Set(form.fields
        .filter((formField) => fields.some((field) => field.id === formField.fieldId && (formField.required || field.isRequired)))
        .map((formField) => formField.fieldId)),
      createdBy: 'anonymous',
      actorKind: 'public_form',
      source: { formViewId: view.id },
    });
    sendJson(res, 201, { recordId: row.id });
  });
}

/* ---------- helpers ---------- */

function requireObject(body: unknown): Record<string, unknown> {
  if (!isObject(body)) throw badRequest('请求体必须是 JSON 对象');
  return body;
}

function newToken(): string {
  return randomBytes(18).toString('base64url');
}

function isFormClosed(form: { closed: boolean; expiresAt: string | null }, now: number): boolean {
  return form.closed || (form.expiresAt !== null && Date.parse(form.expiresAt) <= now);
}

function requireView(db: MockDb, id: string): View {
  const view = db.views.get(id);
  if (!view || isDeleted(db, id)) throw notFound('视图');
  requireVisibleView(db, view);
  return view;
}

function dayOf(v: unknown, label: string): string {
  if (typeof v !== 'string' || !DAY_RE.test(v) || Number.isNaN(Date.parse(v))) throw badRequest(`${label} 必须是 YYYY-MM-DD`, { field: label });
  return v;
}

function integerInRange(v: unknown, fallback: number, min: number, max: number, label: string): number {
  if (v === undefined || v === null) return fallback;
  const n = Number(v);
  if (!Number.isInteger(n) || n < min || n > max) throw badRequest(`${label} 必须是 ${min}–${max} 的整数`, { field: label });
  return n;
}

function parseAggregates(v: unknown, fields: Field[]): StatsAggregate[] {
  if (v === undefined || v === null) return [];
  if (!Array.isArray(v) || !v.every(isObject)) throw badRequest('aggregates 必须是数组', { field: 'aggregates' });
  if (v.length > 20) throw badRequest('aggregates 最多 20 项', { field: 'aggregates' });
  return v.map((item, i) => {
    const label = `aggregates[${i}]`;
    const field = fields.find((f) => f.id === item.fieldId);
    if (!field) throw badRequest(`${label} 引用了这张表没有的字段`, { field: `${label}.fieldId` });
    if (!isSummaryFn(item.fn) || !summaryFnsForField(field).includes(item.fn)) throw badRequest(`字段「${field.name}」不支持汇总函数 ${String(item.fn)}`, { field: `${label}.fn` });
    return { fieldId: field.id, fn: item.fn };
  });
}

/** stats / kanban / events / 导出 .ics 共用：视图筛选（不传 → 视图保存的；null → 明确不用）+ 时区 */
export function queryRows(db: MockDb, view: View, input: Record<string, unknown>): { rows: RecordRow[]; fields: Field[]; timeZone: string; filter: FilterGroup | null } {
  const meta = requireTableMeta(db, view.tableId);
  const fields = liveFields(db, meta.id).filter((field) => !policyOf(db, meta.id)?.hiddenFieldIds.includes(field.id));
  let filter: FilterGroup | null = input.filter === undefined ? view.config.filter : (input.filter as FilterGroup | null) ?? null;
  const extra = input.extraFilter as FilterNode | null | undefined;
  if (extra) filter = andFilter(filter, extra);
  const err = validateFilter(filter, fields);
  if (err) throw new HttpError(400, err, err === 'FILTER_FIELD_UNKNOWN' ? '筛选引用了这张表没有的字段' : '筛选条件不合法', { filter });
  const timeZone = resolveTimeZone(input.timeZone);
  const ctx = { fields, userId: identity.getStore(), timeZone, nowMs: Date.now() };
  const rows = liveRecords(db, meta.id).map((r) => rowForRead(db, fields, r, ctx));
  return { rows: filter ? rows.filter((row) => matchesFilter(row, filter, ctx)) : rows, fields, timeZone, filter };
}

function statsGroups(
  rows: RecordRow[], fields: Field[], groupField: Field, spec: GroupSpec, aggregates: StatsAggregate[], timeZone: string, alwaysIncludeEmpty: boolean,
) {
  const defs = allGroupDefs(rows, groupField, spec, timeZone, alwaysIncludeEmpty);
  return defs.map((def) => {
    const members = rows.filter((row) => groupKeysOf(row, groupField, spec, timeZone).includes(def.key));
    return { ...def, filter: groupField.type === 'rollup' || groupField.type === 'conditionalRollup' ? null : def.filter,
      count: members.length, values: aggregateAll(members, fields, aggregates) };
  });
}

function requirePublicForm(db: MockDb, token: string): { view: FormView; fields: Field[]; meta: TableMeta } {
  const view = [...db.views.values()].find((v) => v.type === 'form' && v.shareToken === token && !db.deleted.has(v.id) && !db.deleted.has(v.tableId));
  if (!view) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '表单不存在或链接已撤销');
  const meta = requireTableMeta(db, view.tableId);
  return { view: view as FormView, fields: liveFields(db, meta.id).filter(isFormWritable), meta };
}

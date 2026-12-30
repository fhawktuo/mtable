import type { RuntimeInfo, SettingsDoc, SettingsOut, StorageBackend, StorageJob, StorageJobResult, StorageTestResult } from '../src/api/settings.js';
import type { MockDb } from './db.js';
import type { Router } from './router.js';
import { requestUser, roleOf, type AuthedRequest } from './handlers-auth.js';
import { HttpError, isObject, nowIso, sendJson } from './util.js';

/** 合同 API-M9 §2 系统设置的内存实现：一份文档、一个版本号、修改记录。 */

interface MockSettings {
  doc: SettingsDoc;
  version: number;
  secrets: Record<string, boolean>;
  updatedBy: { id: string; name: string } | null;
  updatedAt: string | null;
  recent: { version: number; changedPaths: string[]; updatedBy: { id: string } | null; createdAt: string }[];
  /** 系统任务（迁移 / 清理），mock 里不进 db.jobs */
  storageJobs: StorageJob[];
}

const SECRET_PATHS = ['storage.s3.secretAccessKey', 'storage.s3.sessionToken', 'ldap.bindPassword', 'audit.sinks.objectLock.secretAccessKey', 'audit.sinks.dingtalk.secret', 'notifications.smtp.password', 'notifications.dingtalk.webhook', 'notifications.dingtalk.secret', 'notifications.wecom.webhook'] as const;

const defaults = (): SettingsDoc => ({
  general: { defaultTz: 'Asia/Shanghai', allowedOrigins: [], maxUploadBytes: 209715200 },
  storage: { backend: 'local', localDir: 'data/storage', s3: { endpoint: '', bucket: '', region: 'us-east-1', accessKeyId: '', secretAccessKey: '', sessionToken: '', pathStyle: true, allowHttp: false, skipTlsVerify: false, prefix: '', partMb: 8 } },
  ldap: { url: '', baseDn: '', bindDn: '', bindPassword: '', userFilter: '(|(mail={login})(uid={login}))', attrMail: 'mail', attrName: 'displayName', emailDomain: '', defaultRole: 'editor', loginHint: '', startTls: false, noTlsVerify: false, timeoutSecs: 5 },
  importExport: { importMaxMb: 50, importMaxRows: 500000, importSyncRows: 10000, importTempHours: 24, exportSyncRows: 10000, exportMaxRows: 1000000, exportPerView: 2, exportFileDays: 7 },
  automation: { webhookAllowPrivate: false, drainBatch: 200, deliverBatch: 20, runBatch: 20 },
  notifications: { smtp: { enabled: false, host: '', port: 587, security: 'start_tls', username: '', password: '', from: '', timeoutSecs: 10 }, dingtalk: { enabled: false, webhook: '', secret: '' }, wecom: { enabled: false, webhook: '' } },
  models: { allowPrivate: false, llmCallRecord: true, planMaxRows: 20000, planMaxLlmCalls: 2000 },
  mcp: { ratePerMin: 120 },
  audit: { anchorMinutes: 5, witnessMinutes: 60, alertMinutes: 30, sinks: { objectLock: { enabled: false, endpoint: '', bucket: '', region: 'us-east-1', accessKeyId: '', secretAccessKey: '', pathStyle: true, allowHttp: false, skipTlsVerify: false, prefix: '' }, dingtalk: { enabled: false, webhook: '', secret: '' } } },
  retention: { historyDays: 730, eventDays: 7, deliveryDays: 30, runDays: 30, notificationDays: 90, jobDays: 365, fileOrphanHours: 24, fileDays: 30, trashDays: 30, llmCallDays: 730, mcpCallDays: 90 },
});

const store = new WeakMap<MockDb, MockSettings>();
export const settingsOf = (db: MockDb): MockSettings => {
  let s = store.get(db);
  if (!s) {
    s = { doc: defaults(), version: 0, secrets: {}, updatedBy: null, updatedAt: null, recent: [], storageJobs: [] };
    store.set(db, s);
  }
  return s;
};

const getPath = (doc: unknown, path: string): unknown => path.split('.').reduce<unknown>((cur, seg) => (cur !== null && typeof cur === 'object' ? (cur as Record<string, unknown>)[seg] : undefined), doc);
const setPath = (doc: unknown, path: string, value: unknown): void => {
  const segs = path.split('.');
  let cur = doc as Record<string, unknown>;
  for (let i = 0; i < segs.length - 1; i += 1) {
    const seg = segs[i]!;
    if (!isObject(cur[seg])) cur[seg] = {};
    cur = cur[seg] as Record<string, unknown>;
  }
  cur[segs[segs.length - 1]!] = value;
};

// 与 Settings::normalized 同步，仅规范化配置中的指定字段，保留密码的原始空白。
function normalizeSettings(doc: Record<string, unknown>) {
  for (const path of [
    'general.defaultTz', 'storage.localDir', 'ldap.emailDomain',
    ...['url', 'baseDn', 'bindDn', 'userFilter', 'attrMail', 'attrName', 'defaultRole', 'loginHint'].map((k) => 'ldap.' + k),
    ...['storage.s3', 'audit.sinks.objectLock'].flatMap((p) => ['endpoint', 'bucket', 'region', 'accessKeyId', 'prefix'].map((k) => p + '.' + k)),
    'audit.sinks.dingtalk.webhook', 'notifications.dingtalk.webhook', 'notifications.wecom.webhook',
    'notifications.smtp.host', 'notifications.smtp.username', 'notifications.smtp.from',
  ]) {
    const value = getPath(doc, path);
    if (typeof value !== 'string') continue;
    let text = value.trim();
    if (path.endsWith('.prefix')) text = text.replace(/^[\s/]+|[\s/]+$/g, '');
    if (path === 'ldap.emailDomain') text = text.replace(/^[@\s]+/, '');
    setPath(doc, path, text);
  }
  for (const path of ['general.allowedOrigins', 'general.formRedirectHosts']) {
    const value = getPath(doc, path);
    if (!Array.isArray(value)) continue;
    if (value.some((v) => typeof v !== 'string')) throw new HttpError(400, 'VALIDATION_FAILED', '地址必须是文本');
    const hosts = value.map((s: string) => s.trim().toLowerCase()).filter(Boolean);
    setPath(doc, path, path.endsWith('.formRedirectHosts') ? [...new Set(hosts)] : hosts);
  }
}

function diffPaths(before: unknown, after: unknown, prefix = ''): string[] {
  if (isObject(before) && isObject(after)) {
    const keys = new Set([...Object.keys(before), ...Object.keys(after)]);
    return [...keys].flatMap((k) => {
      const path = prefix ? `${prefix}.${k}` : k;
      return diffPaths(before[k], after[k], path);
    });
  }
  return JSON.stringify(before) === JSON.stringify(after) ? [] : [prefix];
}

/** endpoint 去掉协议，给描述用 */
const hostOf = (endpoint: string): string => endpoint.replace(/^https?:\/\//, '').replace(/\/$/, '') || 's3.amazonaws.com';
const describeS3 = (x: SettingsDoc['storage']['s3']): string => `s3://${hostOf(x.endpoint)}/${x.bucket}`;

/** 另一个后端按设置能不能建出实例（和后端 other_storage 一个口径） */
function otherOf(db: MockDb): Pick<SettingsOut, 'otherBackend' | 'otherStorage' | 'otherStorageError'> {
  const s = settingsOf(db);
  const st = s.doc.storage;
  if (st.backend === 'local') {
    const ok = st.s3.bucket !== '' && st.s3.accessKeyId !== '' && (st.s3.secretAccessKey !== '' || s.secrets['storage.s3.secretAccessKey'] === true);
    return { otherBackend: 's3', otherStorage: ok ? describeS3(st.s3) : null, otherStorageError: ok ? null : '用 S3 得填 bucket、Access Key ID 和 Secret Access Key' };
  }
  return { otherBackend: 'local', otherStorage: st.localDir ? `local:${st.localDir}` : null, otherStorageError: st.localDir ? null : '本地目录不能为空' };
}

const inProgress = (j: StorageJob): boolean => j.status === 'queued' || j.status === 'running';

function view(db: MockDb): SettingsOut {
  const s = settingsOf(db);
  const doc = structuredClone(s.doc);
  for (const p of SECRET_PATHS) if (getPath(doc, p)) setPath(doc, p, '');
  return {
    version: s.version,
    doc,
    secrets: { ...s.secrets },
    updatedBy: s.updatedBy,
    updatedAt: s.updatedAt,
    runtime: { version: '0.0.0-mock', git: '', bind: '127.0.0.1:8180', instances: 1, poolMax: { meta: 4, data: 8, ddl: 2 }, webDir: null, logFormat: 'text', accessLog: true, modelKeySet: true, reportPdfIssue: "预览环境不生成 PDF", reportOriginSet: false, pushConfigured: false } satisfies RuntimeInfo,
    recent: [...s.recent].sort((a, b) => b.version - a.version).slice(0, 20),
    activeStorage: s.doc.storage.backend === 'local' ? `local:${s.doc.storage.localDir}` : describeS3(s.doc.storage.s3),
    ...otherOf(db),
  };
}

export function registerSettingRoutes(r: Router, db: MockDb): void {
  r.get('/settings', async (req: AuthedRequest, res) => {
    const me = requestUser(req, db);
    if (roleOf(db, me.id) === null) throw new HttpError(403, 'FORBIDDEN', '只有管理员能看系统设置');
    sendJson(res, 200, view(db));
  });

  r.put('/settings', async (req: AuthedRequest, res, _params, query, body) => {
    const me = requestUser(req, db);
    if (roleOf(db, me.id) !== 'owner') throw new HttpError(403, 'FORBIDDEN', '需要所有者权限');
    const s = settingsOf(db);
    const expected = query.get('expectedVersion');
    if (expected !== null && Number(expected) !== s.version) throw new HttpError(412, 'VERSION_CONFLICT', '别人已经改过了', { current: s.version });
    if (!isObject(body)) throw new HttpError(400, 'VALIDATION_FAILED', '设置格式不对', { issues: [{ path: '', message: '要是一个 JSON 对象' }] });
    const incoming = structuredClone(body) as Record<string, unknown>;
    // 密钥留空 = 保留
    for (const p of SECRET_PATHS) {
      const v = getPath(incoming, p);
      if (v === undefined || v === '') setPath(incoming, p, getPath(s.doc, p) ?? '');
      else setPath(incoming, p, String(v));
    }
    // 简单校验：时区、数字范围、S3 必填
    const issues: { path: string; message: string }[] = [];
    normalizeSettings(incoming);
    const tz = String(getPath(incoming, 'general.defaultTz') ?? '');
    try {
      Intl.DateTimeFormat('en', { timeZone: tz });
    } catch {
      issues.push({ path: 'general.defaultTz', message: `不认识的时区：${tz}` });
    }
    if (getPath(incoming, 'storage.backend') === 's3' && !getPath(incoming, 'storage.s3.bucket')) issues.push({ path: 'storage.s3.bucket', message: '用 S3 就得填 bucket' });
    if (getPath(incoming, 'storage.backend') === 'local' && !getPath(incoming, 'storage.localDir')) issues.push({ path: 'storage.localDir', message: '本地目录不能为空' });
    if (issues.length > 0) throw new HttpError(400, 'VALIDATION_FAILED', '设置有不合法的项', { issues });
    const next = { ...defaults(), ...incoming } as SettingsDoc;
    if (s.storageJobs.some(inProgress) && diffPaths(s.doc, next).some((key) => key.startsWith('storage.'))) {
      throw new HttpError(409, 'JOB_IN_PROGRESS', '存储任务执行期间不能修改存储设置');
    }
    const changed = diffPaths(s.doc, next).filter((p) => !SECRET_PATHS.some((x) => p === x && !getPath(next, x)));
    if (!changed.length) {
      sendJson(res, 200, view(db));
      return;
    }
    for (const p of SECRET_PATHS) {
      const v = getPath(next, p);
      if (typeof v === 'string' && v) s.secrets[p] = true;
      else if (v === '') s.secrets[p] = false;
    }
    s.doc = next;
    s.version += 1;
    s.updatedBy = { id: me.id, name: me.name };
    s.updatedAt = nowIso();
    s.recent.push({ version: s.version, changedPaths: changed, updatedBy: { id: me.id }, createdAt: s.updatedAt });
    db.live.emit({ type: 'settings.changed', version: s.version });
    sendJson(res, 200, view(db));
  });

  r.post('/settings/notifications/test', async (req: AuthedRequest, res, _params, _query, body) => {
    const me = requestUser(req, db);
    if (roleOf(db, me.id) !== 'owner') throw new HttpError(403, 'FORBIDDEN', '需要所有者权限');
    const input = isObject(body) ? body : {};
    const channel = input.channel;
    const config = isObject(input.config) && isObject(input.config.notifications) ? input.config.notifications : input.config;
    const section = isObject(config) && (channel === 'email' ? config.smtp : channel === 'dingtalk' ? config.dingtalk : channel === 'wecom' ? config.wecom : null);
    const enabled = isObject(section) && section.enabled === true;
    sendJson(res, 200, enabled ? { ok: true, latencyMs: 3 } : { ok: false, latencyMs: 0, error: '该通知渠道尚未启用' });
  });

  r.post('/settings/storage/test', async (req: AuthedRequest, res, _params, _query, body) => {
    const me = requestUser(req, db);
    if (roleOf(db, me.id) !== 'owner') throw new HttpError(403, 'FORBIDDEN', '需要所有者权限');
    const b = isObject(body) ? body : {};
    const s3 = isObject(b.s3) ? b.s3 : {};
    const ok =
      (b.backend === 'local' && typeof b.localDir === 'string' && b.localDir !== '') ||
      (b.backend === 's3' &&
        typeof s3.bucket === 'string' &&
        s3.bucket !== '' &&
        typeof s3.accessKeyId === 'string' &&
        s3.accessKeyId !== '' &&
        ((typeof s3.secretAccessKey === 'string' && s3.secretAccessKey !== '') || settingsOf(db).secrets['storage.s3.secretAccessKey'] === true));
    const result: StorageTestResult = ok
      ? { ok: true, latencyMs: 3 }
      : { ok: false, latencyMs: 0, error: b.backend === 's3' ? '用 S3 就得填 bucket、Access Key ID 和 Secret Access Key' : '本地目录不能为空', code: 'CONFIG_INVALID' };
    sendJson(res, 200, result);
  });

  // 存储任务（合同 API-M9 §2.4）：同时只跑一个；迁移从 from 拷到另一个，清理不能是当前生效的
  const owner = (req: AuthedRequest) => {
    const me = requestUser(req, db);
    if (roleOf(db, me.id) !== 'owner') throw new HttpError(403, 'FORBIDDEN', '需要所有者权限');
    return me;
  };
  const noRunning = () => {
    const j = settingsOf(db).storageJobs.find(inProgress);
    if (j) throw new HttpError(409, 'JOB_IN_PROGRESS', '有存储任务还在进行，等它结束再开始新的', { jobId: j.id });
  };
  const newJob = (me: { id: string; name: string }, jobType: StorageJob['jobType'], fileName: string): StorageJob => {
    const job: StorageJob = {
      id: 'sj' + Date.now().toString(36) + Math.random().toString(36).slice(2, 6),
      jobType,
      fileName,
      requestedBy: { id: me.id, kind: 'user', name: me.name },
      status: 'queued',
      progress: null,
      size: null,
      error: null,
      createdAt: nowIso(),
      startedAt: null,
      finishedAt: null,
    };
    settingsOf(db).storageJobs.unshift(job);
    return job;
  };
  // 假装后台在跑：300ms 后进行中，1.2s 后做完
  const fakeRun = (job: StorageJob, result: StorageJobResult) => {
    const find = () => settingsOf(db).storageJobs.find((x) => x.id === job.id);
    setTimeout(() => {
      const j = find();
      if (!j || j.status !== 'queued') return;
      j.status = 'running';
      j.startedAt = nowIso();
      j.progress = { processed: 0, total: result.total };
    }, 300);
    setTimeout(() => {
      const j = find();
      if (!j || j.status !== 'running') return;
      j.status = 'done';
      j.finishedAt = nowIso();
      j.progress = { processed: result.total ?? 0, total: result.total };
      j.size = result.bytes;
      Object.assign(j, result);
    }, 1200);
  };
  const localDesc = () => 'local:' + settingsOf(db).doc.storage.localDir;
  const s3Desc = () => describeS3(settingsOf(db).doc.storage.s3);

  r.get('/settings/storage/jobs', async (req: AuthedRequest, res) => {
    const me = requestUser(req, db);
    if (roleOf(db, me.id) === null) throw new HttpError(403, 'FORBIDDEN', '只有管理员能看系统设置');
    sendJson(res, 200, { items: settingsOf(db).storageJobs.slice(0, 20) });
  });

  r.post('/settings/storage/migrate', async (req: AuthedRequest, res, _params, _query, body) => {
    const me = owner(req);
    noRunning();
    if (isObject(body) && body.expectedVersion != null && body.expectedVersion !== settingsOf(db).version)
      throw new HttpError(412, 'VERSION_CONFLICT', '存储设置已变化，请刷新后重新确认');
    const from: StorageBackend = isObject(body) && body.from === 's3' ? 's3' : 'local';
    const to = from === 'local' ? 's3' : 'local';
    const s = settingsOf(db).doc.storage;
    const ready = to === 's3' ? s.s3.bucket !== '' && s.s3.accessKeyId !== '' : s.localDir !== '';
    if (!ready) throw new HttpError(400, 'VALIDATION_FAILED', '另一个后端还没配好', { field: 'to' });
    const job = newJob(me, 'storageMigrate', (from === 'local' ? localDesc() : s3Desc()) + ' → ' + (to === 'local' ? localDesc() : s3Desc()));
    fakeRun(job, { migrated: 3, skipped: 0, failed: 0, bytes: 1234, total: 3, errors: [], from, to });
    sendJson(res, 200, job);
  });

  r.post('/settings/storage/cleanup', async (req: AuthedRequest, res, _params, _query, body) => {
    const me = owner(req);
    noRunning();
    if (isObject(body) && body.expectedVersion != null && body.expectedVersion !== settingsOf(db).version)
      throw new HttpError(412, 'VERSION_CONFLICT', '存储设置已变化，请刷新后重新确认');
    const backend: StorageBackend = isObject(body) && body.backend === 's3' ? 's3' : 'local';
    if (backend === settingsOf(db).doc.storage.backend) throw new HttpError(400, 'VALIDATION_FAILED', '当前生效的就是这个后端，先切到另一个再清理', { field: 'backend' });
    const job = newJob(me, 'storageCleanup', '清理 ' + (backend === 'local' ? localDesc() : s3Desc()));
    fakeRun(job, { deleted: 3, failed: 0, bytes: 1234, total: 3, errors: [], backend });
    sendJson(res, 200, job);
  });

  r.post('/settings/storage/jobs/:id/cancel', async (req: AuthedRequest, res, params) => {
    owner(req);
    const job = settingsOf(db).storageJobs.find((j) => j.id === params.id);
    if (!job) throw new HttpError(404, 'RESOURCE_NOT_FOUND', '存储任务不存在');
    if (!inProgress(job)) throw new HttpError(400, 'VALIDATION_FAILED', '任务已经结束了', { field: 'id' });
    job.status = 'cancelled';
    job.finishedAt = nowIso();
    sendJson(res, 200, job);
  });
}

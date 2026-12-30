import { describe, expect, it } from 'vitest';
import { ALL_FIELDS, SECTIONS, SECRET_PATHS } from './settingsSchema';
import { diffPaths, getPath, issuesByPath, setPath, toDisplay, fromDisplay } from './settingsModel';

/** 后端默认文档的形状（crates/mt-core/src/settings.rs 的默认值），只用来检查路径都对得上 */
const DEFAULT_DOC = {
  general: { defaultTz: 'Asia/Shanghai', allowedOrigins: [], maxUploadBytes: 209715200 },
  storage: {
    backend: 'local',
    localDir: 'data/storage',
    s3: { endpoint: '', bucket: '', region: 'us-east-1', accessKeyId: '', secretAccessKey: '', sessionToken: '', pathStyle: true, allowHttp: false, skipTlsVerify: false, prefix: '', partMb: 8 },
  },
  ldap: { url: '', baseDn: '', bindDn: '', bindPassword: '', userFilter: '(|(mail={login})(uid={login}))', attrMail: 'mail', attrName: 'displayName', emailDomain: '', defaultRole: 'editor', loginHint: '', startTls: false, noTlsVerify: false, timeoutSecs: 5 },
  importExport: { importMaxMb: 50, importMaxRows: 500000, importSyncRows: 10000, importTempHours: 24, exportSyncRows: 10000, exportMaxRows: 1000000, exportPerView: 2, exportFileDays: 7 },
  automation: { webhookAllowPrivate: false, drainBatch: 200, deliverBatch: 20, runBatch: 20 },
  notifications: { smtp: { enabled: false, host: '', port: 587, security: 'start_tls', username: '', password: '', from: '', timeoutSecs: 10 }, dingtalk: { enabled: false, webhook: '', secret: '' }, wecom: { enabled: false, webhook: '' } },
  models: { allowPrivate: false, llmCallRecord: true, planMaxRows: 20000, planMaxLlmCalls: 2000 },
  mcp: { ratePerMin: 120 },
  audit: { anchorMinutes: 5, witnessMinutes: 60, alertMinutes: 30, sinks: { objectLock: { enabled: false, endpoint: '', bucket: '', region: 'us-east-1', accessKeyId: '', secretAccessKey: '', pathStyle: true, allowHttp: false, skipTlsVerify: false, prefix: '' }, dingtalk: { enabled: false, webhook: '', secret: '' } } },
  retention: { historyDays: 730, eventDays: 7, deliveryDays: 30, runDays: 30, notificationDays: 90, jobDays: 365, fileOrphanHours: 24, fileDays: 30, trashDays: 30, llmCallDays: 730, mcpCallDays: 90 },
};

describe('设置字段说明', () => {
  it('每个字段路径在默认文档里都有，而且不重复', () => {
    const seen = new Set<string>();
    for (const f of ALL_FIELDS) {
      expect(getPath(DEFAULT_DOC, f.path), f.path).not.toBeUndefined();
      expect(seen.has(f.path), f.path).toBe(false);
      seen.add(f.path);
    }
  });

  it('密钥字段都是 password，和 SECRET_PATHS 一一对应', () => {
    const secrets = ALL_FIELDS.filter((f) => f.kind === 'password').map((f) => f.path).sort();
    expect(secrets).toEqual([...SECRET_PATHS].sort());
  });

  it('每个页签至少一段', () => {
    for (const sections of Object.values(SECTIONS)) expect(sections.length).toBeGreaterThan(0);
  });

  it('数字字段都有上下限', () => {
    for (const f of ALL_FIELDS) if (f.kind === 'number') expect(f.min, f.path).toBeDefined();
  });
});

describe('路径读写', () => {
  it('setPath 不改原对象、补中间对象', () => {
    const doc = { a: { b: 1 } };
    const next = setPath(doc, 'a.c.d', 2);
    expect(doc).toEqual({ a: { b: 1 } });
    expect(next).toEqual({ a: { b: 1, c: { d: 2 } } });
    expect(getPath(next, 'a.c.d')).toBe(2);
    expect(getPath(next, 'a.x.y')).toBeUndefined();
  });

  it('diffPaths 列出变化的叶子', () => {
    const a = { x: { p: 1, q: 'a' }, y: [1, 2] };
    const b = { x: { p: 2, q: 'a' }, y: [1, 2] };
    expect(diffPaths(a, a, b)).toEqual(['x.p']);
    expect(diffPaths(a, a, a)).toEqual([]);
  });

  it('issuesByPath 归并、单位换算取整', () => {
    expect(issuesByPath([{ path: 'a.b', message: 'x' }, { path: 'a.b', message: 'y' }, { path: '', message: 'z' }])).toEqual({ 'a.b': ['x', 'y'], '': ['z'] });
    expect(toDisplay(2_097_152, 1_048_576)).toBe(2);
    expect(fromDisplay(12.5, 1_048_576)).toBe(13_107_200);
    expect(fromDisplay(null)).toBeUndefined();
  });
});

describe('设置路径定位', () => {
  it('映射跨页签字段并忽略未知路径', async () => {
    const { settingsSlugForPath } = await import('./settingsModel');
    expect(settingsSlugForPath('importExport.importMaxMb')).toBe('import-export');
    expect(settingsSlugForPath('audit.sinks.objectLock.bucket')).toBe('audit');
    for (const [slug, sections] of Object.entries(SECTIONS)) {
      for (const section of sections) for (const field of section.fields) expect(settingsSlugForPath(field.path), field.path).toBe(slug);
    }
    expect(settingsSlugForPath('unknown.value')).toBeNull();
    expect(settingsSlugForPath('')).toBeNull();
  });
});

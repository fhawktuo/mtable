import { http } from './client';
import type { JobProgress, JobStatus } from './exports';

/** 合同 API-M9 §2 系统设置：一份文档 + 版本号，PUT 整体保存。JSON 键是 camelCase。 */

export type StorageBackend = 'local' | 's3';

export interface S3Settings {
  endpoint: string;
  bucket: string;
  region: string;
  accessKeyId: string;
  /** 密钥字段：GET 回空串（有没有设看 secrets），PUT 留空 = 保留原值 */
  secretAccessKey: string;
  sessionToken: string;
  pathStyle: boolean;
  allowHttp: boolean;
  skipTlsVerify: boolean;
  prefix: string;
  partMb: number;
}

export interface StorageSettings {
  backend: StorageBackend;
  localDir: string;
  s3: S3Settings;
}

export interface SettingsDoc {
  general: { defaultTz: string; allowedOrigins: string[]; maxUploadBytes: number };
  storage: StorageSettings;
  ldap: {
    url: string;
    baseDn: string;
    bindDn: string;
    bindPassword: string;
    userFilter: string;
    attrMail: string;
    attrName: string;
    emailDomain: string;
    defaultRole: string;
    loginHint: string;
    startTls: boolean;
    noTlsVerify: boolean;
    timeoutSecs: number;
  };
  importExport: {
    importMaxMb: number;
    importMaxRows: number;
    importSyncRows: number;
    importTempHours: number;
    exportSyncRows: number;
    exportMaxRows: number;
    exportPerView: number;
    exportFileDays: number;
  };
  automation: { webhookAllowPrivate: boolean; drainBatch: number; deliverBatch: number; runBatch: number };
  notifications: {
    smtp: { enabled: boolean; host: string; port: number; security: 'plain' | 'start_tls' | 'tls'; username: string; password: string; from: string; timeoutSecs: number };
    dingtalk: { enabled: boolean; webhook: string; secret: string };
    wecom: { enabled: boolean; webhook: string };
  };
  models: { allowPrivate: boolean; llmCallRecord: boolean; planMaxRows: number; planMaxLlmCalls: number };
  mcp: { ratePerMin: number };
  /** 审计锚点（合同 API-M10 §1.5） */
  audit: {
    anchorMinutes: number;
    witnessMinutes: number;
    alertMinutes: number;
    sinks: {
      objectLock: { enabled: boolean; endpoint: string; bucket: string; region: string; accessKeyId: string; secretAccessKey: string; pathStyle: boolean; allowHttp: boolean; skipTlsVerify: boolean; prefix: string };
      dingtalk: { enabled: boolean; webhook: string; secret: string };
    };
  };
  retention: {
    historyDays: number;
    eventDays: number;
    deliveryDays: number;
    runDays: number;
    notificationDays: number;
    jobDays: number;
    fileOrphanHours: number;
    fileDays: number;
    trashDays: number;
    llmCallDays: number;
    mcpCallDays: number;
  };
}

/** 启动级信息（环境变量来的，改了要重启） */
export interface RuntimeInfo {
  version: string;
  git: string;
  bind: string;
  instances: number;
  poolMax: { meta: number; data: number; ddl: number };
  webDir: string | null;
  logFormat: string;
  accessLog: boolean;
  modelKeySet: boolean;
  reportPdfIssue?: string | null;
  reportOriginSet?: boolean;
  pushConfigured?: boolean;
}

export interface SettingLogItem {
  version: number;
  changedPaths: string[];
  updatedBy: { id: string } | null;
  createdAt: string;
}

export interface SettingsOut {
  version: number;
  doc: SettingsDoc;
  /** 哪些密钥已经设了：路径 → true */
  secrets: Record<string, boolean>;
  updatedBy: { id: string; name: string } | null;
  updatedAt: string | null;
  runtime: RuntimeInfo;
  /** 当前生效的文件存储，一句描述（local:/path 或 s3://host/bucket/prefix） */
  activeStorage: string;
  /** 另一个后端（不是当前生效的那个） */
  otherBackend: StorageBackend;
  /** 按设置能建出实例：一句描述；建不出：null，原因看 otherStorageError */
  otherStorage: string | null;
  otherStorageError: string | null;
  recent: SettingLogItem[];
}

export interface SettingIssue {
  path: string;
  message: string;
}

export const getSettings = () => http.get<SettingsOut>('/settings');
/** 整体保存；expectedVersion 和服务器上的不一致 → 412 VERSION_CONFLICT */
export const saveSettings = (doc: SettingsDoc, expectedVersion: number) => http.put<SettingsOut>('/settings', doc, { expectedVersion });
export const testNotificationChannel = (config: SettingsDoc['notifications'], channel: 'email' | 'dingtalk' | 'wecom', to?: string) =>
  http.post<{ ok: boolean; latencyMs: number; error?: string }>('/settings/notifications/test', { config, channel, to });

export interface StorageTestResult {
  ok: boolean;
  latencyMs: number;
  error?: string;
  code?: string;
}

/** 用还没保存的存储设置试一下能不能用 */
export const testStorage = (storage: StorageSettings) => http.post<StorageTestResult>('/settings/storage/test', storage);

/** 存储迁移 / 清理任务做完的结果（合同 API-M9 §2.4） */
export interface StorageJobResult {
  /** 迁移：拷过去的 */
  migrated?: number;
  /** 迁移：那边已经有一样大的，跳过 */
  skipped?: number;
  /** 清理：删掉的 */
  deleted?: number;
  failed: number;
  bytes: number;
  total: number | null;
  /** 失败的前 20 个 */
  errors: { key: string; error: string }[];
  from?: StorageBackend;
  to?: StorageBackend;
  backend?: StorageBackend;
}

/** 存储迁移 / 清理任务：系统任务，不挂 Base，同时只跑一个 */
export interface StorageJob extends Partial<StorageJobResult> {
  id: string;
  jobType: 'storageMigrate' | 'storageCleanup';
  fileName: string;
  requestedBy: { id: string | null; kind: string; name: string | null };
  status: JobStatus;
  progress: JobProgress | null;
  size: number | null;
  error: string | null;
  createdAt: string;
  startedAt?: string | null;
  finishedAt: string | null;
}

export const listStorageJobs = (signal?: AbortSignal) => http.get<{ items: StorageJob[] }>('/settings/storage/jobs', { limit: 20 }, signal);
/** 从 from 拷到另一个后端（后台任务） */
export const startMigrate = (from: StorageBackend, expectedVersion: number) => http.post<StorageJob>('/settings/storage/migrate', { from, expectedVersion });
/** 删掉 backend 上的全部文件（不能是当前生效的那个） */
export const startCleanup = (backend: StorageBackend, expectedVersion: number) => http.post<StorageJob>('/settings/storage/cleanup', { backend, expectedVersion });
export const cancelStorageJob = (id: string) => http.post<StorageJob>(`/settings/storage/jobs/${id}/cancel`);

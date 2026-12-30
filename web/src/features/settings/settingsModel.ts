import type { SettingsDoc, SettingIssue } from '@/api/settings';
import type { SettingsSlug } from './settingsSchema';

/** 系统设置页的纯逻辑：草稿怎么改、哪里脏了、接口报的错怎么对到字段上。 */

export type Json = string | number | boolean | null | Json[] | { [k: string]: Json };

/** 按 a.b.c 取值；中间不是对象就回 undefined */
export function getPath(doc: unknown, path: string): unknown {
  let cur: unknown = doc;
  for (const seg of path.split('.')) {
    if (cur === null || typeof cur !== 'object') return undefined;
    cur = (cur as Record<string, unknown>)[seg];
  }
  return cur;
}

/** 按 a.b.c 写值（返回新对象，不改原来的）；中间缺的对象补上 */
export function setPath<T>(doc: T, path: string, value: unknown): T {
  const segs = path.split('.');
  const root = { ...((doc ?? {}) as object) } as Record<string, unknown>;
  let cur = root;
  for (let i = 0; i < segs.length - 1; i += 1) {
    const seg = segs[i]!;
    const next = cur[seg];
    cur[seg] = { ...((next ?? {}) as object) };
    cur = cur[seg] as Record<string, unknown>;
  }
  cur[segs[segs.length - 1]!] = value;
  return root as T;
}

/** 两份文档里值不一样的叶子路径（按 schema 的键走；数组整个算一个值） */
export function diffPaths(schema: unknown, before: unknown, after: unknown, prefix = ''): string[] {
  if (schema !== null && typeof schema === 'object' && !Array.isArray(schema)) {
    return Object.entries(schema as Record<string, unknown>).flatMap(([k, sub]) => {
      const path = prefix ? `${prefix}.${k}` : k;
      return diffPaths(sub, getPath(before, k), getPath(after, k), path);
    });
  }
  return JSON.stringify(before) === JSON.stringify(after) ? [] : [prefix];
}

/** 页面上「有 N 处改动」和保存时的比较：密钥字段空串等于没改 */
export function dirtyPaths(saved: SettingsDoc, draft: SettingsDoc, schemaDoc: SettingsDoc): string[] {
  return diffPaths(schemaDoc, saved, draft);
}

/** 接口回的 issues 按路径归并；没路径的放 '' */
export function issuesByPath(issues: SettingIssue[]): Record<string, string[]> {
  const out: Record<string, string[]> = {};
  for (const i of issues) (out[i.path] ??= []).push(i.message);
  return out;
}

/** 版本冲突的 details.current */
export function conflictVersion(details: unknown): number | null {
  if (typeof details !== 'object' || details === null) return null;
  const cur = (details as { current?: unknown }).current;
  return typeof cur === 'number' ? cur : null;
}

export const MB = 1_048_576;

/** 数字字段显示值：文档值 / factor；不是数字回 undefined */
export function toDisplay(v: unknown, factor = 1): number | undefined {
  return typeof v === 'number' && Number.isFinite(v) ? v / factor : undefined;
}

/** 显示值 → 文档值（factor 倍，取整） */
export function fromDisplay(v: number | null | undefined, factor = 1): number | undefined {
  if (v === null || v === undefined || !Number.isFinite(v)) return undefined;
  return Math.round(v * factor);
}

export function formatBytes(bytes: number): string {
  if (bytes % MB === 0) return `${bytes / MB} MB`;
  return `${bytes} B`;
}

/** 设置字段路径对应的页签。 */
export function settingsSlugForPath(path: string): SettingsSlug | null {
  const section = path.split('.')[0];
  const sections: Record<string, SettingsSlug> = {
    general: 'general', storage: 'storage', ldap: 'ldap', importExport: 'import-export',
    automation: 'automation', notifications: 'notifications', models: 'models', mcp: 'mcp', retention: 'retention', audit: 'audit',
  };
  return section ? sections[section] ?? null : null;
}

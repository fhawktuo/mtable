import { AsyncLocalStorage } from 'node:async_hooks';
import type { MockDb, RecordRow } from './db.js';
import type { Field, FilterGroup, RecordData } from '../src/api/types.js';
import { matchesFilter } from '../src/shared/filterEval.js';
import { HttpError } from './util.js';

export type Policy = {
  allowImport?: boolean; allowExport?: boolean;
  role: string; tableId: string; revision: number; hiddenFieldIds: string[]; readOnlyFieldIds: string[];
  rowMode: 'all' | 'none' | 'filter'; filter: FilterGroup | null;
};
const policies = new WeakMap<MockDb, Map<string, Policy>>();
export function rules(db: MockDb) {
  if (!policies.has(db)) policies.set(db, new Map());
  return policies.get(db)!;
}
export const identity = new AsyncLocalStorage<string>();
export function policyOf(db: MockDb, table: string) {
  return rules(db).get(table + '/' + db.auth.members.get(identity.getStore() ?? '')?.role);
}

export function withActors<T extends Pick<RecordRow, 'data' | 'createdBy' | 'updatedBy'>>(fields: Field[], row: T): T {
  const data = { ...row.data };
  for (const f of fields) {
    if (f.type === 'createdBy' || f.type === 'updatedBy') data[f.id] = row[f.type] || null;
    if (f.type === 'collaborator') data[f.id] ??= [];
  }
  return { ...row, data };
}

export function allowed(fields: Field[], row: RecordRow, p?: Policy, userId = identity.getStore()) {
  if (!p || p.rowMode === 'all') return true;
  return p.rowMode === 'filter' && !!p.filter && matchesFilter(withActors(fields, row), p.filter, { fields, userId, timeZone: 'Asia/Shanghai', nowMs: Date.now() });
}

export function checkAccess(db: MockDb, table: string, fields: Field[], patch: RecordData, old?: RecordRow) {
  const p = policyOf(db, table);
  if (!p) return;
  const actor = identity.getStore();
  const row = { ...old, createdBy: old?.createdBy ?? actor, updatedBy: actor, data: { ...old?.data, ...patch } } as RecordRow;
  if (Object.keys(patch).some((id) => p.hiddenFieldIds.includes(id) || p.readOnlyFieldIds.includes(id)) || !allowed(fields, row, p)) {
    throw new HttpError(403, 'FORBIDDEN', '超出当前权限范围');
  }
}

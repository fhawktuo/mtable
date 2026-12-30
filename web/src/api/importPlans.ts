import { http } from './client';

export type ConditionOp = 'equals' | 'not_equals' | 'contains' | 'not_contains' | 'starts_with' | 'regex' | 'empty' | 'not_empty' | 'greater' | 'less';
export interface Condition { field: string; op: ConditionOp; value: string }
/** any=false 全部满足，true 任一满足；对 rules 和 groups 一起生效。groups 是嵌套的子分组，旧配置没有这个字段 */
export interface Conditions { any: boolean; rules: Condition[]; groups?: Conditions[] }
export type TransformAction = 'constant' | 'trim' | 'replace' | 'extract' | 'number' | 'date' | 'join';
export type CategorySource =
  | { type: 'field_values' | 'select_options'; tableId: string; fieldId: string }
  | { type: 'linked_records'; tableId: string; fieldIds: string[]; parentOutputs: string[] };
export type UnmatchedCategory = 'review' | 'empty' | 'default';
export type ProcessingStep = { id: string; when?: Conditions | null } & (
  | { type: 'transform'; input: string[]; output: string; action: TransformAction; argument: string; replacement: string }
  | { type: 'rules'; output: string; rules: { conditions: Conditions; value: string }[]; fallback?: string | null }
  | { type: 'llm'; input: string[]; output: string; connectionId: string | null; instructions: string; categories: string[];
      source?: CategorySource | null; onUnmatched?: UnmatchedCategory; defaultPath?: string[] }
);
export interface PlanMapping { source: string; fieldId: string }
export interface PlanConfig {
  tableId: string;
  mappings: PlanMapping[];
  steps: ProcessingStep[];
  matchGroups: string[][];
  onMatch: 'skip' | 'update' | 'review';
  onMissing: 'create' | 'skip' | 'review';
  updateFields: string[];
  executionMode: 'confirm' | 'automatic';
  createLinkedRecords: boolean;
}
export interface ImportPlan {
  id: string; baseId: string; name: string; draft: PlanConfig; published: PlanConfig | null; version: number; revision: number;
  migratedAutomationId?: string | null;
}
export interface PlanRun {
  id: string; planId: string; planVersion: number; config: PlanConfig; fileName: string; sheetName: string;
  status: 'processing' | 'review' | 'writing' | 'done' | 'partial' | 'failed' | 'cancelled';
  error: string | null; createdAt: string; updatedAt: string; leaseUntil: string | null;
}
export interface PlanRowResult {
  status: 'ready' | 'skip' | 'review' | 'created' | 'updated';
  action: 'create' | 'update' | 'skip' | 'review'; reason: string | null;
  cells: Record<string, string>; data: Record<string, unknown>; matchData: Record<string, unknown>;
  expected: { id: string; version: number } | null; before: Record<string, unknown> | null; llmCalls: number;
  plannedLinks: { fieldId: string; targetTableId: string; name: string }[];
  trace?: { stepId: string; output: string; kind: string; state: string; rule: number | null }[];
}
export interface PlanRow { rowNumber: number; source: Record<string, string>; result: PlanRowResult | null }
export interface ModelConnection { id: string; name: string; endpoint: string; model: string }
export interface ModelInput { name: string; endpoint: string; model: string; apiKey?: string }
export const plansApi = {
  list: (base: string) => http.get<{ items: ImportPlan[] }>(`/bases/${base}/import-plans`),
  get: (id: string) => http.get<ImportPlan>(`/import-plans/${id}`),
  create: (base: string, name: string, config: PlanConfig) => http.post<ImportPlan>(`/bases/${base}/import-plans`, { name, config }),
  save: (id: string, name: string, config: PlanConfig, revision: number) => http.patch<ImportPlan>(`/import-plans/${id}`, { name, config, revision }),
  publish: (id: string, revision: number) => http.post<ImportPlan>(`/import-plans/${id}/publish`, { revision }),
  remove: (id: string) => http.delete<void>(`/import-plans/${id}`),
  migrate: (id: string) => http.post<import('./types-m3-automation').Automation>(`/import-plans/${id}/automation`, {}),
  start: (id: string, importId: string, sheet: number, bindings: Record<string, string>, createLinkedRecords: boolean) =>
    http.post<PlanRun>(`/import-plans/${id}/runs`, { importId, sheet, bindings, createLinkedRecords }),
  runs: (id: string) => http.get<{ items: PlanRun[] }>(`/import-plans/${id}/runs`),
  status: (id: string) => http.get<{ run: PlanRun; counts: Record<string, number> }>(`/import-plan-runs/${id}`),
  rows: (id: string, after = 0, status?: string) => http.get<{ items: PlanRow[]; next: number | null }>(`/import-plan-runs/${id}/rows`, { after, limit: 100, status }),
  edit: (id: string, line: number, cells: Record<string, string>, action?: string) =>
    http.patch<PlanRowResult>(`/import-plan-runs/${id}/rows/${line}`, { cells, action }),
  confirm: (id: string) => http.post<PlanRun>(`/import-plan-runs/${id}/confirm`, {}),
  resume: (id: string) => http.post<PlanRun>(`/import-plan-runs/${id}/resume`, {}),
  reopen: (id: string) => http.post<PlanRun>(`/import-plan-runs/${id}/reopen`, {}),
  cancel: (id: string) => http.post<PlanRun>(`/import-plan-runs/${id}/cancel`, {}),
  testModel: (id: string, input: Record<string, string>, instructions: string, categories: string[]) =>
    http.post<{ category: string }>(`/model-connections/${id}/test`, { input, instructions, categories }),
  models: () => http.get<{ items: ModelConnection[] }>('/model-connections'),
  saveModel: (input: ModelInput, id?: string) => id
    ? http.patch<ModelConnection>(`/model-connections/${id}`, input)
    : http.post<ModelConnection>('/model-connections', input),
};

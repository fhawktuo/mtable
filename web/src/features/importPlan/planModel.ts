import type { Table } from '@/api';
import type { Conditions, PlanConfig, ProcessingStep } from '@/api/importPlans';
import { isImportableType } from '@/shared/fieldMeta';

export function defaultPlan(table: Table): PlanConfig {
  return {
    tableId: table.id,
    mappings: table.fields.filter((f) => isImportableType(f.type) && !f.invalidated).map((f) => ({ source: f.name, fieldId: f.id })),
    steps: [], matchGroups: [], onMatch: 'skip', onMissing: 'create', updateFields: [], executionMode: 'confirm', createLinkedRecords: false,
  };
}
export const emptyConditions = (): Conditions => ({ any: false, rules: [] });
export const emptyRule = (): Conditions['rules'][number] => ({ field: '', op: 'contains', value: '' });
/** 新子分组自带一条空条件，方便直接填 */
export const emptyGroup = (): Conditions => ({ any: false, rules: [emptyRule()] });
/** 与服务端一致：顶层是第 1 层，最多 5 层 */
export const MAX_CONDITION_DEPTH = 5;
export const hasConditions = (c: Conditions): boolean => c.rules.length > 0 || (c.groups ?? []).some(hasConditions);
/** 条件树里引用的全部字段名（含子分组，按出现顺序、不去重） */
export const conditionFields = (c: Conditions | null | undefined): string[] =>
  c ? [...c.rules.map((r) => r.field), ...(c.groups ?? []).flatMap(conditionFields)] : [];
export function newStep(type: ProcessingStep['type'], connectionId: string | null = null): ProcessingStep {
  const base = { id: globalThis.crypto?.randomUUID?.() ?? `step-${Date.now()}-${Math.random().toString(36).slice(2)}`, when: null };
  if (type === 'transform') return { ...base, type, input: [], output: '', action: 'trim', argument: '', replacement: '' };
  if (type === 'rules') return { ...base, type, output: '', rules: [{ conditions: { any: false, rules: [emptyRule()] }, value: '' }], fallback: null };
  return { ...base, type, input: [], output: '', connectionId, instructions: '', categories: [] };
}
export function stepLabel(type: ProcessingStep['type']) {
  return { transform: '数据转换', rules: '规则分类', llm: 'LLM 分类' }[type];
}
export function sourceKeys(config: PlanConfig): string[] {
  return [...new Set([...config.mappings.map((m) => m.source), ...config.steps.flatMap((s) =>
    [s.output, ...(s.type === 'llm' && s.source?.type === 'linked_records' ? s.source.parentOutputs : [])])].filter(Boolean))];
}

export function categoryIssue(step: Extract<ProcessingStep, { type: 'llm' }>, tables: Table[]): string | null {
  if (!step.connectionId || !step.input.length) return '请选择模型和输入字段';
  const source = step.source;
  if (!source) return step.categories.length ? null : '请填写类别';
  const table = tables.find((t) => t.id === source.tableId);
  if (!table) return '请选择分类来源表';
  if (source.type === 'linked_records') {
    const outputs = [...source.parentOutputs, step.output];
    if (!source.fieldIds.length || source.fieldIds.some((id) => !table.fields.some((f) => f.id === id)) ||
        source.parentOutputs.length !== source.fieldIds.length - 1 || outputs.some((s) => !s.trim()) ||
        new Set(outputs).size !== outputs.length) return '请选择分类层级并填写不同的输出字段名';
  } else if (!table.fields.some((f) => f.id === source.fieldId && (source.type !== 'select_options' || ['singleSelect', 'multiSelect'].includes(f.type)))) {
    return '请选择有效的分类字段';
  }
  const levels = source.type === 'linked_records' ? source.fieldIds.length : 1;
  if (step.onUnmatched === 'default' && (step.defaultPath?.length !== levels || step.defaultPath.some((s) => !s.trim())))
    return '请填写完整的默认分类路径';
  return null;
}

/** 按步骤顺序找出需要从文件绑定的字段。 */
export function fileSources(config: PlanConfig): string[] {
  const produced = new Set<string>();
  const sources = new Set<string>();
  const add = (s: string) => { if (s && !produced.has(s)) sources.add(s); };
  for (const step of config.steps) {
    conditionFields(step.when).forEach(add);
    if (step.type === 'rules') step.rules.forEach((r) => conditionFields(r.conditions).forEach(add));
    else step.input.forEach(add);
    produced.add(step.output);
    if (step.type === 'llm' && step.source?.type === 'linked_records') step.source.parentOutputs.forEach((s) => produced.add(s));
  }
  config.mappings.forEach((m) => add(m.source));
  return [...sources];
}

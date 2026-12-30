import type { Step, Table, Trigger } from '@/api';
import { conditionFields } from '@/features/importPlan/planModel';

/** 触发数据来自文件时只使用样例列，记录触发器才使用表字段。 */
export function triggerRowKeys(trigger: Trigger, table: Table | null): string[] {
  if (trigger.type === 'file_uploaded') return trigger.config.sampleColumns ?? [];
  if (trigger.type === 'manual' || trigger.type === 'schedule') return [];
  return table?.fields.map((f) => f.name) ?? [];
}

/** 沿当前节点的上游路径推导列名，查询记录会替换输入列。 */
export function rowKeys(initial: string[], prior: Step[], tables: Table[]): string[] {
  let keys = [...initial];
  for (const step of prior) {
    if (step.type === 'find_records') keys = tables.find((t) => t.id === step.config.tableId)?.fields.map((f) => f.name) ?? [];
    if (step.type === 'process_data') {
      for (const op of step.config.operations) {
        if (op.output) keys.push(op.output);
        if (op.type === 'llm' && op.source?.type === 'linked_records') keys.push(...op.source.parentOutputs);
      }
    }
    if (step.type === 'join_data') keys.push(...step.config.mappings.map(m => m.output));
    if (step.type === 'drop_columns') keys = keys.filter((k) => !step.config.columns.includes(k));
  }
  return [...new Set(keys.filter(Boolean))];
}

/** 推导需要绑定的文件列，处理节点生成的字段无需绑定。 */
export function fileInputs(steps: Step[]): string[] {
  const needed = new Set<string>();
  const available = new Map<string, Set<string>>([['{{trigger.rows}}', new Set()]]);
  for (const step of steps) {
    if (step.type !== 'process_data' && step.type !== 'filter_data' && step.type !== 'join_data' && step.type !== 'deduplicate' && step.type !== 'drop_columns' && step.type !== 'import_records') continue;
    const origin = available.get(step.config.input);
    if (!origin) continue;
    const produced = new Set(origin);
    const need = (key: string) => { if (key && !produced.has(key)) needed.add(key); };
    if (step.type === 'process_data') {
      // 同一节点里按顺序执行：前一个操作的输出列算后一个的可用列
      for (const op of step.config.operations) {
        conditionFields(op.when).forEach(need);
        if (op.type === 'rules') op.rules.forEach((r) => conditionFields(r.conditions).forEach(need));
        else op.input.forEach(need);
        if (op.output) produced.add(op.output);
        if (op.type === 'llm' && op.source?.type === 'linked_records') op.source.parentOutputs.forEach((c) => produced.add(c));
      }
    } else if (step.type === 'join_data' || step.type === 'deduplicate') {
      const c = step.config;
      c.keys.forEach(need);
      if (!c.tableId) { c.sourceKeys.forEach(need); c.mappings.forEach(m => need(m.source)); }
      conditionFields(c.when ?? null).forEach(need);
      conditionFields(c.candidates ?? null).forEach(need);
      c.mappings.forEach(m => produced.add(m.output));
    } else if (step.type === 'filter_data') {
      conditionFields(step.config.conditions).forEach(need);
    } else if (step.type === 'drop_columns') {
      step.config.columns.forEach((c) => produced.delete(c));
    } else {
      step.config.plan.mappings.forEach((m) => need(m.source));
    }
    available.set(`{{steps.${step.key}.rows}}`, produced);
  }
  return [...needed];
}

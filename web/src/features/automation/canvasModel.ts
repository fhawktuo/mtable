import type { FlowGraph, Step } from '@/api';

export const TRIGGER_NODE = '__trigger';
export const NODE_WIDTH = 300;
const dataNode = (step: Step): step is Extract<Step, { type: 'process_data' | 'filter_data' | 'join_data' | 'deduplicate' | 'drop_columns' | 'import_records' }> =>
  step.type === 'process_data' || step.type === 'filter_data' || step.type === 'join_data' || step.type === 'deduplicate' || step.type === 'drop_columns' || step.type === 'import_records';
const rowSource = (step: Step) => dataNode(step) || step.type === 'find_records';

/** 旧版步骤按原有顺序摆放，已有行数据来源保留为连线。 */
export function legacyGraph(steps: Step[]): FlowGraph {
  const positions: FlowGraph['positions'] = { [TRIGGER_NODE]: { x: 0, y: 80 } };
  const edges: FlowGraph['edges'] = [];
  const prior = new Set<string>();
  steps.forEach((step, i) => {
    const input = dataNode(step) ? step.config.input : null;
    const from = input?.match(/^\{\{steps\.([a-z][a-z0-9_]*?)\.rows\}\}$/)?.[1];
    const source = input === '{{trigger.rows}}' ? TRIGGER_NODE
      : from && prior.has(from) ? from : (steps[i - 1]?.key ?? TRIGGER_NODE);
    positions[step.key] = { x: (i + 1) * NODE_WIDTH, y: 80 };
    edges.push({ source, target: step.key });
    prior.add(step.key);
  });
  return { positions, edges };
}

export function withInput(step: Step, source: string): Step {
  if (!dataNode(step)) return step;
  const input = source === TRIGGER_NODE ? '{{trigger.rows}}' : '{{steps.' + source + '.rows}}';
  return { ...step, config: { ...step.config, input } } as Step;
}

/** 按连线排序，保持同级节点的原有顺序。未连接时允许在画布继续编辑。 */
export function compileCanvas(graph: FlowGraph, steps: Step[]): { steps: Step[]; error: string | null } {
  const fail = (error: string) => ({ steps, error });
  const byKey = new Map(steps.map((s) => [s.key, s]));
  if (byKey.size !== steps.length || Object.keys(graph.positions).length !== steps.length + 1 ||
      !graph.positions[TRIGGER_NODE] || steps.some((s) => !graph.positions[s.key])) return fail('画布节点不完整');
  const parents = new Map<string, string>();
  for (const { source, target } of graph.edges) {
    if (!byKey.has(target) || (source !== TRIGGER_NODE && !byKey.has(source)) || source === target || parents.has(target))
      return fail('连线无效，每个节点只能有一个输入');
    const targetStep = byKey.get(target)!;
    const sourceStep = byKey.get(source);
    if (dataNode(targetStep) && source !== TRIGGER_NODE && (!sourceStep || !rowSource(sourceStep)))
      return fail('数据节点需要连接触发器、查询、处理或导入节点');
    parents.set(target, source);
  }
  if (parents.size !== steps.length) return fail('请将所有节点连接到触发器');
  const done = new Set([TRIGGER_NODE]);
  const ordered: Step[] = [];
  while (ordered.length < steps.length) {
    const step = steps.find((s) => !done.has(s.key) && done.has(parents.get(s.key)!));
    if (!step) return fail('连线存在循环，请检查节点');
    ordered.push(withInput(step, parents.get(step.key)!));
    done.add(step.key);
  }
  return { steps: ordered, error: null };
}

export function connectCanvas(graph: FlowGraph, steps: Step[], source: string, target: string): { graph: FlowGraph; error: string | null } {
  const keys = new Set(steps.map((s) => s.key));
  if ((source !== TRIGGER_NODE && !keys.has(source)) || !keys.has(target) || source === target)
    return { graph, error: '请选择不同的有效节点' };
  const targetStep = steps.find((s) => s.key === target)!;
  const sourceStep = steps.find((s) => s.key === source);
  if (dataNode(targetStep) && source !== TRIGGER_NODE && (!sourceStep || !rowSource(sourceStep)))
    return { graph, error: '数据节点需要连接触发器、查询、处理或导入节点' };
  const next = { ...graph, edges: [...graph.edges.filter((e) => e.target !== target), { source, target }] };
  const seen = new Set([target]);
  let current: string | undefined = source;
  while (current && current !== TRIGGER_NODE) {
    if (seen.has(current)) return { graph, error: '连线不能形成循环' };
    seen.add(current);
    current = next.edges.find((e) => e.target === current)?.source;
  }
  return { graph: next, error: null };
}

export function ancestors(graph: FlowGraph, key: string): Set<string> {
  const seen = new Set<string>();
  let current = graph.edges.find((e) => e.target === key)?.source;
  while (current && current !== TRIGGER_NODE && !seen.has(current)) {
    seen.add(current);
    current = graph.edges.find((e) => e.target === current)?.source;
  }
  return seen;
}

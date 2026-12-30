import { describe, expect, it } from 'vitest';
import type { Step } from '@/api';
import { defaultStep } from './automationModel';
import { ancestors, compileCanvas, connectCanvas, legacyGraph, TRIGGER_NODE } from './canvasModel';
import { fileInputs } from './dataFlowModel';

const process = (key: string): Step => defaultStep('process_data', 'table', key);
const find = (key: string): Step => defaultStep('find_records', 'table', key);

describe('自动化画布', () => {
  it('按连线重排并绑定行输入，支持一个输出连接多个节点', () => {
    const steps = [process('b'), process('a'), find('f'), process('c')];
    const graph = legacyGraph(steps);
    graph.edges = [
      { source: TRIGGER_NODE, target: 'f' }, { source: 'f', target: 'a' },
      { source: 'a', target: 'b' }, { source: 'a', target: 'c' },
    ];
    const result = compileCanvas(graph, steps);
    expect(result.error).toBeNull();
    expect(result.steps.map((s) => s.key)).toEqual(['f', 'a', 'b', 'c']);
    expect(result.steps.find((s) => s.key === 'a')).toMatchObject({ config: { input: '{{steps.f.rows}}' } });
    expect(ancestors(graph, 'c')).toEqual(new Set(['a', 'f']));
    expect(fileInputs(result.steps)).toEqual([]);
  });

  it('允许重新连接输入，拒绝循环和非行输出', () => {
    const steps = [process('a'), process('b'), defaultStep('send_notification', 'table', 'n', '通知')];
    const graph = legacyGraph(steps);
    graph.edges = [{ source: TRIGGER_NODE, target: 'a' }, { source: 'a', target: 'b' }, { source: 'b', target: 'n' }];
    expect(connectCanvas(graph, steps, 'b', 'a').error).toContain('循环');
    expect(connectCanvas(graph, steps, 'n', 'b').error).toContain('查询');
    const changed = connectCanvas(graph, steps, TRIGGER_NODE, 'b');
    expect(changed.error).toBeNull();
    expect(changed.graph.edges.filter((e) => e.target === 'b')).toEqual([{ source: TRIGGER_NODE, target: 'b' }]);
    expect(compileCanvas({ ...graph, edges: graph.edges.slice(1) }, steps).error).toContain('连接');
  });

  it('旧流程保留已有数据来源', () => {
    const a = process('a');
    const b = process('b');
    const c = { ...b, key: 'c', config: { ...b.config, input: '{{steps.a.rows}}' } } as Step;
    const graph = legacyGraph([a, b, c]);
    expect(graph.edges.at(-1)).toEqual({ source: 'a', target: 'c' });
    expect(compileCanvas(graph, [a, b, c]).error).toBeNull();
  });
});

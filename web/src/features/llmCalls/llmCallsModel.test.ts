import { describe, expect, it } from 'vitest';
import { ERROR_CODE_LABEL, ORIGIN_OPTIONS, headline, labelOf, latency, rate, taskTitle, tokens } from './llmCallsModel';
import type { LlmCallSummary } from '@/api/llmCalls';

const total: LlmCallSummary = { calls: 120, success: 100, p50Ms: 820, p95Ms: 12_400, promptTokens: 3000, completionTokens: 240, overridden: 7, successRate: 100 / 120, overriddenRate: 0.07 };

describe('模型调用页的纯逻辑', () => {
  it('比例：分母 0 给 —，不足 100 留一位小数', () => {
    expect(rate(0, 0)).toBe('—');
    expect(rate(1, 3)).toBe('33.3%');
    expect(rate(100, 120)).toBe('83%');
  });

  it('耗时：1 秒以上用秒', () => {
    expect(latency(820)).toBe('820 ms');
    expect(latency(12_400)).toBe('12.4 s');
    expect(latency(25_000)).toBe('25 s');
    expect(latency(125_000)).toBe('125 s');
  });

  it('四个数从总计里拼出来', () => {
    const h = headline(total);
    expect(h.map((x) => x.label)).toEqual(['调用次数', '成功率', '耗时 p50 / p95', '人工纠正率']);
    expect(h[0]?.value).toBe('120');
    expect(h[1]?.value).toBe('83%');
    expect(h[2]?.value).toBe('820 ms / 12.4 s');
    expect(h[3]?.value).toBe('7%');
  });

  it('类别：人工改过的给「模型值 → 人工值」，清空也看得出来', () => {
    expect(labelOf({ category: null, overridden: false, finalValue: null })).toBe('—');
    expect(labelOf({ category: '交通', overridden: false, finalValue: null })).toBe('交通');
    expect(labelOf({ category: '交通', overridden: true, finalValue: '餐饮' })).toBe('交通 → 餐饮');
    expect(labelOf({ category: '交通', overridden: true, finalValue: '' })).toBe('交通 → （清空）');
  });

  it('任务标题、token 合计、选项', () => {
    expect(taskTitle({ stepName: null, outputColumn: '分类' })).toBe('? → 分类');
    expect(taskTitle({ stepName: 'LLM 分类', outputColumn: '分类' })).toBe('LLM 分类 → 分类');
    expect(tokens({ promptTokens: null, completionTokens: null })).toBe('—');
    expect(tokens({ promptTokens: null, completionTokens: 0 })).toBe('— / 0');
    expect(tokens({ promptTokens: 3000, completionTokens: 240 })).toBe('3,000 / 240');
    expect(ORIGIN_OPTIONS.map((o) => o.value)).toEqual(['import_plan', 'automation', 'automation_retry', 'connection_test']);
    expect(ERROR_CODE_LABEL.MODEL_OUT_OF_RANGE).toBe('类别不在候选里');
  });
});

import type { LlmCallOrigin, LlmCallStatus, LlmCallSummary, LlmCallTaskStats } from '@/api/llmCalls';

export const ORIGIN_LABEL: Record<LlmCallOrigin, string> = {
  import_plan: '导入方案',
  automation: '自动化',
  automation_retry: '自动化重试',
  connection_test: '连接测试',
};

export const STATUS_LABEL: Record<LlmCallStatus, string> = {
  success: '成功',
  invalid: '结果无效',
  http_error: 'HTTP 错误',
  network_error: '网络错误',
};

/** antd Tag 的颜色（用主题里有的语义色名） */
export const STATUS_COLOR: Record<LlmCallStatus, string> = {
  success: 'success',
  invalid: 'warning',
  http_error: 'error',
  network_error: 'error',
};

/** 稳定错误码的人话 */
export const ERROR_CODE_LABEL: Record<string, string> = {
  MODEL_HTTP: '模型服务报错',
  MODEL_TIMEOUT: '超时',
  MODEL_NETWORK: '网络不通',
  MODEL_TOO_LARGE: '响应过大',
  MODEL_EMPTY: '空响应',
  MODEL_INVALID_JSON: '格式不对',
  MODEL_OUT_OF_RANGE: '类别不在候选里',
};

const options = <T extends string>(labels: Record<T, string>) =>
  (Object.keys(labels) as T[]).map((value) => ({ value, label: labels[value] }));

export const ORIGIN_OPTIONS = options(ORIGIN_LABEL);
export const STATUS_OPTIONS = options(STATUS_LABEL);

/** 比例：分母为 0 给「—」；样本不足 100 留一位小数 */
export function rate(numerator: number, denominator: number): string {
  if (!denominator) return '—';
  return ((100 * numerator) / denominator).toFixed(denominator >= 100 ? 0 : 1) + '%';
}

/** 耗时：1 秒以上用秒（一位小数，整秒不带 .0；100 秒以上不带小数） */
export function latency(ms: number): string {
  if (ms < 1000) return Math.round(ms) + ' ms';
  const s = (ms / 1000).toFixed(ms >= 100_000 ? 0 : 1);
  return (s.endsWith('.0') ? s.slice(0, -2) : s) + ' s';
}

/** 「步骤 → 输出列」 */
export function taskTitle(t: Pick<LlmCallTaskStats, 'stepName' | 'outputColumn'>): string {
  return (t.stepName ?? '?') + ' → ' + t.outputColumn;
}

/** token 合计「输入 / 输出」 */
export function tokens(t: Pick<LlmCallTaskStats, 'promptTokens' | 'completionTokens'>): string {
  if (t.promptTokens === null && t.completionTokens === null) return '—';
  return (t.promptTokens?.toLocaleString() ?? '—') + ' / ' + (t.completionTokens?.toLocaleString() ?? '—');
}

/** 四个数：次数、成功率、p50 / p95、人工纠正率 */
export function headline(total: LlmCallSummary): { label: string; value: string; hint: string }[] {
  return [
    { label: '调用次数', value: total.calls.toLocaleString(), hint: '成功 ' + total.success.toLocaleString() + ' 次' },
    { label: '成功率', value: rate(total.success, total.calls), hint: '失败多为类别不在候选里' },
    { label: '耗时 p50 / p95', value: latency(total.p50Ms) + ' / ' + latency(total.p95Ms), hint: '从发出请求到拿到结果' },
    { label: '人工纠正率', value: rate(total.overridden, total.success), hint: '核对页改掉类别的比例' },
  ];
}

/** 类别的展示：被人工改过时给「模型值 → 人工值」 */
export function labelOf(c: { category: string | null; overridden: boolean; finalValue: string | null }): string {
  if (!c.category) return '—';
  if (c.overridden && c.finalValue !== null) return c.category + ' → ' + (c.finalValue || '（清空）');
  return c.category;
}

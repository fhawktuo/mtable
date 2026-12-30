/**
 * 保存返回时，以服务端结果为基线，只保留提交之后又修改过的字段。
 * 两个编辑器都按不可变方式更新配置，未修改的数组和对象仍与提交时共用引用。
 */
export function rebaseDraft<T extends object>(submitted: T, current: T | null, saved: T): T | null {
  if (!current || current === submitted) return null;
  const next = { ...saved };
  for (const key of Object.keys(current) as (keyof T)[]) {
    if (current[key] !== submitted[key]) next[key] = current[key];
  }
  return next;
}

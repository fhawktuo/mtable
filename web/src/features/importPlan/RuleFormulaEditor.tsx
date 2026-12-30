import { createContext, useCallback, useContext, useMemo, useRef, useState, type ReactNode } from 'react';
import { Alert, Button, Input, Select, Segmented } from 'antd';
import type { TextAreaRef } from 'antd/es/input/TextArea';
import type { AutomationInput } from '@/api';
import type { ProcessingStep } from '@/api/importPlans';
import { fieldFormula, formatRuleFormula, parseRuleFormula } from './ruleFormula';

type RulesStep = Extract<ProcessingStep, { type: 'rules' }>;
type FormulaDraft = { source: string; error?: string };
type FormulaDrafts = Record<string, FormulaDraft>;

/** 保留尚未解析成功的内容，切换节点后仍可继续编辑。 */
export function useRuleFormulaDrafts() {
  const [drafts, setDrafts] = useState<FormulaDrafts>({});
  const set = useCallback((id: string, draft: FormulaDraft) => {
    setDrafts((old) => ({ ...old, [id]: draft }));
  }, []);
  const remove = useCallback((id: string) => {
    setDrafts((old) => {
      if (!Object.hasOwn(old, id)) return old;
      const next = { ...old };
      delete next[id];
      return next;
    });
  }, []);
  const reset = useCallback(() => setDrafts({}), []);
  const prune = useCallback((keys: string[]) => {
    const allowed = new Set(keys);
    setDrafts((old) => {
      const entries = Object.entries(old).filter(([key]) => allowed.has(key));
      return entries.length === Object.keys(old).length ? old : Object.fromEntries(entries);
    });
  }, []);
  return useMemo(() => ({ drafts, set, remove, reset, prune }), [drafts, set, remove, reset, prune]);
}

export const RuleFormulaDraftContext = createContext<ReturnType<typeof useRuleFormulaDrafts> | null>(null);
const Scope = createContext('');
export function RuleFormulaScope({ scope, children }: { scope: string; children: ReactNode }) {
  return <Scope.Provider value={scope}>{children}</Scope.Provider>;
}
const draftKey = (scope: string, id: string) => scope ? `${scope}/${id}` : id;

export function formulaKeys(steps: ProcessingStep[], scope = ''): string[] {
  return steps.filter((step) => step.type === 'rules').map((step) => draftKey(scope, step.id));
}

export function automationFormulaKeys(draft: AutomationInput): string[] {
  return draft.steps.flatMap((step) => step.type === 'process_data' ? formulaKeys(step.config.operations, step.key)
    : step.type === 'import_records' ? formulaKeys(step.config.plan.steps, step.key) : []);
}

export function invalidFormulaCount(drafts: FormulaDrafts, keys: string[]): number {
  return keys.filter((key) => Object.hasOwn(drafts, key) && drafts[key]?.error).length;
}

/** 在配置面板内切换可视化和公式，两种形式共用同一份规则。 */
export function RuleFormulaEditor({ step, keys, variables, onChange, children }: {
  step: RulesStep; keys: string[]; variables: string[]; onChange: (next: RulesStep) => void;
  children: React.ReactNode;
}) {
  const shared = useContext(RuleFormulaDraftContext);
  const scope = useContext(Scope);
  const local = useRuleFormulaDrafts();
  const { drafts, set, remove } = shared ?? local;
  const key = draftKey(scope, step.id);
  const draft = Object.hasOwn(drafts, key) ? drafts[key] : undefined;
  const area = useRef<TextAreaRef>(null);
  const selection = useRef<{ start: number; end: number } | null>(null);
  const update = (source: string) => {
    const parsed = parseRuleFormula(source);
    set(key, { source, ...(parsed.error ? { error: parsed.error } : {}) });
    if (parsed.rules && parsed.fallback !== undefined) onChange({ ...step, rules: parsed.rules, fallback: parsed.fallback });
  };
  const remember = () => {
    const el = area.current?.resizableTextArea?.textArea;
    if (el) selection.current = { start: el.selectionStart, end: el.selectionEnd };
  };
  const insert = (text: string) => {
    const source = draft?.source ?? '';
    const { start, end } = selection.current ?? { start: source.length, end: source.length };
    update(source.slice(0, start) + text + source.slice(end));
    selection.current = { start: start + text.length, end: start + text.length };
    requestAnimationFrame(() => {
      const el = area.current?.resizableTextArea?.textArea;
      el?.focus();
      el?.setSelectionRange(start + text.length, start + text.length);
    });
  };
  const changeMode = (mode: string | number) => {
    if (mode === 'formula') {
      selection.current = null;
      const source = formatRuleFormula(step);
      const parsed = parseRuleFormula(source);
      set(key, { source, ...(parsed.error ? { error: parsed.error } : {}) });
    } else if (!draft?.error) remove(key);
  };
  return <>
    <div className="mt-rule-list-heading">
      <span>分类规则</span>
      <Segmented size="small" value={draft ? 'formula' : 'visual'} onChange={changeMode}
        options={[{ label: '可视化', value: 'visual', disabled: !!draft?.error }, { label: '公式', value: 'formula' }]} />
    </div>
    {draft ? <div className="mt-rule-formula-editor">
      <div className="text-xs text-text-3">按顺序匹配 IF 分支，最后一项为未命中时的分类。有效修改会自动同步。</div>
      <div className="mt-rule-formula-tools">
        <Select size="small" showSearch optionFilterProp="label" value={undefined} placeholder="插入字段"
          options={[...new Set(keys)].map((key) => ({ value: key, label: key }))}
          onChange={(key: string) => insert(fieldFormula(key))} />
        {variables.length > 0 && <Select size="small" showSearch optionFilterProp="label" value={undefined} placeholder="插入变量值"
          options={variables.map((key) => ({ value: key, label: key }))}
          onChange={(key: string) => insert(JSON.stringify(`{{vars.${key}}}`))} />}
        <Button size="small" type="text" disabled={!!draft.error}
          onClick={() => set(key, { source: formatRuleFormula(step) })}>整理格式</Button>
      </div>
      <Input.TextArea ref={area} className="mt-rule-formula-input" aria-label="规则公式" rows={11} value={draft.source}
        spellCheck={false} onFocus={remember} onClick={remember} onSelect={remember}
        onChange={(e) => { update(e.target.value); remember(); }} />
      {draft.error ? <Alert type="warning" showIcon title={draft.error}
        description="公式有效后才能保存。"
        action={<Button size="small" onClick={() => remove(key)}>恢复有效规则</Button>} />
        : <div className="mt-rule-formula-status">已同步 · {step.rules.length} 条分类规则</div>}
      <details className="mt-rule-formula-help">
        <summary>公式语法</summary>
        <div>IF(条件, "分类", "其他")，也可将后备值写成另一个 IF。使用 [字段名]、AND、OR、=、!=、&gt;、&lt;，以及 CONTAINS、NOT_CONTAINS、STARTS_WITH、REGEX、EMPTY、NOT_EMPTY。无后备分类写 NULL。字段名包含方括号时使用 FIELD("字段名")。</div>
      </details>
    </div> : children}
  </>;
}

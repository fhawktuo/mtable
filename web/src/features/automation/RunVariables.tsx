import { useState } from 'react';
import { Alert, Input, Modal } from 'antd';
import type { AutomationVariable } from '@/api';
import { errorMessage } from '@/api/client';

/** 变量初值：有默认值的先填上 */
export function initialVars(variables: AutomationVariable[]): Record<string, string> {
  return Object.fromEntries(variables.filter((v) => v.default).map((v) => [v.key.trim(), v.default!]));
}

/** 必填却没有值的变量名（空白算没填） */
export function missingRequired(variables: AutomationVariable[], value: Record<string, string>): string[] {
  return variables.filter((v) => v.required && !(value[v.key.trim()] ?? '').trim()).map((v) => v.key.trim());
}

export function cleanVars(value: Record<string, string>): Record<string, string> {
  return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, v.trim()]).filter(([, v]) => v));
}

/** 立即运行时填变量的表单：说明当标签，变量名占位；必填没填时标红 */
export function VariablesForm({ variables, value, onChange, showErrors = false }: {
  variables: AutomationVariable[]; value: Record<string, string>; onChange: (next: Record<string, string>) => void;
  showErrors?: boolean;
}) {
  const missing = showErrors ? missingRequired(variables, value) : [];
  return <div className="flex flex-col gap-2" data-run-variables>
    <div className="font-medium">填写变量</div>
    {variables.map((v) => {
      const key = v.key.trim();
      const label = v.description || key;
      return <label key={key} className="flex flex-col gap-1 text-sm" data-run-variable={key}>
        <span className="text-text-2">{label}{v.required ? <span className="text-danger"> *</span> : null}</span>
        <Input value={value[key] ?? ''} placeholder={v.description ? `${key}${v.required ? '（必填）' : ''}` : v.required ? '必填' : '可选'}
          status={missing.includes(key) ? 'error' : undefined} onChange={(e) => onChange({ ...value, [key]: e.target.value })} />
      </label>;
    })}
  </div>;
}

/** 手动触发器带变量时，点「立即运行」先弹这个表单 */
export function RunVarsModal({ variables, processing, onClose, onRun }: {
  variables: AutomationVariable[]; processing: boolean; onClose: () => void; onRun: (vars: Record<string, string>) => Promise<void>;
}) {
  const [value, setValue] = useState(() => initialVars(variables));
  const [error, setError] = useState('');
  const missing = missingRequired(variables, value);
  const run = async () => {
    if (missing.length) return;
    setError('');
    try { await onRun(cleanVars(value)); } catch (e) { setError(errorMessage(e)); }
  };
  return <Modal title="填写变量并运行" open onCancel={() => !processing && onClose()} onOk={() => void run()}
    okText="运行自动化" confirmLoading={processing} okButtonProps={{ disabled: missing.length > 0 }} destroyOnHidden>
    <div className="flex flex-col gap-3 pt-2">
      <VariablesForm variables={variables} value={value} onChange={setValue} showErrors />
      {missing.length > 0 && <Alert type="info" showIcon title={`还要填写：${missing.join('、')}`} />}
      {error && <Alert type="error" showIcon title={error} />}
    </div>
  </Modal>;
}

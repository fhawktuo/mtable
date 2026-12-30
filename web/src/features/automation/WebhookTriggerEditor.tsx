import { useEffect, useState, type ReactNode } from 'react';
import { Button, Checkbox, Input, InputNumber, Select } from 'antd';
import { DeleteOutlined, PlusOutlined } from '@ant-design/icons';
import type { HookField, Trigger } from '@/api';
import {
  DEFAULT_HOOK_RETENTION_DAYS, DEFAULT_HOOK_STRING_CHARS, HOOK_FIELD_TYPES, MAX_HOOK_FIELDS, MAX_HOOK_RETENTION_DAYS, MAX_HOOK_STRING_CHARS,
  cfg, webhookFields, type DraftIssue,
} from './automationModel';

function Label({ children, optional }: { children: ReactNode; optional?: boolean }) {
  return <div className="mt-config-label">{children}{optional ? <span className="font-normal text-text-3">（可选）</span> : null}</div>;
}

function Note({ children }: { children: ReactNode }) {
  return <div className="text-xs text-text-3">{children}</div>;
}

function parseSample(text: string): { value: Record<string, unknown> | null | undefined; error: string | null } {
  if (!text.trim()) return { value: null, error: null };
  try {
    const v: unknown = JSON.parse(text);
    if (!v || typeof v !== 'object' || Array.isArray(v)) return { value: undefined, error: '样例须是 JSON 对象，例如 {"eventId":"demo-1","amount":38.5}' };
    return { value: v as Record<string, unknown>, error: null };
  } catch {
    return { value: undefined, error: '不是合法的 JSON' };
  }
}

/**
 * 「收到 Webhook」触发器的配置（合同 API-M12 §2）：输入字段（名字 / 类型 / 必填 / 字符串长度上限，就地编辑）、
 * 去重保留天数、草稿样例（能解析成 JSON 对象才写回配置，映射错误由 validateDraft 指到样例字段）。
 */
export function WebhookTriggerEditor({ trigger, issue, onChange }: { trigger: Trigger; issue: DraftIssue | null; onChange: (next: Trigger) => void }) {
  const c = cfg(trigger);
  const fields = webhookFields(trigger);
  const at = (path: string) => (issue?.path === path ? issue.message : null);
  const set = (patch: Record<string, unknown>) => onChange({ ...trigger, config: { ...c, ...patch } } as unknown as Trigger);
  const patchField = (i: number, p: Partial<HookField>) => set({ fields: fields.map((f, j) => (j === i ? { ...f, ...p } : f)) });
  const retentionDays = typeof c.retentionDays === 'number' ? c.retentionDays : DEFAULT_HOOK_RETENTION_DAYS;

  const sampleKey = JSON.stringify(c.sample ?? null);
  const [sampleText, setSampleText] = useState(() => (c.sample ? JSON.stringify(c.sample, null, 2) : ''));
  const [sampleError, setSampleError] = useState<string | null>(null);
  useEffect(() => {
    // 配置变了（换触发器 / 导入 / 撤销）才回填文本；本地输入过程中不重排用户正在写的内容
    const parsed = parseSample(sampleText);
    if (parsed.error === null && JSON.stringify(parsed.value ?? null) !== sampleKey) {
      setSampleText(sampleKey === 'null' ? '' : JSON.stringify(JSON.parse(sampleKey), null, 2));
      setSampleError(null);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sampleKey, trigger.type]);
  const onSample = (text: string) => {
    setSampleText(text);
    const parsed = parseSample(text);
    setSampleError(parsed.error);
    if (parsed.value === undefined) return;
    const next: Record<string, unknown> = { ...c };
    if (parsed.value) next.sample = parsed.value; else delete next.sample;
    onChange({ ...trigger, config: next } as unknown as Trigger);
  };

  const fieldErrors = fields.flatMap((_, i) => ['name', 'type', 'maxLength'].map((k) => at(`trigger.config.fields[${i}].${k}`)).filter((m): m is string => !!m));
  const sampleErrors = fields.map((f) => at(`trigger.config.sample.${f.name}`)).filter((m): m is string => !!m);

  return (
    <>
      <Note>外部系统向这条自动化的入站端点 POST JSON，正文带事件号 eventId 和下面声明的字段；步骤里用 {'{{trigger.body.字段名}}'} 取值。发布后在头部「入站端点」生成地址与凭据。</Note>
      <div>
        <Label>输入字段</Label>
        <div className="flex flex-col gap-2" data-hook-fields>
          {fields.map((f, i) => (
            <div key={i} className="mt-hook-field grid grid-cols-[minmax(0,1fr)_6.5rem_auto_auto_auto] items-center gap-2" data-hook-field={i}>
              <Input value={f.name} placeholder="例如 amount" aria-label="字段名" status={at(`trigger.config.fields[${i}].name`) ? 'error' : undefined} onChange={(e) => patchField(i, { name: e.target.value })} />
              <Select value={f.type} options={[...HOOK_FIELD_TYPES]} aria-label="类型" status={at(`trigger.config.fields[${i}].type`) ? 'error' : undefined} onChange={(type) => patchField(i, { type, maxLength: type === 'string' ? f.maxLength : undefined })} />
              <Checkbox checked={!!f.required} onChange={(e) => patchField(i, { required: e.target.checked })}>必填</Checkbox>
              {f.type === 'string' ? (
                <InputNumber min={1} max={MAX_HOOK_STRING_CHARS} precision={0} className="!w-28" placeholder={`上限 ${DEFAULT_HOOK_STRING_CHARS}`} aria-label="长度上限"
                  status={at(`trigger.config.fields[${i}].maxLength`) ? 'error' : undefined} value={f.maxLength ?? null} onChange={(v) => patchField(i, { maxLength: typeof v === 'number' ? v : undefined })} />
              ) : <span className="w-28" />}
              <Button type="text" danger icon={<DeleteOutlined />} aria-label="删除字段" disabled={fields.length <= 1} onClick={() => set({ fields: fields.filter((_, j) => j !== i) })} />
            </div>
          ))}
          {at('trigger.config.fields') ? <div className="text-xs text-danger">{at('trigger.config.fields')}</div> : null}
          {fieldErrors.map((m) => <div key={m} className="text-xs text-danger">{m}</div>)}
          {fields.length < MAX_HOOK_FIELDS ? (
            <Button type="dashed" size="small" className="self-start" icon={<PlusOutlined />} data-add-hook-field onClick={() => set({ fields: [...fields, { name: '', type: 'string', required: false }] })}>添加字段</Button>
          ) : null}
        </div>
      </div>
      <div className="mt-automation-three grid grid-cols-1 gap-3">
        <div>
          <Label>去重保留天数</Label>
          <InputNumber min={1} max={MAX_HOOK_RETENTION_DAYS} precision={0} className="w-full" value={retentionDays} status={at('trigger.config.retentionDays') ? 'error' : undefined}
            onChange={(v) => set({ retentionDays: typeof v === 'number' ? v : DEFAULT_HOOK_RETENTION_DAYS })} />
          {at('trigger.config.retentionDays') ? <div className="mt-1 text-xs text-danger">{at('trigger.config.retentionDays')}</div> : null}
          <Note>同一事件号在这几天内重投只处理一次；要盖过发送端的重试窗口。</Note>
        </div>
        <div>
          <Label optional>草稿样例（JSON）</Label>
          <Input.TextArea rows={5} value={sampleText} status={sampleError ? 'error' : undefined} placeholder={'{"eventId":"demo-1","amount":38.5}'} onChange={(e) => onSample(e.target.value)} data-hook-sample />
          {sampleError ? <div className="mt-1 text-xs text-danger">{sampleError}</div> : null}
          {sampleErrors.map((m) => <div key={m} className="text-xs text-danger">样例：{m}</div>)}
          {at('trigger.config.sample') ? <div className="text-xs text-danger">{at('trigger.config.sample')}</div> : null}
          <Note>只用来校验步骤里的映射（必填、类型、长度），不参与运行；eventId 可省略。</Note>
        </div>
      </div>
    </>
  );
}

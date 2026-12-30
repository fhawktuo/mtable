import { useState } from 'react';
import { App, Button, Checkbox, Input, Modal, Select } from 'antd';
import { useAuthStore } from '@/store/auth';
import { roleAtLeast } from '@/features/members/membersModel';
import type { RecordItem, Field } from '@/api/types';
import { plansApi } from '@/api/importPlans';
import { http, errorMessage } from '@/api/client';
import { isModelInput } from '@/shared/fieldMeta';
import { useResource } from '@/app/useResource';

type Config = { modelId?: string; inputs: string[]; prompt: string };
type States = Record<string, { config: Config | null; stale: boolean }>;
const EMPTY: Config = { inputs: [], prompt: '' };

export function GenerateCell({ fields, record, disabled, onSaved }: {
  fields: Field[]; record: RecordItem; disabled: boolean; onSaved: (row: RecordItem) => void;
}) {
  const admin = useAuthStore((s) => roleAtLeast(s.me?.workspace?.role, 'admin'));
  const { message } = App.useApp();
  const options = fields.filter((field) => field.options?.format === 'ai').map((field) => ({ value: field.id, label: field.name }));
  const endpoint = '/records/' + record.id + '/generate';
  const preview = !!import.meta.env.MT_PREVIEW;
  const state = useResource(() => admin && !preview && options.length ? http.get<States>(endpoint) : Promise.resolve({} as States),
    [admin, preview, endpoint, record.version, options.map((option) => option.value)]);
  const [open, show] = useState(false);
  const [fieldId, setTarget] = useState<string>();
  const [config, setConfig] = useState<Config>(EMPTY);
  const [remember, setRemember] = useState(false);
  const [models, list] = useState<{ label: string; value: string }[]>([]);
  const [busy, wait] = useState(false);
  const modelFields = fields.filter(isModelInput);

  const choose = (id: string) => {
    setTarget(id);
    const saved = state.data?.[id]?.config;
    setConfig(saved ? { ...saved, inputs: saved.inputs.filter((input) => modelFields.some((field) => field.id === input)) } : EMPTY);
    setRemember(!!saved);
  };

  if (!admin) return null;
  if (preview) return <span className="text-text-3 text-xs">生成内容需要连接真实模型</span>;
  const stale = options.filter((option) => state.data?.[option.value]?.stale);
  async function generate() {
    wait(true);
    try {
      const saved = await http.post<RecordItem>(endpoint, { ...config, fieldId, remember, expectedVersion: record.version });
      onSaved(saved);
      show(false);
    } catch (error) { message.error(errorMessage(error)); }
    finally { wait(false); }
  }

  return <>
    <Button size="small" disabled={disabled} onClick={async () => {
      try {
        list((await plansApi.models()).items.map((model) => ({ value: model.id, label: model.name })));
        if (options[0]) choose(options.find((option) => option.value === fieldId)?.value ?? options[0].value);
        show(true);
      } catch (error) { message.error(errorMessage(error)); }
    }}>AI 生成</Button>
    {stale.length > 0 && <span className="ml-2 text-xs text-warning" role="status">
      {stale.map((option) => option.label).join('、')} · 需重新生成
    </span>}
    <Modal title="生成并写入当前记录" open={open} onCancel={() => show(false)} confirmLoading={busy}
      okText="发送并生成" okButtonProps={{ disabled: !fieldId || !models.some((model) => model.value === config.modelId) ||
        !config.prompt.trim() || !config.inputs.length || disabled }} onOk={generate}>
      <div className="flex flex-col gap-3">
        <Select aria-label="结果字段" value={fieldId} options={options} onChange={choose} placeholder="结果字段" />
        <Select aria-label="模型连接" value={config.modelId} options={models}
          onChange={(modelId) => setConfig({ ...config, modelId })} placeholder="模型连接" />
        <Select mode="multiple" maxCount={16} aria-label="允许发送的输入字段" value={config.inputs}
          options={modelFields.map((field) => ({ value: field.id, label: field.name }))}
          onChange={(inputs) => setConfig({ ...config, inputs })} placeholder="允许发送的输入字段" />
        <Input.TextArea aria-label="提示词" rows={4} value={config.prompt} placeholder="提示词"
          onChange={(event) => setConfig({ ...config, prompt: event.target.value })} />
        <Checkbox checked={remember} onChange={(event) => setRemember(event.target.checked)}>生成成功后记住此字段的配置</Checkbox>
        <p>所选字段的名称、内容和提示词会发给模型提供方。生成结果会覆盖当前结果字段。</p>
      </div>
    </Modal>
  </>;
}

import { useState } from 'react';
import { Alert, App, Button, Drawer, Input, List, Space } from 'antd';
import { ApiOutlined, EditOutlined, PlusOutlined } from '@ant-design/icons';
import { plansApi, type ModelConnection, type ModelInput } from '@/api/importPlans';
import { errorMessage } from '@/api/client';
import { useResource } from '@/app/useResource';
import { useAuthStore } from '@/store/auth';
import { roleAtLeast } from '@/features/members/membersModel';

const blank = (): ModelInput => ({ name: '', endpoint: '', model: '', apiKey: '' });

export function ModelConnectionsDrawer({ open, onClose, onChanged }: {
  open: boolean; onClose: () => void; onChanged: () => void;
}) {
  const { message } = App.useApp();
  const role = useAuthStore((s) => s.me?.workspace?.role);
  const admin = roleAtLeast(role, 'admin');
  const res = useResource(() => open ? plansApi.models() : Promise.resolve({ items: [] }), [open]);
  const [editing, setEditing] = useState<string | null>(null);
  const [form, setForm] = useState<ModelInput>(blank);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const edit = (model?: ModelConnection) => {
    setEditing(model?.id ?? 'new');
    setForm(model ? { name: model.name, endpoint: model.endpoint, model: model.model, apiKey: '' } : blank());
    setError('');
  };
  const save = async () => {
    setBusy(true); setError('');
    try {
      const input = { ...form };
      if (editing !== 'new' && !input.apiKey) delete input.apiKey;
      await plansApi.saveModel(input, editing === 'new' ? undefined : editing ?? undefined);
      setEditing(null); setForm(blank()); await res.reload(); onChanged(); message.success('模型连接已保存');
    } catch (e) { setError(errorMessage(e)); } finally { setBusy(false); }
  };
  return (
    <Drawer title={<span className="flex items-center gap-2"><ApiOutlined /> 模型连接</span>} open={open} onClose={() => { setEditing(null); setForm(blank()); setError(''); onClose(); }} size="large" destroyOnHidden>
      <div className="flex flex-col gap-4">
        <Alert type="info" showIcon title="支持 OpenAI 兼容接口" description="模型只接收分类步骤中选定的字段。密钥由服务端加密保存，编辑时留空会保留原密钥。管理员需配置 MT_MODEL_SECRET_KEY。内网模型还需启用 MT_MODEL_ALLOW_PRIVATE。" />
        {res.error && <Alert type="error" showIcon title={res.error} />}
        {editing ? (
          <div className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-3">
            <div className="font-semibold text-text">{editing === 'new' ? '新建连接' : '编辑连接'}</div>
            <label className="flex flex-col gap-1 text-sm text-text-2">连接名称<Input value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} placeholder="例如 财务分类模型" /></label>
            <label className="flex flex-col gap-1 text-sm text-text-2">服务地址<Input value={form.endpoint} onChange={(e) => setForm({ ...form, endpoint: e.target.value })} placeholder="https://api.example.com/v1" /></label>
            <label className="flex flex-col gap-1 text-sm text-text-2">模型名称<Input value={form.model} onChange={(e) => setForm({ ...form, model: e.target.value })} placeholder="填写服务提供的模型 ID" /></label>
            <label className="flex flex-col gap-1 text-sm text-text-2">API 密钥<Input.Password autoComplete="new-password" value={form.apiKey} onChange={(e) => setForm({ ...form, apiKey: e.target.value })} placeholder={editing === 'new' ? '本地服务无需密钥时可留空' : '留空保留现有密钥'} /></label>
            {error && <Alert type="error" showIcon title={error} />}
            <Space><Button type="primary" loading={busy} disabled={!form.name.trim() || !form.endpoint.trim() || !form.model.trim()} onClick={() => void save()}>保存连接</Button><Button onClick={() => { setEditing(null); setForm(blank()); }}>取消</Button></Space>
          </div>
        ) : (
          <>
            {admin && <Button type="primary" icon={<PlusOutlined />} onClick={() => edit()}>新建模型连接</Button>}
            <List loading={res.loading} locale={{ emptyText: admin ? '还没有模型连接' : '请联系管理员配置模型连接' }} dataSource={res.data?.items ?? []}
              renderItem={(m) => <List.Item actions={admin ? [<Button key="edit" type="text" icon={<EditOutlined />} onClick={() => edit(m)}>编辑</Button>] : []}>
                <List.Item.Meta title={m.name} description={`${m.model} · ${m.endpoint}`} />
              </List.Item>} />
          </>
        )}
      </div>
    </Drawer>
  );
}

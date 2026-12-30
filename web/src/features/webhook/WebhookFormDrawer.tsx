import { useEffect, useRef, useState } from 'react';
import { Alert, App, Button, Checkbox, Drawer, Input, InputNumber, Segmented, Select, Switch } from 'antd';
import { ApiError, errorMessage } from '@/api/client';
import type { Table } from '@/api/types';
import { createWebhook, updateWebhook, type Webhook, type WebhookOp } from '@/api/webhooks';
import {
  MAX_RETRIES, METHODS, OP_LABELS, OP_ORDER, TEMPLATE_HELP, createInput, draftFromWebhook, emptyDraft, patchInput, scanTemplate, unknownPlaceholders,
  validateDraft, type DraftIssue, type WebhookDraft,
} from './webhookModel';

const SERVER_FIELD: Record<string, keyof WebhookDraft | null> = {
  name: 'name', ops: 'ops', fieldIds: 'fieldIds', url: 'url', method: 'method', headers: 'headersText', bodyTemplate: 'bodyTemplate', secret: 'secret',
  retries: 'retries', active: 'active',
};

/** 服务端 details.field（如 ops[1]、headers.authorization）对应到哪个输入 */
function serverIssue(err: unknown): DraftIssue | null {
  if (!ApiError.is(err) || typeof err.details !== 'object' || err.details === null) return null;
  const field = (err.details as { field?: unknown }).field;
  if (typeof field !== 'string') return null;
  const key = SERVER_FIELD[field.split(/[.[]/)[0] ?? ''];
  return key ? { field: key, message: err.message } : null;
}

/** 新建 / 编辑 Webhook（二级抽屉）。字段白名单与模板清空 = 传 null；密钥留空 = 不变 */
export function WebhookFormDrawer({ table, webhook, open, onClose, onSaved }: {
  table: Table | null;
  webhook: Webhook | null;
  open: boolean;
  onClose: () => void;
  onSaved: () => Promise<void>;
}) {
  const { message } = App.useApp();
  const editing = webhook !== null;
  const [draft, setDraft] = useState<WebhookDraft>(emptyDraft);
  const [saving, setSaving] = useState(false);
  const savingRef = useRef(false);
  const [issue, setIssue] = useState<DraftIssue | null>(null);
  const [touched, setTouched] = useState(false);
  const taRef = useRef<HTMLTextAreaElement | null>(null);

  useEffect(() => {
    if (open) {
      setDraft(webhook ? draftFromWebhook(webhook) : emptyDraft());
      setIssue(null);
      setTouched(false);
    }
  }, [open, webhook]);

  const set = <K extends keyof WebhookDraft>(key: K, value: WebhookDraft[K]) => setDraft((d) => ({ ...d, [key]: value }));

  const scan = scanTemplate(draft.bodyTemplate);
  const unknown = unknownPlaceholders(scan.names, table?.fields.map((f) => f.id) ?? []);
  const shown: DraftIssue | null = issue ?? (touched ? validateDraft(draft) : null);
  const issueOf = (key: keyof WebhookDraft) => (shown?.field === key ? shown.message : null);

  const save = async () => {
    if (savingRef.current) return;
    setTouched(true);
    const problem = validateDraft(draft);
    if (problem) {
      setIssue(problem);
      return;
    }
    setIssue(null);
    savingRef.current = true;
    setSaving(true);
    try {
      if (webhook) await updateWebhook(webhook.id, patchInput(draft, webhook));
      else if (table) await createWebhook(table.id, createInput(draft));
      await onSaved();
      message.success(editing ? 'Webhook 已更新' : 'Webhook 已创建');
      onClose();
    } catch (err) {
      const mapped = serverIssue(err);
      if (mapped) setIssue(mapped);
      message.error(`保存失败：${errorMessage(err)}`);
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  };

  /** 把 {{字段id}} 插到光标处 */
  const insertPlaceholder = (name: string) => {
    const token = `{{${name}}}`;
    const el = taRef.current;
    const text = draft.bodyTemplate;
    if (!el) {
      set('bodyTemplate', text + token);
      return;
    }
    const start = el.selectionStart ?? text.length;
    const end = el.selectionEnd ?? start;
    set('bodyTemplate', text.slice(0, start) + token + text.slice(end));
    requestAnimationFrame(() => {
      el.focus();
      const pos = start + token.length;
      el.setSelectionRange(pos, pos);
    });
  };

  const fieldOptions = (table?.fields ?? []).map((f) => ({ value: f.id, label: f.name }));

  return (
    <Drawer
      open={open}
      onClose={() => !saving && onClose()}
      size={560}
      placement="right"
      destroyOnHidden
      title={editing ? `编辑 Webhook：${webhook.name}` : '新建 Webhook'}
      styles={{ body: { padding: 16, display: 'flex', flexDirection: 'column' } }}
    >
      <div inert={saving} className="flex flex-col gap-5 flex-1 min-h-0 overflow-auto pr-1">
        <div>
          <div className="text-xs text-text-3 mb-1.5">名称</div>
          <Input
            value={draft.name}
            maxLength={100}
            placeholder="例如：订单通知到群机器人"
            status={issueOf('name') ? 'error' : undefined}
            onChange={(e) => set('name', e.target.value)}
            onPressEnter={() => void save()}
          />
          {issueOf('name') && <div className="mt-1 text-xs text-danger">{issueOf('name')}</div>}
        </div>

        <div>
          <div className="text-xs text-text-3 mb-1.5">什么时候发</div>
          <Checkbox.Group
            value={draft.ops}
            options={OP_ORDER.map((op) => ({ value: op, label: OP_LABELS[op] }))}
            onChange={(vals) => set('ops', vals as WebhookOp[])}
          />
          {issueOf('ops') && <div className="mt-1 text-xs text-danger">{issueOf('ops')}</div>}
        </div>

        <div>
          <div className="text-xs text-text-3 mb-1.5">只有这些字段变了才发（可选）</div>
          <Select
            mode="multiple"
            allowClear
            style={{ width: '100%' }}
            value={draft.fieldIds}
            options={fieldOptions}
            placeholder="不选 = 任何字段变化都发"
            onChange={(vals) => set('fieldIds', vals as string[])}
          />
        </div>

        <div>
          <div className="text-xs text-text-3 mb-1.5">请求地址</div>
          <Input
            value={draft.url}
            maxLength={2048}
            placeholder="https://example.com/webhook"
            status={issueOf('url') ? 'error' : undefined}
            onChange={(e) => set('url', e.target.value)}
          />
          <div className={`mt-1 text-xs ${issueOf('url') ? 'text-danger' : 'text-text-4'}`}>
            {issueOf('url') ?? '只支持 http / https；内网和本机地址默认会被拒绝。'}
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-4" data-webhook-options>
          <div>
            <div className="text-xs text-text-3 mb-1.5">方法</div>
            <Segmented value={draft.method} options={METHODS} onChange={(v) => set('method', v as WebhookDraft['method'])} />
          </div>
          <div>
            <div className="text-xs text-text-3 mb-1.5">失败后再试</div>
            <InputNumber min={0} max={MAX_RETRIES} precision={0} value={draft.retries} onChange={(v) => set('retries', typeof v === 'number' ? v : null)} style={{ width: 90 }} />
          </div>
          <div>
            <div className="text-xs text-text-3 mb-1.5">启用</div>
            <Switch checked={draft.active} onChange={(v) => set('active', v)} aria-label="启用" />
          </div>
        </div>

        <div>
          <div className="text-xs text-text-3 mb-1.5">Header（一行一个「名称: 值」）</div>
          <Input.TextArea
            value={draft.headersText}
            rows={3}
            placeholder={'Authorization: Bearer xxx\nX-Tenant: home'}
            status={issueOf('headersText') ? 'error' : undefined}
            onChange={(e) => set('headersText', e.target.value)}
          />
          {issueOf('headersText') && <div className="mt-1 text-xs text-danger">{issueOf('headersText')}</div>}
        </div>

        <div>
          <div className="text-xs text-text-3 mb-1.5">请求体模板（可选）</div>
          <Input.TextArea
            value={draft.bodyTemplate}
            rows={6}
            placeholder={'例：{\"text\": \"{{标题}} 变成了 {{状态}}\"}'}
            status={issueOf('bodyTemplate') ? 'error' : undefined}
            onChange={(e) => set('bodyTemplate', e.target.value)}
            onFocus={(e) => { taRef.current = e.currentTarget; }}
            onClick={(e) => { taRef.current = e.currentTarget; }}
          />
          <div className="mt-1 text-xs text-text-4">{TEMPLATE_HELP}</div>
          {table && (
            <div className="mt-2 flex flex-wrap gap-1">
              {table.fields.map((f) => (
                <button
                  key={f.id}
                  type="button"
                  className="max-w-full break-all px-1.5 py-0.5 rounded bg-panel-3 text-xs text-text-2 hover:bg-primary-weak hover:text-primary cursor-pointer"
                  title={`插入 {{${f.name}}}`}
                  onClick={() => insertPlaceholder(f.id)}
                >
                  {f.name}
                </button>
              ))}
            </div>
          )}
          {scan.error && <div className="mt-1 text-xs text-danger">{scan.error}</div>}
          {!scan.error && unknown.length > 0 && (
            <div className="mt-1 text-xs text-warning">
              这些占位符不是这张表的字段，发送时会变成空串：{unknown.map((n) => `{{${n}}}`).join('、')}
            </div>
          )}
        </div>

        <div>
          <div className="text-xs text-text-3 mb-1.5">签名密钥（可选）</div>
          <Input.Password
            value={draft.secret}
            maxLength={256}
            autoComplete="new-password"
            disabled={draft.clearSecret}
            placeholder={editing ? (webhook.hasSecret ? '已设置，留空保持不变' : '可选') : '可选'}
            status={issueOf('secret') ? 'error' : undefined}
            onChange={(e) => set('secret', e.target.value)}
          />
          <div className="mt-1 text-xs text-text-4">
            设了就用它对「时间戳.请求体」做 HMAC-SHA256，放在 X-Mt-Signature 头里。
            {editing && webhook.hasSecret && !draft.clearSecret && (
              <Button size="small" type="link" className="px-1" onClick={() => set('clearSecret', true)}>清除密钥</Button>
            )}
            {draft.clearSecret && (
              <span className="text-danger">
                保存后清除
                <Button size="small" type="link" className="px-1" onClick={() => set('clearSecret', false)}>撤销</Button>
              </span>
            )}
          </div>
        </div>

        <Alert type="info" showIcon title="怎么验证" description={<>保存后点「发送测试」，会按这条配置真发一次（事件为 test），结果在「日志」里看请求与响应。</>} />
      </div>

      <div className="flex items-center justify-end gap-2 pt-3 mt-3 border-t border-border">
        <Button onClick={onClose} disabled={saving}>取消</Button>
        <Button type="primary" loading={saving} onClick={() => void save()}>{editing ? '保存' : '创建 Webhook'}</Button>
      </div>
    </Drawer>
  );
}

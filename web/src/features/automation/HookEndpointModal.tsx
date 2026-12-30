import { useEffect, useState } from 'react';
import { CopyOutlined, PlusOutlined, ReloadOutlined, StopOutlined } from '@ant-design/icons';
import { Alert, App, Button, Input, Modal, Popconfirm, Segmented, Space, Tag } from 'antd';
import dayjs from 'dayjs';
import type { Automation, HookEndpointCreated, HookEndpointInfo, HookEndpointRotated, HookMode } from '@/api';
import { ApiError, errorMessage } from '@/api/client';
import { createHookEndpoint, disableHookEndpoint, getHookEndpoint, hookDeliveryUrl, rotateHookEndpoint } from '@/api/hookEndpoints';

const MODES = [
  { value: 'bearer', label: 'Bearer 令牌' },
  { value: 'signature', label: 'HMAC 签名' },
] as const satisfies readonly { value: HookMode; label: string }[];

const MODE_HINT: Record<HookMode, string> = {
  bearer: '最简单：请求头 Authorization: Bearer mthk_…。令牌泄露就能投递，适合内网或可信的转发端。',
  signature: '请求头 X-Mt-Timestamp / X-Mt-Event-Id / X-Mt-Signature：签名 = HMAC-SHA256(密钥, 时间戳⏎事件号⏎原始正文)，时间戳与服务器相差不能超过 5 分钟。密钥不出现在请求里。',
};

/** 给发送方看的最小示例（合同 API-M12 §4） */
export function hookSnippet(mode: HookMode, url: string, fields: HookEndpointInfo['fields']): string {
  const sample: Record<string, unknown> = { eventId: 'evt-20261224-001' };
  for (const f of fields) sample[f.name] = f.type === 'number' ? 38.5 : f.type === 'boolean' ? true : f.name === 'date' ? '2026-12-01' : '交通';
  const body = JSON.stringify(sample);
  if (mode === 'bearer') {
    return [
      `curl -X POST '${url}' \\`,
      `  -H 'Authorization: Bearer mthk_…' \\`,
      `  -H 'Content-Type: application/json' \\`,
      `  -d '${body}'`,
    ].join('\n');
  }
  return [
    '# 签名输入 = 时间戳 + "\\n" + 事件号 + "\\n" + 原始正文（发送的字节，一字不差）',
    `input   = "${Math.floor(Date.now() / 1000)}" + "\\n" + "evt-20261224-001" + "\\n" + '${body}'`,
    'X-Mt-Timestamp: <Unix 秒>      X-Mt-Event-Id: evt-20261224-001',
    'X-Mt-Signature: sha256=<hex(HMAC_SHA256(密钥, input))>',
  ].join('\n');
}

function FieldTags({ fields }: { fields: HookEndpointInfo['fields'] }) {
  return <>{fields.map((f) => <Tag key={f.name} className="m-0">{f.name} · {f.type}{f.required ? ' · 必填' : ''}{f.maxLength ? ` · ≤${f.maxLength}` : ''}</Tag>)}</>;
}

/**
 * 入站端点管理（合同 API-M12 §3）：没有端点 → 选模式生成；有端点 → 地址 / 模式 / 版本、轮换与停用（都带确认）。
 * 凭据只在生成 / 轮换后的那一次展示里出现，之后接口不再返回。
 */
export function HookEndpointModal({ automation, open, onClose }: { automation: Automation; open: boolean; onClose: () => void }) {
  const { message } = App.useApp();
  const [ep, setEp] = useState<HookEndpointInfo | null>(null);
  const [loading, setLoading] = useState(false);
  const [mode, setMode] = useState<HookMode>('bearer');
  const [busy, setBusy] = useState(false);
  /** 刚生成 / 轮换出来的凭据：只显示这一次 */
  const [fresh, setFresh] = useState<{ credential: string; mode: HookMode; version: number } | null>(null);

  const published = !!automation.publishedAt;
  const isWebhook = automation.trigger.type === 'webhook_received';

  const refresh = async () => {
    setLoading(true);
    try {
      setEp(await getHookEndpoint(automation.id));
    } catch (err) {
      if (ApiError.is(err) && err.status === 404) setEp(null);
      else message.error(`读取入站端点失败：${errorMessage(err)}`);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (!open) return;
    setFresh(null);
    setMode('bearer');
    if (published && isWebhook) void refresh();
    // 只在打开时读一次；之后的生成 / 轮换 / 停用由本组件自己维护
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, automation.id]);

  const origin = window.location.origin;
  const url = ep ? hookDeliveryUrl(origin, ep.path) : null;

  const copy = async (text: string, what: string) => {
    try {
      await navigator.clipboard.writeText(text);
      message.success(`${what}已复制`);
    } catch {
      message.info('浏览器不允许自动复制，请手动选中复制');
    }
  };

  const show = (res: HookEndpointCreated | HookEndpointRotated, m: HookMode) => {
    setFresh({ credential: res.credential, mode: m, version: res.version });
    if ('path' in res) setEp(res);
    else setEp((old) => (old ? { ...old, version: res.version, rotatedAt: new Date().toISOString() } : old));
  };

  const create = async () => {
    setBusy(true);
    try {
      show(await createHookEndpoint(automation.id, mode), mode);
      message.success('入站端点已生成');
    } catch (err) {
      message.error(`生成失败：${errorMessage(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const rotate = async () => {
    setBusy(true);
    try {
      const res = await rotateHookEndpoint(automation.id);
      show(res, ep!.mode);
      message.success('已轮换，旧凭据立即失效');
    } catch (err) {
      message.error(`轮换失败：${errorMessage(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const disable = async () => {
    setBusy(true);
    try {
      await disableHookEndpoint(automation.id);
      setFresh(null);
      setEp((old) => (old ? { ...old, status: 'disabled', disabledAt: new Date().toISOString() } : old));
      message.success('已停用：外部投递会收到 401，重新生成可再启用');
    } catch (err) {
      message.error(`停用失败：${errorMessage(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const modePicker = (value: HookMode, onChange: (m: HookMode) => void) => (
    <div className="flex flex-col gap-1">
      <Segmented<HookMode> value={value} options={[...MODES]} onChange={onChange} disabled={busy} data-hook-mode />
      <div className="text-xs text-text-3">{MODE_HINT[value]}</div>
    </div>
  );

  return (
    <Modal open={open} title={<>入站端点 · {automation.name}</>} footer={null} onCancel={onClose} width={680} destroyOnHidden data-hook-endpoint-modal>
      {!isWebhook ? (
        <Alert type="info" showIcon message="只有「收到 Webhook」触发器的自动化才有入站端点。" />
      ) : !published ? (
        <Alert type="info" showIcon message="先发布自动化，再生成入站端点。" description="端点的输入字段取自发布版的触发器；之后再发布，字段快照会跟着更新，凭据不变。" />
      ) : fresh && url ? (
        <div className="flex flex-col gap-3" data-hook-fresh>
          <div className="rounded-lg bg-primary-weak text-primary px-3 py-2 text-sm">
            {fresh.mode === 'bearer' ? '令牌' : '签名密钥'}已生成，<b>只显示这一次</b>；关掉后只能轮换得到新的。
          </div>
          <div>
            <div className="text-sm text-text-2 mb-1">投递地址</div>
            <Space.Compact className="w-full"><Input readOnly value={url} data-hook-url /><Button icon={<CopyOutlined />} onClick={() => void copy(url, '地址')} data-hook-copy-url>复制</Button></Space.Compact>
          </div>
          <div>
            <div className="text-sm text-text-2 mb-1">{fresh.mode === 'bearer' ? '令牌（放在 Authorization: Bearer 后）' : '签名密钥'}</div>
            <Space.Compact className="w-full"><Input readOnly value={fresh.credential} data-hook-credential /><Button icon={<CopyOutlined />} onClick={() => void copy(fresh.credential, '凭据')} data-hook-copy-credential>复制</Button></Space.Compact>
          </div>
          <div className="rounded-md bg-panel-2 p-3 text-xs font-mono whitespace-pre-wrap break-all" data-hook-snippet>{hookSnippet(fresh.mode, url, ep!.fields)}</div>
          <div className="flex justify-end">
            <Button type="primary" onClick={() => setFresh(null)} data-hook-fresh-done>我已保存，完成</Button>
          </div>
        </div>
      ) : ep && url ? (
        <div className="flex flex-col gap-3" data-hook-endpoint-info>
          {ep.status === 'disabled' ? <Alert type="warning" showIcon message="端点已停用：外部投递会收到 401，凭据已作废。" /> : null}
          {ep.status === 'enabled' && !automation.active ? <Alert type="warning" showIcon message="自动化已停用：端点仍在线，但投递会被拒绝（403 HOOK_CLOSED），直到重新启用。" /> : null}
          <div>
            <div className="text-sm text-text-2 mb-1">投递地址</div>
            <Space.Compact className="w-full"><Input readOnly value={url} data-hook-url /><Button icon={<CopyOutlined />} onClick={() => void copy(url, '地址')} data-hook-copy-url>复制</Button></Space.Compact>
          </div>
          <div className="flex flex-wrap items-center gap-2 text-sm">
            <span className="font-medium">{ep.mode === 'bearer' ? 'Bearer 令牌' : 'HMAC 签名'}</span>
            <Tag className="m-0">版本 {ep.version}</Tag>
            <Tag className="m-0" color={ep.status === 'enabled' ? 'success' : 'default'}>{ep.status === 'enabled' ? '启用中' : '已停用'}</Tag>
            <Tag className="m-0">去重保留 {ep.retentionDays} 天</Tag>
          </div>
          <div className="text-xs text-text-2">入站字段：<FieldTags fields={ep.fields} /></div>
          <div className="text-xs text-text-3">
            {ep.createdBy.name ?? '已移出的成员'} 创建于 {dayjs(ep.createdAt).format('YYYY-MM-DD HH:mm')}
            {ep.rotatedAt ? ` · 最近轮换 ${dayjs(ep.rotatedAt).format('YYYY-MM-DD HH:mm')}` : ''}
            {ep.disabledAt ? ` · 停用于 ${dayjs(ep.disabledAt).format('YYYY-MM-DD HH:mm')}` : ''}
          </div>
          <div className="rounded-md bg-panel-2 p-3 text-xs font-mono whitespace-pre-wrap break-all" data-hook-snippet>{hookSnippet(ep.mode, url, ep.fields)}</div>
          {ep.status === 'enabled' ? (
            <div className="flex gap-2 justify-end">
              <Popconfirm title="轮换凭据？" description="会生成新凭据；旧凭据立即失效，还在用旧凭据的发送方会收到 401。" okText="轮换" cancelText="取消" onConfirm={() => void rotate()}>
                <Button icon={<ReloadOutlined />} loading={busy} data-hook-rotate>轮换凭据</Button>
              </Popconfirm>
              <Popconfirm title="停用这个端点？" description="外部投递立即被拒绝（401），凭据作废；需要时重新生成即可再启用。已受理的运行照常执行。" okText="停用" cancelText="取消" okButtonProps={{ danger: true }} onConfirm={() => void disable()}>
                <Button danger icon={<StopOutlined />} loading={busy} data-hook-disable>停用</Button>
              </Popconfirm>
            </div>
          ) : (
            <div className="flex flex-col gap-2 rounded-md border border-border p-3" data-hook-regenerate>
              {modePicker(mode, setMode)}
              <div className="flex justify-end">
                <Button type="primary" icon={<PlusOutlined />} loading={busy} onClick={() => void create()} data-hook-create>重新生成并启用</Button>
              </div>
            </div>
          )}
        </div>
      ) : loading ? (
        <div className="text-sm text-text-3">读取中…</div>
      ) : (
        <div className="flex flex-col gap-3" data-hook-endpoint-create>
          <Alert type="info" showIcon message="还没有入站端点。" description="生成后拿到地址与凭据（只显示一次）。发送方 POST JSON，正文带 eventId 和声明的字段；每个事件只处理一次。" />
          {modePicker(mode, setMode)}
          <div className="flex justify-end">
            <Button type="primary" icon={<PlusOutlined />} loading={busy} onClick={() => void create()} data-hook-create>生成端点</Button>
          </div>
        </div>
      )}
    </Modal>
  );
}

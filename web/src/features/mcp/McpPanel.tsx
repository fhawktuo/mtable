import { useCallback, useEffect, useRef, useState } from 'react';
import { Alert, App, Button, Input, Modal, Popconfirm, Select, Tag } from 'antd';
import { CopyOutlined, DeleteOutlined, HistoryOutlined, KeyOutlined, PlusOutlined, ReloadOutlined, SearchOutlined } from '@ant-design/icons';
import { errorMessage } from '@/api/client';
import { LoadError, Loading } from '@/components/LoadState';
import { createMcpKey, listMcpKeyCalls, listMcpKeys, revokeMcpKey, type McpKey, type McpKeyCall } from '@/api/mcp';
import { useAuthStore } from '@/store/auth';
import { roleAtLeast } from '@/features/members/membersModel';
import { relativeTime } from '@/features/notification/notificationModel';
import { expiryLabel } from '@/features/auth/authModel';
import { latency } from '@/features/llmCalls/llmCallsModel';
import { DEFAULT_MCP_KEY_LIFE_DAYS, KEY_STATE_LABEL, MCP_KEY_LIFE_DAYS, MAX_MCP_KEYS, callOutcome, canCreateMore, canRevoke, keyState, liveCount, mcpConfigSnippet, mcpKeyExpiry, scopeText, type KeyState } from './mcpModel';
import { cn } from '@/shared/cn';

/**
 * 数据空间设置 →「MCP」（合同 API-M6 §3.1）：给外部智能体用的 key。
 * 一个 key 只能读写这一个数据空间；明文只在建完那一次显示。
 */
export function McpPanel({ baseId }: { baseId: string }) {
  const { message } = App.useApp();
  const me = useAuthStore((st) => st.me);
  const [keys, setKeys] = useState<McpKey[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [created, setCreated] = useState<McpKey | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState('');
  const [state, setState] = useState<KeyState>();
  const [loading, setLoading] = useState(false);
  const request = useRef(0);
  const canManage = roleAtLeast(me?.workspace?.role, 'editor');

  const load = useCallback(async () => {
    if (!canManage) return;
    const seq = ++request.current;
    setLoading(true);
    try {
      const result = await listMcpKeys(baseId);
      if (seq === request.current) { setKeys(result.items); setError(null); }
    } catch (err) {
      if (seq === request.current) setError(errorMessage(err));
    } finally {
      if (seq === request.current) setLoading(false);
    }
  }, [baseId, canManage]);

  useEffect(() => {
    void load();
    return () => { request.current += 1; };
  }, [load]);

  const copyToken = async () => {
    if (!created?.token) return;
    try {
      await navigator.clipboard.writeText(created.token);
      message.success('已复制');
    } catch {
      message.error('复制失败，请选中密钥手动复制');
    }
  };

  const revoke = async (key: McpKey) => {
    setBusyId(key.id);
    try {
      await revokeMcpKey(key.id);
      if (created?.id === key.id) setCreated(null);
      message.success('密钥已撤销，使用它的智能体将立即失去访问权限');
      await load();
    } catch (err) {
      message.error(`撤销失败：${errorMessage(err)}`);
    } finally {
      setBusyId(null);
    }
  };

  if (!canManage) return <div className="text-sm text-text-3">只有编辑者以上能管理 MCP 密钥。</div>;
  if (error) return <LoadError message={error} onRetry={() => void load()} />;
  if (!keys) return <Loading />;

  const full = !canCreateMore(keys);
  const filtered = Boolean(search.trim() || state);
  const visible = keys.filter((key) => (!state || keyState(key) === state) && key.name.toLocaleLowerCase().includes(search.trim().toLocaleLowerCase()));
  return (
    <div className="flex flex-col gap-4" data-mcp-panel>
      {created?.token && (
        <Alert
          type="success"
          showIcon
          message="密钥已创建，明文只显示这一次"
          description={
            <div className="flex flex-col gap-2">
              <div className="flex items-center gap-2">
                <code className="font-mono text-xs break-all select-all" data-mcp-token>
                  {created.token}
                </code>
                <Button
                  size="small"
                  icon={<CopyOutlined />}
                  aria-label="复制密钥"
                  onClick={() => void copyToken()}
                >复制</Button>
                <Button size="small" type="text" onClick={() => setCreated(null)}>已保存，收起</Button>
              </div>
              <div className="text-xs text-text-3">粘到 Claude Desktop / Cursor 的配置里就能用：</div>
              <pre className="rounded-md bg-panel-2 border border-border p-2 text-xs overflow-auto" data-mcp-snippet>
                {mcpConfigSnippet(created.token)}
              </pre>
            </div>
          }
        />
      )}

      <div className="flex flex-wrap items-center gap-2">
        <Input prefix={<SearchOutlined />} allowClear placeholder="搜索密钥名称" aria-label="搜索密钥" value={search} onChange={(e) => setSearch(e.target.value)} style={{ width: 192, maxWidth: '100%' }} />
        <Select<KeyState> allowClear placeholder="全部状态" aria-label="密钥状态" value={state} onChange={setState} className="w-32"
          options={Object.entries(KEY_STATE_LABEL).map(([value, label]) => ({ value: value as KeyState, label }))} />
        {filtered && <Button type="text" onClick={() => { setSearch(''); setState(undefined); }}>清除筛选</Button>}
        <Button icon={<ReloadOutlined />} loading={loading} onClick={() => void load()} aria-label="刷新密钥" />
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button type="primary" icon={<PlusOutlined />} disabled={full} onClick={() => setOpen(true)} data-mcp-key-new>
          新建密钥
        </Button>
        <span className="text-xs text-text-3">已用 {liveCount(keys)} / {MAX_MCP_KEYS} 个名额 · 显示 {visible.length} 个</span>
      </div>
      <div className="rounded-xl border border-border bg-panel" data-mcp-keys>
        {visible.length === 0 ? (
          <div className="mt-panel-empty" data-mcp-empty>
            <span className="mt-panel-empty-icon" aria-hidden><KeyOutlined /></span>
            <strong>{filtered ? '没有符合筛选条件的密钥' : '还没有密钥'}</strong>
            {!filtered && <span>创建后，Claude Desktop / Cursor 这类智能体就能按权限访问这个数据空间。</span>}
          </div>
        ) : (
          <ul className="divide-y divide-border">
            {visible.map((key) => (
              <li key={key.id} className="px-4 py-3" data-mcp-key={key.id} data-mcp-key-state={keyState(key)}>
                <KeyRow mcpKey={key} busy={busyId === key.id} onRevoke={() => void revoke(key)} />
              </li>
            ))}
          </ul>
        )}
      </div>

      <CreateKeyModal
        baseId={baseId}
        open={open}
        onClose={() => setOpen(false)}
        onCreated={(key) => {
          setCreated(key);
          void load();
        }}
      />
    </div>
  );
}

/** 一个 key：名字 / 范围 / 状态 / 最近使用，下面可以展开「最近调用」（审计表 mcp_call，展开时才拉） */
function KeyRow({ mcpKey: key, busy, onRevoke }: { mcpKey: McpKey; busy: boolean; onRevoke: () => void }) {
  const state = keyState(key);
  const [open, setOpen] = useState(false);
  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-3">
        <div className="min-w-40 flex-1">
          <div className="flex items-center gap-2 text-sm text-text">
            <span className="truncate" data-mcp-key-name>{key.name}</span>
            <Tag>{scopeText(key.scopes)}</Tag>
            <span className={cn('text-xs', state === 'active' ? 'text-success' : 'text-text-3')} data-mcp-key-state-label>
              {KEY_STATE_LABEL[state]}
            </span>
          </div>
          <div className="mt-0.5 text-xs text-text-3">
            {key.createdBy.name} 建于 {relativeTime(key.createdAt)} · {key.lastUsedAt ? `最近使用 ${relativeTime(key.lastUsedAt)}` : '还没用过'} ·{' '}
            {expiryLabel(key.expiresAt).text} 到期
          </div>
        </div>
        <Button
          size="small"
          type="text"
          icon={<HistoryOutlined />}
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
          data-mcp-key-calls-toggle
        >
          最近调用
        </Button>
        {canRevoke(key) && (
          <Popconfirm title="撤销这个密钥？" description="使用这个密钥的智能体会立即失去访问权限。" okText="撤销" cancelText="取消" okButtonProps={{ danger: true }} onConfirm={onRevoke}>
            <Button size="small" danger type="text" icon={<DeleteOutlined />} loading={busy} data-mcp-key-revoke>撤销</Button>
          </Popconfirm>
        )}
      </div>
      {open && <KeyCalls keyId={key.id} />}
    </div>
  );
}

/** 最近 20 次调用：时间、工具、成败 / 错误码、耗时；没有参数值（方案 §4.4） */
function KeyCalls({ keyId }: { keyId: string }) {
  const [calls, setCalls] = useState<McpKeyCall[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    listMcpKeyCalls(keyId)
      .then((r) => {
        if (alive) setCalls(r.items);
      })
      .catch((err) => {
        if (alive) setError(errorMessage(err));
      });
    return () => {
      alive = false;
    };
  }, [keyId]);

  if (error) return <div className="text-xs text-danger" data-mcp-key-calls-error>加载失败：{error}</div>;
  if (!calls) return <div className="text-xs text-text-3">加载中…</div>;
  if (calls.length === 0) return <div className="text-xs text-text-3" data-mcp-key-calls-empty>还没有调用记录。</div>;
  return (
    <ul className="rounded-lg bg-panel-2 border border-border divide-y divide-border text-xs" data-mcp-key-calls>
      {calls.map((c) => (
        <li key={c.id} className="flex items-center gap-3 px-3 py-1.5" data-mcp-key-call={c.status}>
          <span className="w-24 shrink-0 text-text-3">{relativeTime(new Date(c.createdAt).toISOString())}</span>
          <code className="font-mono text-text">{c.tool}</code>
          <span className={cn('flex-1 truncate', c.status === 'success' ? 'text-success' : 'text-danger')}>{callOutcome(c)}</span>
          <span className="text-text-3">{latency(c.ms)}</span>
        </li>
      ))}
    </ul>
  );
}

function CreateKeyModal({ baseId, open, onClose, onCreated }: { baseId: string; open: boolean; onClose: () => void; onCreated: (key: McpKey) => void }) {
  const { message } = App.useApp();
  const [name, setName] = useState('');
  const [write, setWrite] = useState(false);
  const [days, setDays] = useState<number>(DEFAULT_MCP_KEY_LIFE_DAYS);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (open) {
      setName('');
      setWrite(false);
      setDays(DEFAULT_MCP_KEY_LIFE_DAYS);
    }
  }, [open]);

  const submit = async () => {
    setBusy(true);
    try {
      const key = await createMcpKey(baseId, {
        name: name.trim(),
        scopes: write ? ['read', 'write'] : ['read'],
        expiresAt: mcpKeyExpiry(days),
      });
      onCreated(key);
      onClose();
    } catch (err) {
      message.error(`创建失败：${errorMessage(err)}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      title="新建 MCP 密钥"
      open={open}
      onCancel={onClose}
      onOk={() => void submit()}
      okText="创建"
      cancelText="取消"
      okButtonProps={{ disabled: name.trim().length === 0, loading: busy }}
      width={460}
    >
      <div className="flex flex-col gap-3">
        <p className="text-sm text-text-2">此密钥只能访问当前数据空间。</p>
        <Input placeholder="名字，例如「记账助手」" value={name} onChange={(e) => setName(e.target.value)} maxLength={50} data-mcp-key-name-input />
        <div className="flex gap-2">
          <span data-mcp-scope className="contents">
            <Select<'read' | 'write'>
              value={write ? 'write' : 'read'}
              onChange={(v) => setWrite(v === 'write')}
              style={{ width: 120 }}
              options={[
                { value: 'read', label: '只读' },
                { value: 'write', label: '可读写' },
              ]}
            />
          </span>
          <span data-mcp-life className="contents">
            <Select<number>
              value={days}
              onChange={(v) => setDays(v)}
              style={{ width: 140 }}
              options={MCP_KEY_LIFE_DAYS.map((d) => ({ value: d, label: d === 365 ? '1 年' : `${d} 天` }))}
            />
          </span>
        </div>
      </div>
    </Modal>
  );
}

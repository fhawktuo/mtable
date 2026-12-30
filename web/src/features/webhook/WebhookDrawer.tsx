import { useCallback, useEffect, useRef, useState } from 'react';
import { App, Button, Drawer, Popconfirm, Switch, Tooltip } from 'antd';
import { DeleteOutlined, EditOutlined, HistoryOutlined, PlusOutlined, ReloadOutlined, SendOutlined } from '@ant-design/icons';
import { errorMessage } from '@/api/client';
import { getTable, type Table } from '@/api';
import { deleteWebhook, listWebhooks, sendWebhookTest, updateWebhook, type Webhook } from '@/api/webhooks';
import { LoadError, Loading } from '@/components/LoadState';
import { useLiveEvent } from '@/features/live/useLive';
import { cn } from '@/shared/cn';
import { OP_LABELS } from './webhookModel';
import { DeliveryLogDrawer } from './DeliveryLogDrawer';
import { WebhookFormDrawer } from './WebhookFormDrawer';

/**
 * 表级「Webhook」抽屉（合同 API-M3 §3）：列表 + 启停 + 发送测试 + 删除；
 * 新建 / 编辑与投递日志各是一个二级抽屉。
 */
export function WebhookDrawer({ tableId, open, onClose }: { tableId: string | null; open: boolean; onClose: () => void }) {
  const { message } = App.useApp();
  const [table, setTable] = useState<Table | null>(null);
  const [items, setItems] = useState<Webhook[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [editing, setEditing] = useState<Webhook | 'new' | null>(null);
  const [logFor, setLogFor] = useState<Webhook | null>(null);
  /** 「发送测试」返回的 deliveryId：日志抽屉盯着它轮询到出结果 */
  const [watchId, setWatchId] = useState<string | null>(null);
  const [testing, setTesting] = useState<string | null>(null);
  const seq = useRef(0);
  // 别人增删改了这张表的 Webhook：抽屉开着就重取（实时）
  const [liveTick, setLiveTick] = useState(0);
  useLiveEvent((ev) => {
    if (open && tableId && ev.type === 'meta.changed' && ev.entity === 'webhook' && ev.tableId === tableId) setLiveTick((t) => t + 1);
  });

  const load = useCallback(async () => {
    if (!tableId) return;
    const v = ++seq.current;
    setLoading(true);
    setError(null);
    try {
      const [t, list] = await Promise.all([table ? Promise.resolve(table) : getTable(tableId), listWebhooks(tableId)]);
      if (v !== seq.current) return;
      setTable(t);
      setItems(list.items);
    } catch (err) {
      if (v === seq.current) setError(errorMessage(err));
    } finally {
      if (v === seq.current) setLoading(false);
    }
  }, [tableId, table]);

  useEffect(() => {
    if (open) void load();
    else {
      seq.current += 1;
      setTable(null);
      setItems(null);
      setEditing(null);
      setLogFor(null);
      setWatchId(null);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, tableId, liveTick]);

  const toggleActive = async (w: Webhook, active: boolean) => {
    const prev = items;
    setItems((list) => list?.map((x) => (x.id === w.id ? { ...x, active } : x)) ?? list);
    try {
      await updateWebhook(w.id, { active });
    } catch (err) {
      setItems(prev);
      message.error(`操作失败：${errorMessage(err)}`);
    }
  };

  const runTest = async (w: Webhook) => {
    setTesting(w.id);
    try {
      const { deliveryId } = await sendWebhookTest(w.id);
      setWatchId(deliveryId);
      setLogFor(w);
    } catch (err) {
      message.error(`发送测试失败：${errorMessage(err)}`);
    } finally {
      setTesting(null);
    }
  };

  const remove = async (w: Webhook) => {
    try {
      await deleteWebhook(w.id);
      message.success('已删除');
      await load();
    } catch (err) {
      message.error(`删除失败：${errorMessage(err)}`);
    }
  };

  const closeLogs = () => {
    setLogFor(null);
    setWatchId(null);
  };

  return (
    <>
      <Drawer
        open={open}
        onClose={onClose}
        size={640}
        placement="right"
        destroyOnHidden
        title={`Webhook${table ? ` · ${table.name}` : ''}`}
        extra={
          <Button size="small" type="primary" icon={<PlusOutlined />} disabled={!items} onClick={() => setEditing('new')}>
            新建
          </Button>
        }
        styles={{ body: { padding: 16, display: 'flex', flexDirection: 'column' } }}
      >
        <div className="flex items-start gap-2 text-xs text-text-3 mb-3">
          <span className="flex-1">记录新建、更新或删除时，向外部地址发一次 HTTP 请求。失败会自动重试，每次投递都记在日志里。</span>
          <Button size="small" type="text" icon={<ReloadOutlined />} aria-label="刷新" loading={loading} onClick={() => void load()} />
        </div>
        {!items || !table ? (
          error ? <LoadError message={error} onRetry={() => void load()} /> : <Loading />
        ) : items.length === 0 ? (
          <div className="flex flex-col items-center gap-3 py-12 text-sm text-text-3" data-webhook-empty>
            <span className="mt-panel-empty-icon" aria-hidden><SendOutlined /></span>
            <strong className="text-text">这张表还没有 Webhook</strong>
            <span>创建后可将记录变更发送到外部地址。</span>
            <Button icon={<PlusOutlined />} onClick={() => setEditing('new')}>新建第一个</Button>
          </div>
        ) : (
          <ul className="flex flex-col gap-2 overflow-auto" data-webhook-list>
            {items.map((w) => (
              <li key={w.id} className="rounded-lg border border-border p-3 flex flex-col gap-2" data-webhook-id={w.id} data-active={w.active}>
                <div className="flex items-center gap-2 min-w-0">
                  <Switch size="small" checked={w.active} aria-label="启用" onChange={(v) => void toggleActive(w, v)} />
                  <span className={cn('font-medium truncate', !w.active && 'text-text-3')}>{w.name}</span>
                  {w.hasSecret && (
                    <Tooltip title="已设置签名密钥">
                      <span className="shrink-0 text-xs text-text-3">已签名</span>
                    </Tooltip>
                  )}
                  <span className="ml-auto flex items-center shrink-0">
                    <Button size="small" type="text" icon={<SendOutlined />} loading={testing === w.id} onClick={() => void runTest(w)}>
                      发送测试
                    </Button>
                    <Button size="small" type="text" icon={<HistoryOutlined />} onClick={() => { setWatchId(null); setLogFor(w); }}>
                      日志
                    </Button>
                    <Button size="small" type="text" icon={<EditOutlined />} aria-label="编辑" onClick={() => setEditing(w)} />
                    <Popconfirm
                      title="删除 Webhook"
                      description={`确定删除「${w.name}」？还没发出的投递会作废。`}
                      okText="删除"
                      okButtonProps={{ danger: true }}
                      cancelText="取消"
                      onConfirm={() => void remove(w)}
                    >
                      <Button size="small" type="text" danger icon={<DeleteOutlined />} aria-label="删除" />
                    </Popconfirm>
                  </span>
                </div>
                <div className="flex flex-wrap items-center gap-1 text-xs">
                  {w.ops.map((op) => (
                    <span key={op} className="px-1.5 py-0.5 rounded bg-panel-3 text-text-2">{OP_LABELS[op]}</span>
                  ))}
                  {w.fieldIds && <span className="text-text-3">· 仅 {w.fieldIds.length} 个字段变化时</span>}
                  {w.bodyTemplate && <span className="text-text-3">· 自定义模板</span>}
                </div>
                <div className="text-xs font-mono truncate">
                  <span className="text-text-2">{w.method}</span> <span className="text-text-3">{w.url}</span>
                </div>
              </li>
            ))}
          </ul>
        )}
      </Drawer>

      <WebhookFormDrawer
        table={table}
        webhook={editing === 'new' ? null : editing}
        open={editing !== null}
        onClose={() => setEditing(null)}
        onSaved={load}
      />
      <DeliveryLogDrawer webhook={logFor} open={logFor !== null} watchId={watchId} onClose={closeLogs} />
    </>
  );
}

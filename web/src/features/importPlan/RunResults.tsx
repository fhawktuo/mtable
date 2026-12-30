import { useCallback, useEffect, useState } from 'react';
import { Alert, App, Button, Empty, Modal, Select, Space, Spin, Table as AntTable, Tag } from 'antd';
import { EditOutlined, ReloadOutlined } from '@ant-design/icons';
import type { CellValue, Table } from '@/api';
import { plansApi, type PlanRow, type PlanRun } from '@/api/importPlans';
import { errorMessage } from '@/api/client';
import { displayText } from '@/shared/format';
import { LinkChips } from '@/features/link/LinkChips';
import { linkIdsOf } from '@/shared/fieldMeta';

const labels: Record<string, string> = {
  processing: '处理中', review: '待确认', writing: '写入中', done: '已完成', partial: '部分完成',
  failed: '失败', cancelled: '已取消', ready: '待写入', skip: '已跳过', created: '已新增', updated: '已更新',
};
const colors: Record<string, string> = {
  processing: 'processing', writing: 'processing', review: 'warning', partial: 'warning',
  done: 'success', created: 'success', updated: 'processing', ready: 'processing', failed: 'error',
};
export function RunTag({ status }: { status: string }) {
  return <Tag color={colors[status]}>{labels[status] ?? status}</Tag>;
}
function EditRowModal({ row, runId, outputKeys, onClose, onSaved }: { row: PlanRow; runId: string; outputKeys: string[]; onClose: () => void; onSaved: () => void }) {
  const { message } = App.useApp();
  const [cells, setCells] = useState(row.result?.cells ?? row.source);
  const [action, setAction] = useState<string>('auto');
  const [busy, setBusy] = useState(false);
  const save = async () => {
    setBusy(true);
    try {
      await plansApi.edit(runId, row.rowNumber, cells, action === 'auto' ? undefined : action);
      onSaved(); onClose();
    } catch (e) { message.error(errorMessage(e)); } finally { setBusy(false); }
  };
  const keys = [...new Set([...Object.keys(row.source), ...Object.keys(cells), ...outputKeys])];
  return <Modal title={`核对第 ${row.rowNumber} 行`} open onCancel={onClose} onOk={() => void save()} okText="保存本行" confirmLoading={busy} width={600}>
    <div className="flex flex-col gap-3 max-h-[60vh] overflow-auto py-2">
      {row.result?.reason && <Alert type="warning" showIcon title={row.result.reason} />}
      <label className="flex flex-col gap-1 text-sm text-text-2">处理动作
        <Select value={action} onChange={setAction} options={[
          { value: 'auto', label: '按方案重新判断' }, { value: 'skip', label: '跳过本行' },
          { value: 'create', label: '新增（未匹配时）' }, { value: 'update', label: '更新（唯一匹配时）' },
        ]} />
      </label>
      <div className="text-xs text-text-3">修改后重新转换和匹配。选择更新需要方案中已配置允许更新的字段。</div>
      {keys.map((key) => <label key={key} className="grid grid-cols-[minmax(80px,1fr)_2fr] gap-2 items-center text-sm text-text-2">
        <span className="truncate">{key}</span>
        <input className="rounded-md border border-border bg-panel px-2 py-1 text-text" value={cells[key] ?? ''}
          onChange={(e) => setCells({ ...cells, [key]: e.target.value })} />
      </label>)}
    </div>
  </Modal>;
}

export function RunResults({ runId, tables, onChanged }: { runId: string; tables: Table[]; onChanged: () => void }) {
  const { message, modal } = App.useApp();
  const [run, setRun] = useState<PlanRun | null>(null);
  const [counts, setCounts] = useState<Record<string, number>>({});
  const [rows, setRows] = useState<PlanRow[]>([]);
  const [after, setAfter] = useState(0);
  const [filter, setFilter] = useState<string>();
  const [previous, setPrevious] = useState<number[]>([]);
  const [next, setNext] = useState<number | null>(null);
  const [editing, setEditing] = useState<PlanRow | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const refresh = useCallback(async () => {
    try {
      const [s, p] = await Promise.all([plansApi.status(runId), plansApi.rows(runId, after, filter)]);
      setRun(s.run); setCounts(s.counts); setRows(p.items); setNext(p.items.length === 100 ? p.next : null); setError('');
    } catch (e) { setError(errorMessage(e)); }
  }, [runId, after, filter]);
  useEffect(() => { void refresh(); }, [refresh]);
  useEffect(() => {
    if (!run || !['processing', 'writing'].includes(run.status)) return;
    const timer = window.setInterval(() => void refresh(), 2000);
    return () => window.clearInterval(timer);
  }, [run?.status, refresh]); // eslint-disable-line react-hooks/exhaustive-deps
  const act = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    try { await fn(); await refresh(); onChanged(); } catch (e) { message.error(errorMessage(e)); } finally { setBusy(false); }
  };
  const table = tables.find((t) => t.id === run?.config.tableId);
  const display = (id: string, val: unknown) => {
    const f = table?.fields.find((x) => x.id === id);
    if (!f || val == null) return '—';
    if (f.type === 'link' && linkIdsOf(val as CellValue).length) return <LinkChips field={f} value={val as CellValue} />;
    return displayText(f, val as CellValue, Intl.DateTimeFormat().resolvedOptions().timeZone) || '—';
  };
  const summary = Object.entries(counts).filter(([,n]) => n > 0);
  if (!run && !error) return <Spin className="p-6" />;
  if (error) return <Alert type="error" showIcon title={error} action={<Button onClick={() => void refresh()}>重试</Button>} />;
  if (!run) return null;
  const reviewing = run.status === 'review';
  const active = ['processing', 'writing'].includes(run.status);
  const canResume = active && (!run.leaseUntil || new Date(run.leaseUntil).getTime() < Date.now());
  return <div className="flex flex-col gap-4">
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <div className="font-semibold text-text text-base">{run.fileName}</div><RunTag status={run.status} />
        <span className="text-xs text-text-3">{run.sheetName} · 版本 {run.planVersion}</span>
      </div>
      <div className="flex flex-wrap gap-2">
        {summary.map(([s,n]) => <span key={s} className="rounded-lg bg-panel-2 px-3 py-1.5 text-sm text-text-2">{labels[s] ?? (s === 'pending' ? '待处理' : s)} <b className="text-text">{n}</b></span>)}
      </div>
      {run.error && <Alert type="warning" showIcon title={run.error} />}
      <Space wrap>
        {reviewing && <Button type="primary" loading={busy} disabled={!!counts.review} onClick={() => modal.confirm({
          title: '确认写入目标表？', content: `将执行 ${counts.ready ?? 0} 行。已跳过的行不会写入。`, okText: '确认写入',
          onOk: () => act(() => plansApi.confirm(runId)),
        })}>确认写入</Button>}
        {canResume && <Button type="primary" loading={busy} onClick={() => void act(() => plansApi.resume(runId))}>继续处理</Button>}
        {run.status === 'partial' && <Button loading={busy} onClick={() => void act(() => plansApi.reopen(runId))}>重新核对</Button>}
        {(active || reviewing) && <Button danger onClick={() => modal.confirm({ title: '取消本次运行？', content: '已写入的记录会保留。', okText: '取消运行', onOk: () => act(() => plansApi.cancel(runId)) })}>取消运行</Button>}
        <Button icon={<ReloadOutlined />} onClick={() => void refresh()}>刷新</Button>
      </Space>
      {reviewing && !!counts.review && <div className="text-sm text-warning">请先处理所有待核对行，或将其跳过。</div>}
    </section>
    <section className="rounded-xl border border-border bg-panel overflow-hidden">
      <header className="px-4 py-3 border-b border-border flex items-center justify-between gap-2">
        <span className="font-semibold text-text">逐行结果</span>
        <Select aria-label="筛选处理状态" size="small" value={filter ?? 'all'} options={[
          { value: 'all', label: '全部状态' },
          ...['pending', 'ready', 'review', 'skip', 'created', 'updated'].map((s) => ({
            value: s, label: `${labels[s] ?? '待处理'} · ${counts[s] ?? 0}`,
          })),
        ]} onChange={(s) => { setFilter(s === 'all' ? undefined : s); setAfter(0); setPrevious([]); }} />
      </header>
      <AntTable<PlanRow> size="small" rowKey="rowNumber" dataSource={rows} pagination={false} scroll={{ x: 620 }}
        locale={{ emptyText: <Empty description="暂无结果" /> }}
        columns={[
          { title: '行号', dataIndex: 'rowNumber', width: 64 },
          { title: '处理结果', width: 100, render: (_, r) => r.result ? <RunTag status={r.result.status} /> : <Tag>待处理</Tag> },
          { title: '字段内容', render: (_, r) => <div className="flex flex-col gap-1">
            {Object.entries(r.result?.matchData ?? {}).slice(0, 5).map(([id,v]) => <div key={id} className="text-xs text-text-2">
              <span className="text-text-3">{table?.fields.find((f) => f.id === id)?.name ?? '字段已删除'}</span>{' '}{table?.fields.find((f) => f.id === id)?.type === 'link' ? (r.result?.cells[run.config.mappings.find((m) => m.fieldId === id)?.source ?? ''] ?? '—') : display(id,v)}
              {r.result?.before?.[id] !== undefined && <span className="text-text-4">（原 {display(id,r.result.before[id])}）</span>}
            </div>)}
            {!r.result && <span className="text-xs text-text-3">{Object.values(r.source).slice(0, 3).join(' · ')}</span>}
            {r.result?.trace?.filter((t) => ['rules', 'llm'].includes(t.kind) && !['skipped', 'no_match'].includes(t.state)).map((t) =>
              <span key={t.stepId} className="text-xs text-text-3">{t.output} · {t.state === 'manual' ? '手动修改' :
                t.state === 'failed' ? '处理失败' : t.kind === 'llm' ? '模型分类' : t.state === 'fallback' ? '规则默认值' : `规则 ${t.rule ?? ''}`}</span>)}
            {r.result?.status === 'ready' && r.result?.plannedLinks?.map((link, i) =>
              <span key={i} className="text-xs text-warning">拟新增关联 · {tables.find((t) => t.id === link.targetTableId)?.name ?? '关联表'} / {link.name}</span>)}
            {r.result?.reason && <span className="text-xs text-text-3">{r.result.reason}</span>}
          </div> },
          { title: '', width: 80, render: (_, r) => reviewing && r.result && ['ready', 'review', 'skip'].includes(r.result.status)
            ? <Button size="small" type="text" icon={<EditOutlined />} onClick={() => setEditing(r)}>核对</Button> : null },
        ]} />
      <div className="flex justify-end gap-2 px-4 py-3 border-t border-border">
        <Button disabled={!previous.length} onClick={() => { const stack = [...previous]; setAfter(stack.pop() ?? 0); setPrevious(stack); }}>上一页</Button>
        <Button disabled={next === null} onClick={() => { if (next !== null) { setPrevious([...previous, after]); setAfter(next); } }}>下一页</Button>
      </div>
    </section>
    {editing && <EditRowModal row={editing} runId={runId} outputKeys={run.config.mappings.map((m) => m.source)} onClose={() => setEditing(null)} onSaved={() => void refresh()} />}
  </div>;
}

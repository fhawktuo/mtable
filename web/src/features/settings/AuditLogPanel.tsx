import { useRef, useState } from 'react';
import { App, Button, DatePicker, Select } from 'antd';
import { ReloadOutlined } from '@ant-design/icons';
import dayjs from 'dayjs';
import { errorMessage } from '@/api/client';
import { listAuditLogs, type AuditLogItem, type AuditLogPage } from '@/api/audit';
import { listBases } from '@/api/bases';
import { useResource } from '@/app/useResource';
import { LoadError, Loading } from '@/components/LoadState';
import { relativeTime } from '@/features/notification/notificationModel';
import { ACTION_OPTIONS, TARGET_OPTIONS, actionLabel, actorLabel, changeSummary, targetLabel } from './auditModel';

const PAGE = 50;

/** 操作日志（合同 API-M10 "1.3）：给了 baseId 就是数据空间设置里那一页，只看这个数据空间；不给就是系统设置里的全局视图，可以按数据空间筛选。 */
export function AuditLogPanel({ baseId }: { baseId?: string }) {
  const { message } = App.useApp();
  const [range, setRange] = useState<[string, string] | null>(null);
  const [actorKind, setActorKind] = useState<string>();
  const [moreLoading, setMoreLoading] = useState(false);
  const [action, setAction] = useState<string | undefined>();
  const [targetType, setTargetType] = useState<string | undefined>();
  const [base, setBase] = useState<string | undefined>(baseId);
  const bases = useResource(() => (baseId ? Promise.resolve(null) : listBases()), [baseId]);
  const query = {
    baseId: base, action, targetType, limit: PAGE,
    ...(actorKind ? { actorKind } : {}),
    ...(range ? { since: range[0], until: range[1] } : {}),
  };
  const queryKey = JSON.stringify(query);
  const currentQuery = useRef(queryKey);
  currentQuery.current = queryKey;
  const out = useResource(() => listAuditLogs(query), [queryKey]);

  const more = async () => {
    const page: AuditLogPage | null = out.data;
    if (!page?.nextCursor || moreLoading) return;
    setMoreLoading(true);
    try {
      const next = await listAuditLogs({ ...query, cursor: page.nextCursor });
      if (currentQuery.current === queryKey) {
        out.setData((current) => current?.nextCursor === page.nextCursor
          ? { items: [...current.items, ...next.items.filter((item) => !current.items.some((old) => old.id === item.id))], nextCursor: next.nextCursor }
          : current);
      }
    } catch (err) {
      message.error(`加载失败：${errorMessage(err)}`);
    } finally {
      setMoreLoading(false);
    }
  };
  const filtered = Boolean(action || targetType || actorKind || range || (!baseId && base));

  return (
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-3" data-audit-log-panel={baseId ?? 'system'}>
      <div>
        <h3 className="text-base font-semibold text-text">操作记录</h3>
        <p className="mt-1 text-xs text-text-3">查看操作者、时间、对象和变更内容。</p>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        {!baseId && (
          <Select allowClear showSearch optionFilterProp="label" placeholder="全部数据空间" aria-label="筛选数据空间" className="min-w-40"
            value={base} onChange={(v) => setBase(v ?? undefined)}
            loading={bases.data === null && !bases.error}
            options={(bases.data?.items ?? []).map((b) => ({ value: b.id, label: b.name }))} data-audit-log-base />
        )}
        <DatePicker.RangePicker aria-label="操作时间范围" placeholder={['开始日期', '结束日期']}
          value={range ? [dayjs(range[0]), dayjs(range[1])] : null}
          onChange={(dates) => setRange(dates?.[0] && dates[1] ? [dates[0].startOf('day').toISOString(), dates[1].endOf('day').toISOString()] : null)} />
        <Select allowClear placeholder="全部动作" aria-label="筛选动作" className="w-32" value={action}
          onChange={(v) => setAction(v ?? undefined)} options={ACTION_OPTIONS} data-audit-log-action />
        <Select allowClear placeholder="全部对象类型" aria-label="筛选对象类型" className="w-36" value={targetType}
          onChange={(v) => setTargetType(v ?? undefined)} options={TARGET_OPTIONS} data-audit-log-target />
        <Select allowClear placeholder="全部操作者" aria-label="筛选操作者" className="w-36" value={actorKind} onChange={(v) => setActorKind(v ?? undefined)}
          options={[{ value: 'user', label: '用户' }, { value: 'public_form', label: '公开表单' }, { value: 'automation', label: '自动化' }, { value: 'system', label: '系统' }]} />
        {filtered && <Button type="text" onClick={() => {
          setAction(undefined); setTargetType(undefined); setActorKind(undefined); setRange(null); setBase(baseId);
        }}>清除筛选</Button>}
        <Button icon={<ReloadOutlined />} loading={out.loading && !!out.data} onClick={() => void out.reload()} aria-label="刷新操作日志" />
      </div>
      {!baseId && bases.error && <div className="text-xs text-danger">数据空间列表加载失败。<Button size="small" onClick={() => void bases.reload()}>重试</Button></div>}
      {out.error ? (
        <LoadError message={out.error} onRetry={() => void out.reload()} />
      ) : !out.data ? (
        <Loading />
      ) : out.data.items.length === 0 ? (
        <p className="text-xs text-text-3" data-audit-log-empty>还没有这类操作。</p>
      ) : (
        <div className="overflow-x-auto">
          <table className="w-full min-w-[620px] text-sm">
            <thead className="text-text-3 text-left">
              <tr>
                <th className="py-2 pr-3 text-xs font-medium">时间</th>
                <th className="py-2 pr-3 text-xs font-medium">操作者</th>
                <th className="py-2 pr-3 text-xs font-medium">动作</th>
                <th className="py-2 pr-3 text-xs font-medium">对象</th>
                <th className="py-2 pr-3 text-xs font-medium">改了什么</th>
                {!baseId && <th className="py-2 pr-3 text-xs font-medium">数据空间</th>}
              </tr>
            </thead>
            <tbody>
              {out.data.items.map((row) => (
                <LogRow key={row.id} row={row} showBase={!baseId} />
              ))}
            </tbody>
          </table>
        </div>
      )}
      {out.data?.nextCursor && (
        <div>
          <Button size="small" loading={moreLoading} onClick={() => void more()} data-audit-log-more>
            更早的操作
          </Button>
        </div>
      )}
    </section>
  );
}

function LogRow({ row, showBase }: { row: AuditLogItem; showBase: boolean }) {
  const change = changeSummary(row);
  return (
    <tr className="border-t border-border align-top" data-audit-log={row.id} data-audit-log-action={row.action}>
      <td className="py-2 pr-3 whitespace-nowrap text-text-2" title={row.createdAt}>
        {relativeTime(row.createdAt)}
      </td>
      <td className="py-2 pr-3 whitespace-nowrap">{actorLabel(row.actor)}</td>
      <td className="py-2 pr-3 whitespace-nowrap">
        <span className="text-text">{actionLabel(row.action)}</span>
        <span className="text-text-3"> {targetLabel(row.targetType)}</span>
      </td>
      <td className="py-2 pr-3">{row.targetName ?? '—'}</td>
      <td className="py-2 pr-3 text-text-2">{change || '—'}</td>
      {showBase && <td className="py-2 pr-3 text-text-3">{row.baseName ?? '—'}</td>}
    </tr>
  );
}

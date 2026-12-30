import { useCallback, useEffect, useRef, useState } from 'react';
import { ReloadOutlined } from '@ant-design/icons';
import { Button } from 'antd';
import { errorMessage } from '@/api/client';
import { getRecordHistory, type Revision, type RevisionOp } from '@/api/history';
import type { CellValue, Field, Table } from '@/api/types';
import { LoadError, Loading } from '@/components/LoadState';
import { browserTimeZone, formatDateTime } from '@/shared/format';
import { OP_LABELS, actorLabel, describeRevision, formatChangeValue } from './historyModel';
import { LinkChips } from '@/features/link/LinkChips';
import { linkIdsOf } from '@/shared/fieldMeta';
import type { RevisionField } from '@/api/history';
import { LookupText } from '@/shared/lookup';

function HistoryValue({ field, snapshot, value, timeZone }: {
  field?: Field; snapshot: RevisionField; value: unknown; timeZone: string;
}) {
  if (snapshot.type === 'link' && field?.type === 'link' && linkIdsOf(value as CellValue).length) {
    return <LinkChips field={field} value={value as CellValue} />;
  }
  if ((snapshot.type === 'rollup' || snapshot.type === 'conditionalRollup') &&
      field?.type === snapshot.type && Array.isArray(value) && value.length) {
    return <LookupText field={field} value={value as CellValue} timeZone={timeZone} />;
  }
  return <>{formatChangeValue(field, snapshot, value, timeZone)}</>;
}

const OP_CLASS: Record<RevisionOp, string> = {
  insert: 'text-success bg-success-weak',
  update: 'text-primary bg-primary-weak',
  delete: 'text-danger bg-danger-weak',
};

/** 历史是异步落表的：保存后立刻打开，最新一条可能要几百毫秒才出现 */
const RESAVE_DELAY_MS = 400;
const PAGE = 50;

/**
 * 记录详情里的「历史」页签（合同 API-M3 §1.1）：最新的在前，一页 50 条，可加载更早的。
 * refreshKey 每次保存后 +1：稍等片刻再重取，让刚写的那一条来得及落表。
 */
export function RecordHistory({ recordId, table, refreshKey }: { recordId: string; table: Table; refreshKey: number }) {
  const timeZone = browserTimeZone();
  const [revisions, setRevisions] = useState<Revision[] | null>(null);
  const [cursor, setCursor] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const cursorRef = useRef<string | null>(null);
  // 请求序号：切记录 / 连点刷新时，只认最后一次的响应
  const seq = useRef(0);

  const load = useCallback(
    async (mode: 'replace' | 'more') => {
      const v = ++seq.current;
      if (mode === 'more') setLoadingMore(true);
      else {
        setLoading(true);
        setError(null);
      }
      try {
        const page = await getRecordHistory(recordId, mode === 'more' && cursorRef.current ? { cursor: cursorRef.current } : { limit: PAGE });
        if (v !== seq.current) return;
        cursorRef.current = page.nextCursor;
        setCursor(page.nextCursor);
        setRevisions((prev) => (mode === 'more' && prev ? [...prev, ...page.revisions] : page.revisions));
      } catch (err) {
        if (v === seq.current) setError(errorMessage(err));
      } finally {
        if (v === seq.current) {
          setLoading(false);
          setLoadingMore(false);
        }
      }
    },
    [recordId],
  );

  useEffect(() => {
    const timer = setTimeout(() => void load('replace'), refreshKey > 0 ? RESAVE_DELAY_MS : 0);
    return () => {
      clearTimeout(timer);
      seq.current += 1;
    };
  }, [recordId, refreshKey, load]);

  if (!revisions) {
    if (error) return <LoadError message={error} onRetry={() => void load('replace')} />;
    return <Loading />;
  }

  const fieldsById = new Map(table.fields.map((f) => [f.id, f]));

  return (
    <div className="flex flex-col gap-3" data-record-history>
      <div className="flex items-center gap-2 text-xs text-text-4">
        <span>
          {revisions.length === 0 && !error
            ? '还没有变更记录。刚保存的改动要过一秒左右才会出现。'
            : `共 ${revisions.length} 条${cursor ? '（还有更早的）' : ''}`}
        </span>
        {error && <span className="text-danger">{error}</span>}
        <Button size="small" type="text" icon={<ReloadOutlined />} aria-label="刷新历史" loading={loading} onClick={() => void load('replace')} />
      </div>
      <ol className="flex flex-col">
        {revisions.map((r) => (
          <li key={r.id} className="py-2.5 border-b border-line last:border-0" data-op={r.op} data-version={r.version}>
            <div className="flex items-center gap-2 text-sm min-w-0">
              <span className={`shrink-0 text-xs px-1.5 py-0.5 rounded ${OP_CLASS[r.op]}`}>{OP_LABELS[r.op]}</span>
              <span className="shrink-0 text-text-2">{actorLabel(r.actor)}</span>
              <span className="text-text-3 truncate">{describeRevision(r)}</span>
              <span className="ml-auto shrink-0 text-xs text-text-4 whitespace-nowrap">
                v{r.version} · {formatDateTime(r.occurredAt, timeZone, true)}
              </span>
            </div>
            {r.fields.length > 0 && (
              <ul className="mt-1.5 ml-1 flex flex-col gap-0.5 text-sm">
                {r.fields.map((f) => (
                  <li key={f.fieldId} className="flex gap-2 min-w-0">
                    <span className="w-28 shrink-0 text-text-3 mt-ellipsis" title={f.name}>{f.name}</span>
                    <span className="text-text-2 min-w-0 break-all"><HistoryValue field={fieldsById.get(f.fieldId)} snapshot={f} value={f.before} timeZone={timeZone} /></span>
                    <span className="shrink-0 text-text-4">→</span>
                    <span className="text-text min-w-0 break-all"><HistoryValue field={fieldsById.get(f.fieldId)} snapshot={f} value={f.after} timeZone={timeZone} /></span>
                  </li>
                ))}
              </ul>
            )}
          </li>
        ))}
      </ol>
      {cursor && (
        <Button size="small" loading={loadingMore} onClick={() => void load('more')} className="self-start">
          加载更早的
        </Button>
      )}
    </div>
  );
}

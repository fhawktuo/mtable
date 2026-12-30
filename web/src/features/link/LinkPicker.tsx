import { useEffect, useMemo, useRef, useState } from 'react';
import { Select } from 'antd';
import type { CellValue, FieldOptions, LinkCandidate } from '@/api/types';
import { linkCandidates } from '@/api/records';
import { publicFormLinkCandidates } from '@/api/views';
import { LINK_MAX_ITEMS, linkIdsOf, linkLabelOf, normalizeLinkIds } from './linkModel';
import { useLinkLabels } from './linkLabels';
import { linkSourceId } from './linkCascade';

/** 关联字段与表单字段共用的形状。 */
export interface PickerField {
  id: string;
  tableId?: string;
  publicToken?: string;
  options: FieldOptions | null;
  invalidated?: boolean;
}

interface SelectProps {
  field: PickerField;
  value: CellValue;
  onChange: (value: string[] | null) => void;
  disabled?: boolean;
  autoFocus?: boolean;
  defaultOpen?: boolean;
  borderless?: boolean;
  onBlur?: () => void;
  values?: Record<string, CellValue>;
  /** 同表关联里不许选中的记录（甘特前置字段：任务不能以自己为前置，V2） */
  excludeId?: string;
}

/** 可搜索、分页加载的关联下拉框。选项值使用记录 id，显示目标记录的主字段。 */
export function LinkFieldInput({ field, value, onChange, disabled, autoFocus, defaultOpen = false, borderless, onBlur, values, excludeId }: SelectProps) {
  const multiple = field.options?.multiple !== false;
  const target = field.options?.tableId;
  const sourceId = linkSourceId(field.options);
  const sourceValue = sourceId ? JSON.stringify(values?.[sourceId] ?? []) : undefined;
  const needsSource = !!sourceId && (!Array.isArray(values?.[sourceId]) || !(values?.[sourceId] as unknown[]).length);
  const ids = useMemo(() => linkIdsOf(value), [value]);
  const [open, setOpen] = useState(defaultOpen);
  const [query, setQuery] = useState('');
  const [items, setItems] = useState<LinkCandidate[]>([]);
  const [labels, setLabels] = useState<Map<string, string>>(() => new Map());
  const resolvedLabels = useLinkLabels(field.publicToken || field.invalidated ? null : target, ids);
  const [cursor, setCursor] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [failed, setFailed] = useState(false);
  const sequence = useRef(0);
  const busy = useRef(false);

  const load = async (q: string, next: string | null, seq: number) => {
    busy.current = true;
    setLoading(true);
    setFailed(false);
    try {
      const params = { q, limit: 50, cursor: next, sourceValue };
      const page = field.publicToken
        ? await publicFormLinkCandidates(field.publicToken, field.id, params)
        : await linkCandidates(field.tableId!, { ...params, linkFieldId: field.id });
      if (seq !== sequence.current) return;
      setItems((old) => next ? [...old, ...page.items.filter((item) => !old.some((v) => v.id === item.id))] : page.items);
      setLabels((old) => {
        const updated = new Map(old);
        for (const item of page.items) updated.set(item.id, item.primary || '(未命名)');
        return updated;
      });
      setCursor(page.nextCursor);
    } catch {
      if (seq === sequence.current) {
        setFailed(true);
        setCursor(null);
      }
    } finally {
      if (seq === sequence.current) {
        busy.current = false;
        setLoading(false);
      }
    }
  };

  useEffect(() => {
    const seq = ++sequence.current;
    busy.current = false;
    setCursor(null);
    setItems([]);
    setLoading(false);
    setFailed(false);
    if (!open || !target || needsSource || (!field.tableId && !field.publicToken)) return;
    const timer = window.setTimeout(() => void load(query.trim(), null, seq), query ? 250 : 0);
    return () => {
      window.clearTimeout(timer);
      ++sequence.current;
    };
    // 请求随字段、开合状态和搜索词重新发起。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, query, target, field.id, field.tableId, field.publicToken, sourceValue, needsSource]);

  if (field.invalidated) return <span className="text-text-4" data-link-invalidated-input>已失效（目标表已删除，不能写入）</span>;

  return (
    <Select
      data-link-select
      className="w-full"
      size="small"
      variant={borderless ? 'borderless' : 'outlined'}
      autoFocus={autoFocus}
      disabled={disabled || !target}
      mode={multiple ? 'multiple' : undefined}
      maxCount={multiple ? LINK_MAX_ITEMS : undefined}
      value={multiple ? ids : ids[0]}
      options={items.map((item) => ({
        value: item.id,
        label: item.primary || '(未命名)',
        disabled: !!excludeId && item.id === excludeId,
        title: excludeId && item.id === excludeId ? '不能选自己' : undefined,
      }))}
      labelRender={({ value: id }) => resolvedLabels.has(String(id))
        ? linkLabelOf(resolvedLabels, String(id))
        : labels.get(String(id)) ?? (field.publicToken ? '记录不可用' : linkLabelOf(resolvedLabels, String(id)))}
      showSearch
      filterOption={false}
      allowClear
      loading={loading}
      open={open}
      onOpenChange={(next) => { setOpen(next); if (!next) setQuery(''); }}
      onSearch={setQuery}
      onChange={(next: string | string[] | undefined) => {
        onChange(normalizeLinkIds(Array.isArray(next) ? next : next ? [next] : []));
        setQuery('');
      }}
      onBlur={onBlur}
      onPopupScroll={(event) => {
        const el = event.currentTarget;
        if (cursor && !busy.current && el.scrollTop + el.clientHeight >= el.scrollHeight - 24) {
          void load(query.trim(), cursor, sequence.current);
        }
      }}
      notFoundContent={needsSource ? '请先选择上级关联字段' : loading ? '加载中…' : failed ? '加载失败，请重新打开重试' : '没有匹配的记录'}
      placeholder={multiple ? '搜索并选择多条记录' : '搜索并选择一条记录'}
      popupMatchSelectWidth={false}
      maxTagCount="responsive"
    />
  );
}

/** 网格编辑时单选选中即保存，多选在离开单元格时保存。 */
export function LinkPickerEditor({ field, value, onCommit, onCancel, values, excludeId }: {
  field: PickerField;
  value: CellValue;
  onCommit: (value: string[] | null) => void;
  onCancel: () => void;
  values?: Record<string, CellValue>;
  /** 甘特前置字段：禁选当前记录自己（见 linkModel.selfLinkExcludeId） */
  excludeId?: string;
}) {
  const [draft, setDraft] = useState<string[] | null>(() => normalizeLinkIds(linkIdsOf(value)));
  const latest = useRef(draft);
  const done = useRef(false);
  const finish = (next: string[] | null) => {
    if (done.current) return;
    done.current = true;
    onCommit(next);
  };
  return (
    <div className="w-full min-w-0" onKeyDownCapture={(event) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        done.current = true;
        onCancel();
      }
    }}>
      <LinkFieldInput field={field} value={draft} values={values} excludeId={excludeId} autoFocus defaultOpen borderless
        onChange={(next) => {
          latest.current = next;
          setDraft(next);
          if (field.options?.multiple === false) finish(next);
        }}
        onBlur={() => finish(latest.current)} />
    </div>
  );
}

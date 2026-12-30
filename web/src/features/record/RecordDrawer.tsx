import { GenerateCell } from './GenerateCell';
import { ReportLink } from '@/features/share/ReportLink';
import { PUBLISHABLE_TYPES } from '@/api/publicShares';
import { useMemberNames } from '@/features/members/MemberPicker';
import { isMemberType } from '@/shared/fieldMeta';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { CloseOutlined, SaveOutlined } from '@ant-design/icons';
import { App, Button, Drawer, Modal, Segmented } from 'antd';
import type { CellValue, Field, RecordData, RecordItem, Table } from '@/api';
import { ApiError, errorMessage } from '@/api/client';
import { createRecord, getRecord, updateRecord } from '@/api/records';
import { useUnsavedChanges } from '@/app/useUnsavedChanges';
import { useResource } from '@/app/useResource';
import { LoadError, Loading } from '@/components/LoadState';
import { DerivedError } from '@/components/DerivedError';
import { cellEquals, cellValueOf, FIELD_TYPE_LABELS, isReadOnlyType, isRollupType } from '@/shared/fieldMeta';
import { browserTimeZone, displayText, formatDateTime } from '@/shared/format';
import { LookupText, useLookupTables } from '@/shared/lookup';
import { FieldInput } from './FieldInput';
import { cascadeChange } from '@/features/link/linkCascade';
import { LinkChips } from '@/features/link/LinkChips';
import { linkIdsOf, selfLinkExcludeId } from '@/features/link/linkModel';
import { RecordHistory } from './RecordHistory';
import { RecordComments } from './RecordComments';
import { WatchButton } from './WatchButton';
import type { CommentsAnchor, DrawerTab } from './RecordDrawerProvider';
import { useEditingLabel, useReportEditing } from '@/features/live/presence';
import { useLiveEvent } from '@/features/live/useLive';

/** 把写记录时的错误翻成带字段名的提示 */
function describe(err: unknown, table: Table): string {
  if (ApiError.is(err)) {
    if (err.code === 'REQUIRED_NULL_VALUES') {
      const ids = (err.details as { fieldIds?: string[] } | undefined)?.fieldIds ?? [];
      const names = ids.map((id) => table.fields.find((f) => f.id === id)?.name ?? id).join('、');
      return '请填写必填字段：' + names;
    }
    if (err.code === 'VALIDATION_FAILED') {
      const field = (err.details as { field?: string } | undefined)?.field ?? '';
      const name = table.fields.find((f) => f.id === field.replace(/^data\./, ''))?.name;
      return name ? '「' + name + '」不合法：' + err.message : err.message;
    }
  }
  return errorMessage(err);
}

export interface DrawerProps {
  open: boolean;
  table: Table;
  hiddenFieldIds?: readonly string[];
  recordId: string | null;
  /** 打开时先落到哪个页签 */
  initialTab?: DrawerTab;
  /** 开到评论页签时定位到哪一串 / 默认评论哪个单元格 */
  commentsAnchor?: CommentsAnchor;
  preset: RecordData | null;
  onClose: () => void;
  onSaved: (record: RecordItem) => void;
  onCreated: (record: RecordItem) => void;
}

/**
 * 记录详情（p07）：一字段一行逐字段编辑，改动攒在本地，「保存」时 PATCH（带 version）；
 * 按字段合并：草稿只存动过的字段，别的字段跟着最新记录走；别人动了我正在改的字段才 409 →
 * 逐字段对比后选重新载入 / 覆盖；Esc 关闭，有未保存改动先确认。
 * 已有记录可以切到「历史」看字段级变更（p12，合同 API-M3 §1.1）；切页签不丢本地草稿。
 */
export function RecordDrawer({ open, table, hiddenFieldIds, recordId, initialTab, commentsAnchor, preset, onClose, onSaved, onCreated }: DrawerProps) {
  const { message } = App.useApp();
  const timeZone = browserTimeZone();
  // 汇总列继承来源格式要靠当前可见的表（合同 F1）
  const schema = useLookupTables();
  const res = useResource(() => (recordId ? getRecord(recordId, timeZone) : Promise.resolve(null)), [recordId]);
  // POST / PATCH 的完整响应立即作为基线。较早发出的实时重取可能更晚返回，不能退回旧版本。
  const [lastSaved, setLastSaved] = useState<RecordItem | null>(null);
  const fetched = res.data?.id === recordId ? res.data : null;
  const record = lastSaved && lastSaved.id === recordId && (!fetched || fetched.version < lastSaved.version)
    ? lastSaved : fetched;
  useEffect(() => {
    if (recordId && ApiError.is(res.errorObj) && res.errorObj.status === 404) {
      message.info('记录已删除或无权查看，已返回所在表');
      onClose();
    }
  }, [recordId, res.errorObj, message, onClose]);
  const [draft, setDraft] = useState<RecordData | null>(null);
  const [saving, setSaving] = useState(false);
  const [conflict, setConflict] = useState<ApiError | null>(null);
  const [discardOpen, setDiscardOpen] = useState(false);
  const [uploadFields, setUploadFields] = useState<Set<string>>(() => new Set());
  const uploading = uploadFields.size > 0;
  const reportUpload = useCallback((fieldId: string, active: boolean) => {
    setUploadFields((current) => {
      if (current.has(fieldId) === active) return current;
      const next = new Set(current);
      if (active) next.add(fieldId);
      else next.delete(fieldId);
      return next;
    });
  }, []);
  const [showHidden, setShowHidden] = useState(false);
  const [tab, setTab] = useState<DrawerTab>(initialTab ?? 'fields');
  // 同一条记录的另一条通知可能指定评论页签和新的定位点。
  useEffect(() => {
    setTab(initialTab ?? 'fields');
  }, [initialTab, commentsAnchor?.commentId, commentsAnchor?.fieldId]);
  // 每次保存后 +1，「历史」页签据此稍后重取（历史是异步落表的）
  const [historyTick, setHistoryTick] = useState(0);
  // 别人评论 / 解决了：评论页签重取
  const [commentsTick, setCommentsTick] = useState(0);

  const base: RecordData = record ? record.data : preset ? { ...preset } : {};
  // Provider 切换记录时通过 key 重建抽屉。新建成功转入编辑仍属于同一份草稿。
  const draftVersionRef = useRef<number | null>(null);
  // 开始改那一刻各字段的值：别人动了我正在改的字段才算撞车（别人改别的字段不打扰，保存时按字段合并）
  const originRef = useRef<RecordData | null>(null);

  // 草稿只存动过的字段，其余字段跟着最新记录走（别人改了别的字段，实时重取后这里直接是新值）
  const working: RecordData = useMemo(() => (draft ? { ...base, ...draft } : base), [draft, base]);
  const changedKeys = useMemo(() => {
    if (!draft) return [];
    return Object.keys(draft).filter((k) => !cellEquals(draft[k], base[k]));
  }, [draft, base]);
  const dirty = changedKeys.length > 0;
  const allowClose = useUnsavedChanges(open && (dirty || uploading || saving), 'record');

  // 别人改了这条记录（实时）：重取最新内容，草稿留着；「历史」页签也重取
  useLiveEvent((ev) => {
    if (!recordId) return;
    if (ev.type === 'ready' || (ev.type === 'meta.changed' && ev.entity === 'table' && ev.tableId === table.id)) {
      setCommentsTick((t) => t + 1);
    } else if (ev.type !== 'records.changed' || !ev.recordIds.includes(recordId)) return;
    void res.reload();
    setHistoryTick((t) => t + 1);
  });
  // 别人评论了这条记录：评论页签重取
  useLiveEvent((ev) => {
    if (!recordId || ev.type !== 'comments.changed' || ev.recordId !== recordId) return;
    setCommentsTick((t) => t + 1);
  });
  // 有未保存改动就报「我在编辑这条」，保存 / 关掉后停
  useReportEditing(open && record && dirty ? { tableId: table.id, recordId: record.id, fieldId: null } : null);
  const editingBy = useEditingLabel(table.id, recordId ?? '', undefined);

  const set = (fieldId: string, value: CellValue) => {
    if (draft === null) {
      draftVersionRef.current = record?.version ?? null;
      originRef.current = record ? { ...record.data } : null;
    }
    setDraft((d) => {
      const current = { ...base, ...(d ?? {}) };
      const next = cascadeChange(table.fields, current, fieldId, value);
      const changes: RecordData = { ...(d ?? {}), [fieldId]: value };
      for (const key of Object.keys(next)) if (!cellEquals(next[key], current[key])) changes[key] = next[key] ?? null;
      return changes;
    });
  };
  // 我改的字段里，有没有别人也改了的（现在的值和我开始改时不一样）
  const othersTouchedMine = (keys: string[]) => {
    const origin = originRef.current;
    return !!origin && keys.some((k) => !cellEquals(base[k], origin[k]));
  };

  const primary = table.fields.find((f) => f.isPrimary) ?? table.fields[0];
  const primaryValue = primary ? displayText(primary, working[primary.id] ?? null, timeZone, schema) : '';
  // 仅折叠当前视图隐藏的字段。主字段始终可见，与网格一致。
  const gridHidden = new Set(hiddenFieldIds);
  if (primary) gridHidden.delete(primary.id);
  const ordered = [...table.fields].sort((a, b) => Number(b.isPrimary) - Number(a.isPrimary) || a.position - b.position);
  const visibleFields = ordered.filter((f) => !gridHidden.has(f.id));
  const hiddenFields = ordered.filter((f) => gridHidden.has(f.id));

  const requestClose = () => {
    if (saving || conflict || discardOpen) return;
    if (dirty || uploading) setDiscardOpen(true);
    else onClose();
  };

  const details = conflict?.conflictDetails();
  const current = details?.current as RecordItem | undefined;
  const rows = current && draft
    ? changedKeys.map((key) => {
        const field = table.fields.find((x) => x.id === key);
        const format = (value: CellValue) => field?.type === 'link' && linkIdsOf(value).length
          ? <LinkChips field={field} value={value} />
          : field ? displayText(field, value, timeZone, schema) : String(value ?? '');
        return {
          key,
          name: field?.name ?? key,
          mine: format(draft[key] ?? null),
          theirs: format(current.data?.[key] ?? null),
        };
      })
    : [];

  // 只清掉请求发出前的值。保存期间继续编辑（包括改回原值）的字段保留为下一版草稿。
  const acceptSaved = (saved: RecordItem) => {
    setLastSaved(saved);
    setDraft((latest) => {
      if (!latest) return null;
      const pending: RecordData = {};
      for (const [key, value] of Object.entries(latest)) {
        if (!cellEquals(value, working[key]) && !cellEquals(value, saved.data[key])) pending[key] = value;
      }
      return Object.keys(pending).length ? pending : null;
    });
    draftVersionRef.current = saved.version;
    originRef.current = saved.data;
  };

  const canSave = !saving && !uploading && (recordId === null || (!!record && dirty));
  const save = async (expectedVersion?: number) => {
    if (!canSave) return;
    if (recordId === null) {
      setSaving(true);
      try {
        const created = await createRecord(table.id, working, timeZone);
        acceptSaved(created);
        message.success('已新建记录');
        onCreated(created);
      } catch (err) {
        message.error('新建失败：' + describe(err, table));
      } finally {
        setSaving(false);
      }
      return;
    }
    if (!record) return;
    const data: RecordData = {};
    for (const key of changedKeys) data[key] = draft![key] ?? null;
    // 别人没碰我改的字段：按最新版本提交，和他改别的字段并存；碰了：按开始改时的版本提交，服务端判 409
    const expected =
      expectedVersion ??
      (othersTouchedMine(changedKeys) ? draftVersionRef.current ?? record.version : record.version);
    setSaving(true);
    try {
      const saved = await updateRecord(record.id, data, expected, timeZone);
      acceptSaved(saved);
      onSaved(saved);
      setHistoryTick((t) => t + 1);
      message.success('已保存');
    } catch (err) {
      if (ApiError.is(err) && err.code === 'WRITE_CONFLICT') setConflict(err);
      else if (ApiError.is(err) && err.code === 'DEPENDENCY_CYCLE') {
        // V2：前置成环被拒 → 这个字段退回原值，别的改动留着（设计 08 #v2 步骤 3「拒绝环时恢复原选择」）
        const fieldId = String((err.details as { field?: string } | undefined)?.field ?? '').replace(/^data\./, '');
        const name = table.fields.find((f) => f.id === fieldId)?.name ?? '前置';
        if (fieldId) {
          setDraft((d) => {
            if (!d || !(fieldId in d) || !cellEquals(d[fieldId], data[fieldId])) return d;
            const next = { ...d };
            delete next[fieldId];
            return Object.keys(next).length ? next : null;
          });
        }
        message.error(`${err.message}；「${name}」已恢复原来的选择`);
      }
      else message.error('保存失败：' + describe(err, table));
    } finally {
      setSaving(false);
    }
  };

  const title = (
    <div className="flex flex-wrap items-center gap-2 min-w-0">
      <div className="flex items-center gap-2 min-w-0 flex-[1_1_12rem]">
        <span className="shrink-0 text-xs px-1.5 py-0.5 rounded bg-panel-2 text-text-3 border border-border max-w-[45%] mt-ellipsis">{table.name}</span>
        <span className="font-semibold truncate">{primaryValue || (recordId ? '（未命名）' : '新建记录')}</span>
      </div>
      <div className="flex flex-wrap items-center gap-2 min-w-0 max-w-full ml-auto" data-record-actions>
        {editingBy && (
          <span className="text-xs px-1.5 py-0.5 rounded bg-primary-weak text-warning truncate" data-editing-by>
            {editingBy} 正在编辑
          </span>
        )}
        {record && table.fields.some((f) => f.options?.format === 'ai') && (
          <GenerateCell key={record.id} record={record} fields={table.fields} disabled={dirty || saving || uploading}
            onSaved={(saved) => { onSaved(saved); setHistoryTick((t) => t + 1); void res.reload(); }} />
        )}
        {record && <ReportLink path={'/records/' + record.id} options={table.fields.filter((f) => PUBLISHABLE_TYPES.has(f.type)).map((f) => ({ value: f.id, label: f.name }))} />}
        {record && <WatchButton recordId={record.id} recordTitle={primaryValue} />}
        <div className="flex items-center gap-2 ml-auto">
          {uploading ? <span className="text-xs text-text-3" role="status">上传中</span>
            : dirty && <span className="text-xs text-warning hidden sm:inline" role="status">未保存</span>}
          <Button size="small" icon={<SaveOutlined />} type={dirty ? 'primary' : 'default'} disabled={!canSave} loading={saving} onClick={() => void save()} data-record-save>
            保存{dirty ? ' ' + changedKeys.length : ''}
          </Button>
          <Button size="small" type="text" icon={<CloseOutlined />} aria-label="关闭" disabled={saving} onClick={requestClose} data-record-close />
        </div>
      </div>
    </div>
  );

  return (
    <Drawer
      open={open}
      onClose={(event) => {
        // Esc 由 AntD 的弹层栈交给顶层处理。评论编辑等内层控件可自行消费该按键。
        if (!event.defaultPrevented) requestClose();
      }}
      size="min(720px, 100vw)"
      title={title}
      closeIcon={null}
      destroyOnHidden
      classNames={{ header: 'pr-3', body: 'p-0', title: 'min-w-0' }}
      data-record-drawer
    >
      {recordId && res.error && !record ? (
        <LoadError message={res.error} onRetry={() => void res.reload()} />
      ) : recordId && !record ? (
        <Loading />
      ) : (
        <div className="mt-record-body px-4 sm:px-6 py-4 flex flex-col gap-1">
          {record && (
            <Segmented
              size="small"
              className="self-start mb-3"
              value={tab}
              disabled={uploading}
              onChange={(v) => setTab(v as DrawerTab)}
              options={[
                { label: '字段', value: 'fields' },
                { label: '评论', value: 'comments' },
                { label: '历史', value: 'history' },
              ]}
            />
          )}
          {tab === 'history' && record ? (
            <RecordHistory recordId={record.id} table={table} refreshKey={historyTick} />
          ) : tab === 'comments' && record ? (
            <RecordComments key={record.id} table={table} recordId={record.id} refreshKey={commentsTick} anchor={commentsAnchor} />
          ) : (
            <>
          {visibleFields.map((field) => (
            <FieldRow key={field.id} field={field} values={working} value={cellValueOf({ data: working, derived: record?.derived }, field)} error={record?.formulaErrors?.[field.id]} timeZone={timeZone} onChange={(v) => set(field.id, v)} reportUpload={reportUpload} tableId={table.id} recordId={record?.id ?? null} />
          ))}
          {hiddenFields.length > 0 && (
            <button
              type="button"
              className="self-start mt-2 text-sm text-text-3 hover:text-primary flex items-center gap-1 cursor-pointer"
              disabled={showHidden && hiddenFields.some((field) => uploadFields.has(field.id))}
              onClick={() => setShowHidden((v) => !v)}
              data-record-hidden
            >
              {showHidden ? '▴ 隐藏' : '▸ 显示'} {hiddenFields.length} 个隐藏字段（{hiddenFields.map((f) => f.name).join(' · ')}）
            </button>
          )}
          {showHidden && hiddenFields.map((field) => (
            <FieldRow key={field.id} field={field} values={working} value={cellValueOf({ data: working, derived: record?.derived }, field)} error={record?.formulaErrors?.[field.id]} timeZone={timeZone} onChange={(v) => set(field.id, v)} reportUpload={reportUpload} tableId={table.id} recordId={record?.id ?? null} />
          ))}
          <div className="text-xs text-text-4 mt-3">
            {record ? '版本 ' + record.version + ' · 更新于 ' + formatDateTime(record.updatedAt, timeZone) : '保存后写入表末尾'}
          </div>
            </>
          )}
        </div>
      )}
      <Modal
        title="放弃未保存的改动？"
        open={discardOpen}
        onCancel={() => setDiscardOpen(false)}
        footer={[
          <Button key="cancel" onClick={() => setDiscardOpen(false)}>继续编辑</Button>,
          <Button key="discard" danger type="primary" data-record-discard onClick={() => { allowClose(); onClose(); }}>放弃</Button>,
        ]}
        destroyOnHidden
      >
        {uploading && '附件仍在上传，放弃后不会保存这些附件。'}
      </Modal>
      <Modal
        open={!!conflict}
        title="别人已改了这条记录"
        width={560}
        onCancel={() => setConflict(null)}
        footer={[
          <Button key="cancel" data-conflict-cancel onClick={() => setConflict(null)}>继续编辑</Button>,
          <Button key="reload" data-conflict-reload disabled={uploading} onClick={() => {
            setConflict(null);
            setDraft(null);
            draftVersionRef.current = null;
            originRef.current = null;
            void res.reload();
          }}>重新载入</Button>,
          <Button key="overwrite" data-conflict-overwrite danger disabled={!canSave || details?.currentVersion == null}
            onClick={() => {
              if (details?.currentVersion == null) return;
              setConflict(null);
              void save(details.currentVersion);
            }}>覆盖</Button>,
        ]}
        destroyOnHidden
      >
        <div className="flex flex-col gap-3 pt-1">
          <div>逐字段对比你填的和现在的；「重新载入」放弃你的改动，「覆盖」以你的为准。</div>
          {rows.length > 0 && (
            <table className="w-full text-sm" data-conflict-diff>
              <thead>
                <tr className="text-xs text-text-3">
                  <th className="text-left font-normal pb-1">字段</th>
                  <th className="text-left font-normal pb-1">你填的</th>
                  <th className="text-left font-normal pb-1">现在的</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((row) => (
                  <tr key={row.key} className="border-t border-border">
                    <td className="py-1.5 pr-3 text-text-3">{row.name}</td>
                    <td className="py-1.5 pr-3 mt-ellipsis max-w-40">{row.mine || '（空）'}</td>
                    <td className="py-1.5 mt-ellipsis max-w-40">{row.theirs || '（空）'}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      </Modal>
    </Drawer>
  );
}

function FieldRow({ field, value, values, timeZone, onChange, reportUpload, tableId, recordId, error }: { reportUpload: (fieldId: string, active: boolean) => void; field: Field; value: CellValue; values: RecordData; timeZone: string; onChange: (v: CellValue) => void; tableId: string; recordId: string | null; error?: string }) {
  useMemberNames(isMemberType(field.type));
  const onUploadingChange = useCallback((active: boolean) => reportUpload(field.id, active), [field.id, reportUpload]);
  const schema = useLookupTables();
  const readonly = field.options?.format === 'ai' || field.readOnly || isReadOnlyType(field.type);
  // 只有被甘特视图配成前置字段的同表 link 才禁选自己（服务端也只对这些字段拒自环）；其它同表关联照常可选，与网格一致
  const table = schema.find((t) => t.id === tableId);
  const excludeId = table ? selfLinkExcludeId(table, field, recordId) : undefined;
  return (
    <div className="mt-record-field flex items-start gap-4 py-3 border-b border-line last:border-0" data-field={field.id}>
      <div className="mt-record-label w-36 shrink-0 pt-1.5 text-sm text-text-2 flex items-center gap-1">
        <span className="mt-ellipsis font-medium" title={field.description ?? field.name}>{field.name}</span>
        {field.isRequired && <span className="text-danger">*</span>}
        <span className="text-xs text-text-4">{FIELD_TYPE_LABELS[field.type]}</span>
      </div>
      <div className="flex-1 min-w-0">
        {readonly ? (
          <div className="text-sm text-text-3 pt-1.5">{error ? <DerivedError field={field} error={error} /> :
            isRollupType(field.type) && Array.isArray(value) && value.length
              ? <LookupText field={field} value={value} timeZone={timeZone} /> : displayText(field, value, timeZone, schema) || '—'}</div>
        ) : (
          <FieldInput field={field} value={value} values={values} onChange={onChange} tableId={tableId}
            excludeId={excludeId} onUploadingChange={onUploadingChange} />
        )}
      </div>
    </div>
  );
}

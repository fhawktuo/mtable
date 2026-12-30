import { useEffect, useRef, useState } from 'react';
import { Alert, App, Button, Input, Modal, Select, Space } from 'antd';
import { UploadOutlined } from '@ant-design/icons';
import { listMembers, type Automation, type Table } from '@/api';
import { errorMessage } from '@/api/client';
import { downloadBlob } from '@/api/exports';
import { plansApi } from '@/api/importPlans';
import { createAutomation, getAutomation } from '@/api/automations';
import { getRecord, searchTableRecords } from '@/api/records';
import { browserTimeZone, displayText } from '@/shared/format';
import {
  MAX_AUTOMATION_FILE_BYTES, choiceKey, makeAutomationFile, parseAutomationFile, remapAutomation,
  suggestFieldChoices, suggestTableFields, suggestTransferMapping, type AutomationFile, type TransferMapping,
} from './automationTransfer';

type Named = { id: string; name: string };
const options = (items: Named[]) => items.map((item) => ({ value: item.id, label: item.name }));
const filterOption = (input: string, option?: { label?: unknown }) => String(option?.label ?? '').toLocaleLowerCase().includes(input.toLocaleLowerCase());

async function loadExternalReferences(file: Pick<AutomationFile, 'connections' | 'users'>) {
  const [connections, members] = await Promise.all([
    file.connections.length ? plansApi.models().then((r) => r.items) : Promise.resolve([]),
    file.users.length ? listMembers().then((r) => r.members.map((m) => ({ id: m.userId, name: m.name }))) : Promise.resolve([]),
  ]);
  return { connections, users: members };
}

export async function exportAutomationFile(id: string, tables: Table[]): Promise<AutomationFile> {
  const automation = await getAutomation(id);
  // External resource names are optional. Their IDs still allow a destination mapping.
  let file = makeAutomationFile(automation, tables);
  const [connections, users] = await Promise.all([
    file.connections.length ? plansApi.models().then((r) => r.items).catch(() => []) : Promise.resolve([]),
    file.users.length ? listMembers().then((r) => r.members.map((m) => ({ id: m.userId, name: m.name }))).catch(() => []) : Promise.resolve([]),
  ]);
  if (connections.length || users.length) file = makeAutomationFile(automation, tables, connections, users);
  for (const record of file.records) {
    if (record.tableId) continue;
    let source;
    try { source = await getRecord(record.id, browserTimeZone()); }
    catch { throw new Error('固定记录不存在或无权访问，请检查流程配置'); }
    const table = tables.find((t) => t.id === source.tableId);
    if (!table) throw new Error('固定记录不属于当前空间');
    record.tableId = table.id;
    if (!file.tables.some((t) => t.id === table.id)) file.tables.push({ id: table.id, name: table.name, fields: [], views: [] });
  }
  if (new Blob([JSON.stringify(file, null, 2)]).size > MAX_AUTOMATION_FILE_BYTES)
    throw new Error('配置超过 2 MB，无法导出');
  return file;
}

export function downloadAutomationFile(file: AutomationFile) {
  const name = file.automation.name.replace(/[<>:"/\\|?*\u0000-\u001f]/g, '_').slice(0, 100);
  downloadBlob(new Blob([JSON.stringify(file, null, 2)], { type: 'application/json' }), name + '.mtable-automation.json');
}

/** Search the mapped table by its primary field, loading further pages on scroll. */
function TransferRecordSelect({ table, value, onChange, label }: {
  table?: Table; value?: string; onChange: (value: string) => void; label: string;
}) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [items, setItems] = useState<Named[]>([]);
  const [selected, setSelected] = useState<Named | null>(null);
  const [cursor, setCursor] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [failed, setFailed] = useState(false);
  const sequence = useRef(0);
  const primary = table?.fields.find((f) => f.id === table.primaryFieldId);
  const load = async (search: string, next: string | null, seq: number) => {
    if (!table || !primary) return;
    if (search && primary.type === 'autoNumber' && !/^\d+$/.test(search)) {
      setItems([]);
      setCursor(null);
      return;
    }
    setLoading(true);
    setFailed(false);
    try {
      const filter = search && (primary.type !== 'autoNumber' || /^\d+$/.test(search))
        ? { conj: 'and' as const, children: [{ fieldId: primary.id, op: primary.type === 'autoNumber' ? 'eq' as const : 'contains' as const,
          value: primary.type === 'autoNumber' ? Number(search) : search }] } : null;
      const page = await searchTableRecords(table.id, { filter, limit: 50, cursor: next });
      if (seq !== sequence.current) return;
      const options = page.records.map((r) => ({ id: r.id,
        name: (displayText(primary, r.data[primary.id] ?? null, browserTimeZone()) || '(未命名)') + ' · ' + r.id.slice(0, 8) }));
      setItems((old) => next ? [...old, ...options] : options);
      setCursor(page.page.nextCursor);
    } catch {
      if (seq === sequence.current) { setFailed(true); setCursor(null); }
    } finally { if (seq === sequence.current) setLoading(false); }
  };
  useEffect(() => {
    const seq = ++sequence.current;
    setItems([]);
    setCursor(null);
    setLoading(false);
    setFailed(false);
    if (!open || !table) return;
    const timer = window.setTimeout(() => void load(query.trim(), null, seq), query ? 250 : 0);
    return () => { window.clearTimeout(timer); ++sequence.current; };
    // The table and search determine the request.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, query, table?.id]);
  useEffect(() => {
    let cancelled = false;
    setSelected(null);
    if (value && table && primary) void getRecord(value, browserTimeZone()).then((r) => {
      if (!cancelled && r.tableId === table.id) setSelected({ id: r.id,
        name: (displayText(primary, r.data[primary.id] ?? null, browserTimeZone()) || '(未命名)') + ' · ' + r.id.slice(0, 8) });
    }).catch(() => {});
    return () => { cancelled = true; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [value, table?.id]);
  return <Select className="w-full" aria-label={label} showSearch allowClear disabled={!table} filterOption={false}
    value={value || undefined} options={options(items)} loading={loading} placeholder="搜索并选择目标记录"
    labelRender={({ value: id }) => selected?.id === id ? selected.name : String(id)}
    onOpenChange={(next) => { setOpen(next); if (!next) setQuery(''); }}
    onSearch={setQuery} onChange={(id: string | undefined) => onChange(id ?? '')}
    notFoundContent={loading ? '加载中…' : failed ? '加载失败，请重试' : '没有匹配的记录'}
    onPopupScroll={(event) => {
      const el = event.currentTarget;
      if (cursor && !loading && el.scrollTop + el.clientHeight >= el.scrollHeight - 24) {
        setCursor(null);
        void load(query.trim(), cursor, sequence.current);
      }
    }} />;
}

/** Import creates a new unpublished automation. No existing workflow is modified. */
export function AutomationImportModal({ open, baseId, tables, onCancel, onCreated }: {
  open: boolean;
  baseId: string;
  tables: Table[];
  onCancel: () => void;
  onCreated: (automation: Automation) => void;
}) {
  const { message } = App.useApp();
  const input = useRef<HTMLInputElement>(null);
  const generation = useRef(0);
  const [file, setFile] = useState<AutomationFile | null>(null);
  const [fileName, setFileName] = useState('');
  const [name, setName] = useState('');
  const [mapping, setMapping] = useState<TransferMapping | null>(null);
  const [external, setExternal] = useState<{ connections: Named[]; users: Named[] }>({ connections: [], users: [] });
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);

  const reset = () => {
    generation.current += 1;
    setFile(null);
    setFileName('');
    setName('');
    setMapping(null);
    setExternal({ connections: [], users: [] });
    setError('');
    setLoading(false);
    if (input.current) input.current.value = '';
  };
  const cancel = () => { reset(); onCancel(); };
  const readFile = async (selected: File) => {
    const current = ++generation.current;
    setFile(null);
    setMapping(null);
    setError('');
    setLoading(true);
    try {
      if (selected.size > MAX_AUTOMATION_FILE_BYTES) throw new Error('文件不能超过 2 MB');
      const parsed = parseAutomationFile(await selected.text());
      const refs = await loadExternalReferences(parsed);
      if (current !== generation.current) return;
      setExternal(refs);
      setFile(parsed);
      setFileName(selected.name);
      setName(parsed.automation.name);
      setMapping(suggestTransferMapping(parsed, baseId, tables, refs.connections, refs.users));
    } catch (err) {
      if (current === generation.current) setError(errorMessage(err));
    } finally {
      if (current === generation.current) setLoading(false);
    }
  };
  const changeTable = (sourceId: string, targetId: string) => {
    if (!file || !mapping) return;
    const ref = file.tables.find((t) => t.id === sourceId)!;
    const sub = suggestTableFields(ref, tables.find((t) => t.id === targetId));
    setMapping({ ...mapping, tables: { ...mapping.tables, [sourceId]: targetId },
      fields: { ...mapping.fields, ...sub.fields }, views: { ...mapping.views, ...sub.views },
      choices: { ...mapping.choices, ...sub.choices },
      records: mapping.tables[sourceId] === targetId ? mapping.records : Object.fromEntries(file.records.map((r) => [r.id, ''])) });
  };
  const changeRef = (kind: keyof TransferMapping, sourceId: string, value: string) => {
    setMapping((old) => old && ({ ...old, [kind]: { ...old[kind], [sourceId]: value } }));
  };
  const changeField = (ref: AutomationFile['tables'][number]['fields'][number], target: Table | undefined, value: string) => {
    setMapping((old) => old && ({ ...old, fields: { ...old.fields, [ref.id]: value },
      choices: { ...old.choices, ...suggestFieldChoices(ref, target?.fields.find((f) => f.id === value)) },
      records: ref.type === 'link' && file && old.fields[ref.id] !== value
        ? Object.fromEntries(file.records.map((r) => [r.id, ''])) : old.records }));
  };
  let mappingError = '';
  if (file && mapping) {
    try { remapAutomation(file, mapping, tables, external.connections, external.users); }
    catch (err) { mappingError = errorMessage(err); }
  }
  const submit = async () => {
    if (!file || !mapping || !name.trim() || mappingError) return;
    setSaving(true);
    try {
      const input = remapAutomation(file, mapping, tables, external.connections, external.users);
      await Promise.all(file.records.map(async (record) => {
        let target;
        try { target = await getRecord(mapping.records[record.id]!, browserTimeZone()); }
        catch { throw new Error('无法读取目标记录，请检查记录 ID 和权限'); }
        const expectedTable = record.tableId ? mapping.tables[record.tableId] : undefined;
        if ((expectedTable && target.tableId !== expectedTable) || !tables.some((t) => t.id === target.tableId))
          throw new Error('固定记录不属于对应的目标表');
      }));
      const created = await createAutomation(baseId, { ...input, name: name.trim() });
      reset();
      message.success('自动化已导入为未发布草稿');
      onCreated(created);
    } catch (err) { setError(errorMessage(err)); }
    finally { setSaving(false); }
  };
  const select = (value: string | undefined, items: Named[], onChange: (value: string) => void, label: string) => (
    <Select className="w-full" aria-label={label} showSearch allowClear value={value || undefined} placeholder="请选择"
      filterOption={filterOption} options={options(items)} onChange={(v: string | undefined) => onChange(v ?? '')} />
  );
  return (
    <Modal title="导入自动化" open={open} onCancel={() => { if (!saving) cancel(); }} closable={!saving} mask={{ closable: !saving }} onOk={() => void submit()} okText="导入草稿"
      okButtonProps={{ loading: saving, disabled: !file || !name.trim() || !!mappingError || loading }}
      width={650} destroyOnHidden>
      <div className="flex flex-col gap-4 pt-2" data-automation-import>
        <input ref={input} type="file" accept=".json,application/json" className="hidden" data-automation-import-file
          onChange={(e) => { const selected = e.target.files?.[0]; e.target.value = ''; if (selected) void readFile(selected); }} />
        <Space wrap>
          <Button icon={<UploadOutlined />} loading={loading} onClick={() => input.current?.click()}>{file ? '更换文件' : '选择自动化文件'}</Button>
          {file && <span className="text-text-3 text-sm">{fileName}</span>}
        </Space>
        {!file && !loading && <div className="text-text-3 text-sm">选择从 mtable 导出的自动化 JSON 文件，最大 2 MB。</div>}
        {!tables.length && <Alert type="warning" showIcon title="当前空间没有表，请先创建目标表。" />}
        {file && mapping && <>
          <Alert type="info" showIcon title="导入后将创建未发布、停用的自动化。请核对目标资源后再发布。" />
          {file.automation.trigger.type === 'button_clicked' && <Alert type="warning" showIcon
            title="发布后还需在目标按钮字段中绑定这条自动化。" />}
          <div>
            <div className="text-xs text-text-3 mb-1.5">自动化名称</div>
            <Input aria-label="自动化名称" value={name} maxLength={100} onChange={(e) => setName(e.target.value)} />
          </div>
          <div className="flex flex-col gap-3" data-automation-mappings>
            <div className="font-medium">关联目标资源</div>
            {file.tables.map((t) => {
              const target = tables.find((x) => x.id === mapping.tables[t.id]);
              return <div key={t.id} className="flex flex-col gap-2 rounded-md border border-line p-3">
                <div className="text-sm">表 · {t.name}</div>
                {select(mapping.tables[t.id], tables, (v) => changeTable(t.id, v), '目标表：' + t.name)}
                {t.fields.map((f) => <div key={f.id} className="flex flex-col gap-2">
                  <div className="grid grid-cols-[minmax(100px,1fr)_minmax(140px,2fr)] items-center gap-2">
                    <span className="text-text-3 text-sm">{f.name}</span>
                    {select(mapping.fields[f.id], target?.fields.filter((x) => x.type === f.type
                      && (!f.linkTableId || x.options?.tableId === mapping.tables[f.linkTableId])) ?? [],
                      (v) => changeField(f, target, v), '目标字段：' + f.name)}
                  </div>
                  {f.choices?.map((c) => {
                    const key = choiceKey(f.id, c.id);
                    const targetField = target?.fields.find((x) => x.id === mapping.fields[f.id]);
                    return <div key={c.id} className="grid grid-cols-[minmax(100px,1fr)_minmax(140px,2fr)] items-center gap-2 pl-3">
                      <span className="text-text-3 text-sm">选项 · {c.name}</span>
                      {select(mapping.choices[key], targetField?.options?.choices ?? [], (v) => changeRef('choices', key, v), '目标选项：' + f.name + ' · ' + c.name)}
                    </div>;
                  })}
                </div>)}
                {t.views.map((v) => <div key={v.id} className="grid grid-cols-[minmax(100px,1fr)_minmax(140px,2fr)] items-center gap-2">
                  <span className="text-text-3 text-sm">视图 · {v.name}</span>
                  {select(mapping.views[v.id], target?.views.filter((x) => x.type === v.type) ?? [], (value) => changeRef('views', v.id, value), '目标视图：' + v.name)}
                </div>)}
              </div>;
            })}
            {file.connections.map((c) => <div key={c.id}>
              <div className="text-sm mb-1">模型连接 · {c.name}</div>
              {select(mapping.connections[c.id], external.connections, (v) => changeRef('connections', c.id, v), '目标模型连接：' + c.name)}
            </div>)}
            {file.users.map((u) => <div key={u.id}>
              <div className="text-sm mb-1">通知成员 · {u.name}</div>
              {select(mapping.users[u.id], external.users, (v) => changeRef('users', u.id, v), '目标成员：' + u.name)}
            </div>)}
            {file.records.map((r) => <div key={r.id}>
              <div className="text-sm mb-1">固定记录 · {r.name}</div>
              <TransferRecordSelect table={tables.find((t) => t.id === mapping.tables[r.tableId ?? ''])}
                value={mapping.records[r.id]} label={'目标记录：' + r.name} onChange={(v) => changeRef('records', r.id, v)} />
            </div>)}
          </div>
          {mappingError && <div className="text-xs text-danger">{mappingError}</div>}
        </>}
        {error && <div role="alert" className="text-xs text-danger">{error}</div>}
      </div>
    </Modal>
  );
}

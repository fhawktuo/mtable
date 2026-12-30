import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Alert, App, Button, Checkbox, Input, Modal, Progress, Radio, Select, Steps, Table, Tabs, Tag } from 'antd';
import { Link, useNavigate } from 'react-router';
import { InboxOutlined } from '@ant-design/icons';
import { listTables } from '@/api';
import { ApiError, errorMessage } from '@/api/client';
import { deleteJob } from '@/api/exports';
import { commitImport, getImport, uploadImport, type ImportJob, type ImportJobResult, type ImportTarget } from '@/api/imports';
import { jobsPath } from '@/features/export/ExportMenu';
import { isJobInProgress } from '@/features/export/jobsModel';
import { useLiveEvent } from '@/features/live/useLive';
import { useResource } from '@/app/useResource';
import { browserTimeZone } from '@/shared/format';
import { FIELD_TYPE_LABELS, isMappableType } from '@/shared/fieldMeta';
import { cn } from '@/shared/cn';
import { InlineNameInput } from '@/components/InlineNameInput';
import {
  IMPORTABLE_TYPES,
  clashText,
  draftFromJob,
  findNameClashes,
  mergeClash,
  renameClash,
  retargetDraft,
  rowClashes,
  sampleText,
  summarizeImport,
  importedRows,
  toTarget,
  totalRows,
  validateDraft,
  type ClashSide,
  type NameClash,
  type RowTarget,
  type SheetTargetDraft,
} from './importModel';

const DELIMITERS = [
  { value: '', label: '自动识别' },
  { value: ',', label: '逗号' },
  { value: ';', label: '分号' },
  { value: '\t', label: '制表符' },
];

type Stage = 'upload' | 'map' | 'options' | 'result';

const STEP_TITLES: { title: string; stage: Stage }[] = [
  { title: '上传', stage: 'upload' },
  { title: '映射', stage: 'map' },
  { title: '选项', stage: 'options' },
  { title: '结果', stage: 'result' },
];

type ImportErrorRow = ImportJobResult['errors'][number];

function patchDraft(drafts: SheetTargetDraft[], sheet: number, fn: (d: SheetTargetDraft) => SheetTargetDraft): SheetTargetDraft[] {
  return drafts.map((d) => (d.sheet === sheet ? fn(d) : d));
}

function patchRow(d: SheetTargetDraft, column: number, fn: (r: RowTarget) => RowTarget): SheetTargetDraft {
  return { ...d, rows: d.rows.map((r, i) => (i === column ? fn(r) : r)) };
}

/**
 * 导入向导（合同 API-M5 §6）：上传 → 看分析结果、确认每列导到哪 → 选项 → 结果。
 * 没提交就关掉 = 丢弃这个任务（服务端删临时文件）。
 */
export function ImportWizard({
  baseId,
  preferredTableId = null,
  initialJob = null,
  onClose,
}: {
  baseId: string;
  preferredTableId?: string | null;
  /** 任务列表里「继续」进来：已经有分析结果，直接从映射开始 */
  initialJob?: ImportJob | null;
  onClose: (done?: ImportJob) => void;
}) {
  const { message } = App.useApp();
  const navigate = useNavigate();
  // 表列表：接口返回 { items }
  const tables = useResource(async () => (await listTables(baseId)).items, [baseId]);
  const [stage, setStage] = useState<Stage>(initialJob ? 'map' : 'upload');
  const [job, setJob] = useState<ImportJob | null>(initialJob);
  const [file, setFile] = useState<File | null>(null);
  const [delimiter, setDelimiter] = useState('');
  const [dragging, setDragging] = useState(false);
  const [busy, setBusy] = useState(false);
  const [drafts, setDrafts] = useState<SheetTargetDraft[]>([]);
  const [draftsFor, setDraftsFor] = useState<string | null>(null);
  const [activeSheet, setActiveSheet] = useState(0);
  const [onError, setOnError] = useState<'skip' | 'abort'>('skip');
  const [newChoices, setNewChoices] = useState(true);
  const [newLinkedRecords, setNewLinkedRecords] = useState(false);
  const [timeZone, setTimeZone] = useState(() => browserTimeZone());
  const [outcome, setOutcome] = useState<{ sync: boolean; job: ImportJob } | null>(null);
  /** 正在内联改名的冲突。 */
  const [renaming, setRenaming] = useState<{ clash: NameClash; side: ClashSide } | null>(null);
  const chooseFile = (next: File | null) => {
    if (next && !/\.(csv|tsv|txt|xlsx|json|jsonl|ndjson)$/i.test(next.name)) {
      message.warning('请选择 JSON、JSONL、CSV、TSV、TXT 或 XLSX 文件');
      return;
    }
    setFile(next);
    setDelimiter('');
  };

  // 表列表到了再按它生成默认草稿（同名字段自动对上）；只生成一次
  useEffect(() => {
    if (!job || draftsFor === job.id || !tables.data) return;
    setDrafts(draftFromJob(job, tables.data, preferredTableId));
    setDraftsFor(job.id);
  }, [job, draftsFor, tables.data, preferredTableId]);

  // 后台可能在提交响应到达前已完成。进入结果页和重连时都补读一次，终态后停止跟踪。
  const watching = outcome && !outcome.sync && isJobInProgress(outcome.job.status) ? outcome.job.id : null;
  const request = useRef(0);
  const refresh = useCallback(() => {
    if (!watching) return;
    const seq = ++request.current;
    void getImport(watching).then((latest) => {
      if (seq !== request.current) return;
      setOutcome((current) =>
        current?.job.id === watching && isJobInProgress(current.job.status) ? { ...current, job: latest } : current);
    }).catch(() => undefined);
  }, [watching]);
  useEffect(() => {
    refresh();
    return () => { request.current += 1; };
  }, [refresh]);
  useLiveEvent((ev) => {
    if (ev.type === 'ready' || (ev.type === 'jobs.changed' && ev.jobId === watching)) refresh();
  });

  const sheets = job?.sheets ?? [];
  const rows = useMemo(() => totalRows(sheets, drafts), [sheets, drafts]);
  const syncRows = job?.syncRows;
  const willBeSync = syncRows == null || rows <= syncRows;
  const abortUnavailable = !willBeSync && onError === 'abort';
  const hasLinkedMappings = drafts.some((d) => d.mode === 'existing' && d.rows.some((r) =>
    r.kind === 'field' && tables.data?.find((t) => t.id === d.tableId)?.fields.some((f) => f.id === r.fieldId && f.type === 'link')));
  const problems = useMemo(() => validateDraft(drafts, sheets, tables.data ?? []), [drafts, sheets, tables.data]);
  // 同名但类型不一样：让人自己定合不合并、不合叫什么（不替用户决定）
  const clashes = useMemo(() => findNameClashes(drafts), [drafts]);
  const clashByRow = useMemo(() => rowClashes(drafts), [drafts]);

  const analyze = async (separator = delimiter) => {
    if (!file) return;
    setBusy(true);
    try {
      const j = await uploadImport(baseId, file, separator);
      setDelimiter(separator);
      setJob(j);
      setActiveSheet(0);
      setStage('map');
    } catch (err) {
      if (err instanceof ApiError && err.code === 'JOB_IN_PROGRESS') {
        // 这里不能用 <Link>：message 挂在 Router 外面（main.tsx 里 AntdApp 在 BrowserRouter 之上），
        // 渲染 Link 会抛 "Cannot destructure property 'basename'" 把整棵树带崩
        message.open({
          type: 'info',
          duration: 8,
          content: (
            <span>
              这个数据空间还有一个导入没完成，先处理它。
              <Button
                type="link"
                size="small"
                className="px-1"
                onClick={() => {
                  onClose();
                  navigate(jobsPath(baseId));
                }}
              >
                查看任务
              </Button>
            </span>
          ),
        });
      } else {
        message.error(`分析失败：${errorMessage(err)}`);
      }
    } finally {
      setBusy(false);
    }
  };

  const start = async () => {
    if (!job || busy || problems.length > 0 || abortUnavailable) return;
    setBusy(true);
    try {
      const targets: ImportTarget[] = drafts.map(toTarget);
      const res = await commitImport(job.id, { onError, newChoices, newLinkedRecords: hasLinkedMappings && newLinkedRecords, timeZone, targets });
      setOutcome(res);
      setStage('result');
    } catch (err) {
      message.error(`导入失败：${errorMessage(err)}`);
      if (err instanceof ApiError && err.code === 'IMPORT_NOT_READY') onClose();
      if (err instanceof ApiError && (err.details as { reason?: string } | null)?.reason === 'abort_requires_sync') {
        // 管理员可能在分析后调低了同步上限。刷新限制，保留映射和用户选择。
        await getImport(job.id).then(setJob).catch(() => undefined);
      }
    } finally {
      setBusy(false);
    }
  };

  // 没提交就关：把这个任务丢掉（服务端删临时文件）
  const close = useCallback(() => {
    if (busy) return;
    if (!outcome && job?.status === 'analyzed') {
      // 同一个任务可能已在其他页面提交，服务端也只允许放弃 analyzed。
      void deleteJob(job, true).catch((err) => message.warning(errorMessage(err)));
    }
    onClose(outcome?.job);
  }, [busy, job, message, onClose, outcome]);

  const current = drafts.find((d) => d.sheet === activeSheet) ?? drafts[0];
  const sheet = sheets.find((s) => s.index === current?.sheet) ?? sheets[0];
  const existing = tables.data?.find((t) => t.id === current?.tableId) ?? null;
  const fileLabel = job?.fileName ?? file?.name ?? '';
  const tableList = tables.data ?? [];

  const footer = (() => {
    if (stage === 'upload') {
      return [
        <Button key="cancel" disabled={busy} onClick={close}>
          取消
        </Button>,
        <Button key="go" type="primary" disabled={!file} loading={busy} onClick={() => void analyze()} data-import-analyze>
          上传并分析
        </Button>,
      ];
    }
    if (stage === 'map') {
      return [
        <Button key="cancel" disabled={busy} onClick={close}>
          取消
        </Button>,
        <Button key="back" disabled={busy} onClick={() => setStage('upload')}>
          重新选文件
        </Button>,
        <Button key="next" type="primary" disabled={busy || drafts.length === 0} onClick={() => setStage('options')} data-import-next>
          下一步
        </Button>,
      ];
    }
    if (stage === 'options') {
      return [
        <Button key="cancel" disabled={busy} onClick={close}>
          取消
        </Button>,
        <Button key="back" disabled={busy} onClick={() => setStage('map')}>
          上一步
        </Button>,
        <Button key="go" type="primary" loading={busy} disabled={problems.length > 0 || abortUnavailable} onClick={() => void start()} data-import-start>
          开始导入
        </Button>,
      ];
    }
    return [
      <Button key="ok" type="primary" onClick={close} data-import-done>
        完成
      </Button>,
    ];
  })();

  return (
    <Modal
      open
      width={960}
      title={
        <span className="flex items-center gap-3">
          <span className="shrink-0">导入</span>
          {job ? <span className="text-sm font-normal text-text-3 truncate max-w-80">{fileLabel}</span> : null}
        </span>
      }
      onCancel={close}
      closable={!busy}
      keyboard={!busy}
      footer={footer}
      mask={{ closable: false }}
      destroyOnHidden
      data-import-wizard
    >
      <Steps size="small" className="mt-1 mb-5" current={STEP_TITLES.findIndex((s) => s.stage === stage)} items={STEP_TITLES.map(({ title }) => ({ title }))} />

      {stage === 'upload' ? (
        <div className="flex flex-col gap-3">
          <label
            className={cn(
              'rounded-xl border border-dashed border-border-2 bg-panel px-6 py-10 text-center cursor-pointer hover:border-primary transition-colors',
              file && 'border-solid border-primary',
              dragging && 'border-primary bg-primary-weak',
            )}
            data-import-drop
            onDragOver={(e) => { e.preventDefault(); setDragging(true); }}
            onDragLeave={() => setDragging(false)}
            onDrop={(e) => { e.preventDefault(); setDragging(false); chooseFile(e.dataTransfer.files[0] ?? null); }}
          >
            <input type="file" accept=".csv,.tsv,.txt,.xlsx,.json,.jsonl,.ndjson" className="sr-only" onChange={(ev) => chooseFile(ev.target.files?.[0] ?? null)} data-import-file />
            <InboxOutlined className="block text-3xl text-primary mb-3" aria-hidden />
            {file ? (
              <div className="text-sm text-text break-all">
                {file.name}
                <span className="text-text-3 ml-2">{(file.size / 1024).toFixed(0)} KB</span>
              </div>
            ) : (
              <>
                <div className="text-sm text-text">把 JSON / JSONL / CSV / TSV / Excel（.xlsx）拖到这里，或点一下选文件</div>
                <div className="text-xs text-text-3 mt-1">最多 50 MB、50 万行。CSV 的编码和分隔符会自动识别；Excel 的每个 sheet 各导一张表。</div>
              </>
            )}
          </label>
          {file && /\.(csv|tsv|txt)$/i.test(file.name) ? (
            <label>分隔符 <Select aria-label="上传分隔符" className="w-32" value={delimiter} options={DELIMITERS} onChange={setDelimiter} disabled={busy} /></label>
          ) : null}
          {job ? <div className="text-xs text-text-3">换个文件会丢掉上一次的分析结果。</div> : null}
        </div>
      ) : null}

      {stage === 'map' && current && sheet ? (
        <div className="flex flex-col gap-3" data-import-map>
          {file && job?.delimiter ? (
            <div className="flex flex-wrap items-center gap-2 text-sm">
              分隔符
              <Select aria-label="预览分隔符" className="w-32" value={job.delimiter} options={DELIMITERS.slice(1)} onChange={(d) => void analyze(d)} disabled={busy} />
              <span className="text-text-3">更改后会重新分析文件和匹配字段。</span>
            </div>
          ) : null}
          {sheets.length > 1 ? (
            <Tabs
              size="small"
              activeKey={String(activeSheet)}
              onChange={(k) => setActiveSheet(Number(k))}
              items={sheets.map((s) => ({ key: String(s.index), label: `${s.name}（${s.rows} 行）` }))}
            />
          ) : null}
          <div className="flex items-center gap-3 flex-wrap">
            <Radio.Group
              size="small"
              value={current.mode}
              onChange={(ev) =>
                // 换去向时把每列的目标改成还成立的（已有字段 ↔ 新建字段、主字段的勾）
                setDrafts(
                  patchDraft(drafts, current.sheet, (d) => {
                    const from = tableList.find((x) => x.id === d.tableId) ?? null;
                    if (ev.target.value === 'existing') {
                      const to = tableList[0] ?? null;
                      return { ...retargetDraft(d, from, to), mode: 'existing', tableId: to?.id ?? null };
                    }
                    return { ...retargetDraft(d, from, null), mode: 'new', tableId: null };
                  }),
                )
              }
              options={[
                { label: '新建一张表', value: 'new' },
                { label: '导入到已有的表', value: 'existing', disabled: tableList.length === 0 },
              ]}
              data-import-mode
            />
            {current.mode === 'new' ? (
              <Input
                size="small"
                style={{ width: 220 }}
                value={current.newTableName}
                placeholder="新表的名字"
                onChange={(ev) => setDrafts(patchDraft(drafts, current.sheet, (d) => ({ ...d, newTableName: ev.target.value })))}
                data-import-new-name
              />
            ) : (
              <Select
                size="small"
                style={{ width: 220 }}
                value={current.tableId}
                options={tableList.map((t) => ({ value: t.id, label: t.name }))}
                onChange={(id) =>
                  setDrafts(
                    patchDraft(drafts, current.sheet, (d) => {
                      const from = tableList.find((x) => x.id === d.tableId) ?? null;
                      return { ...retargetDraft(d, from, tableList.find((x) => x.id === id) ?? null), tableId: id };
                    }),
                  )
                }
                data-import-table
              />
            )}
            <span className="text-xs text-text-3">{sheet.rows.toLocaleString('zh-CN')} 行数据</span>
          </div>
          <div className="min-w-0 lg:rounded-lg lg:border lg:border-border" data-import-mapping>
            <table className="w-full table-fixed text-sm border-collapse max-lg:block">
              <thead className="bg-panel-3 text-xs text-text-3 max-lg:hidden">
                <tr>
                  <th className="text-left font-normal px-3 py-2 w-40">列</th>
                  <th className="text-left font-normal px-3 py-2">样本</th>
                  <th className="text-left font-normal px-3 py-2 w-56">导到哪个字段</th>
                  <th className="text-left font-normal px-3 py-2 w-72">类型</th>
                  <th className="text-left font-normal px-3 py-2 w-20">主字段</th>
                </tr>
              </thead>
              <tbody className="max-lg:flex max-lg:flex-col max-lg:gap-3">
                {sheet.columns.map((col) => {
                  const row = current.rows[col.index] ?? { kind: 'skip' as const };
                  const spec = row.kind === 'new' ? row.spec : null;
                  const fieldOptions = (existing?.fields ?? [])
                    .filter((f) => isMappableType(f.type) && !f.invalidated)
                    .map((f) => ({ value: `field:${f.id}`, label: `${f.name}（${FIELD_TYPE_LABELS[f.type]}）` }));
                  return (
                    <tr key={col.index} className="border-t border-border align-middle max-lg:flex max-lg:flex-col max-lg:rounded-lg max-lg:border" data-import-row={col.index}>
                      <td className="px-3 py-2 max-lg:rounded-t-lg max-lg:bg-panel-3">
                        <div className="text-text break-all lg:truncate" title={col.name}>
                          {col.name}
                        </div>
                        <div className="text-xs text-text-3">
                          {col.distinct} 个不同值 · 建议 {FIELD_TYPE_LABELS[col.suggestedType]}
                        </div>
                      </td>
                      <td className="px-3 py-2 text-xs text-text-3 break-all lg:truncate" title={col.sample.join('、')}>
                        <span className="lg:hidden">样本 · </span>
                        {sampleText(col)}
                      </td>
                      <td className="px-3 py-2">
                        <div className="mb-1 text-xs text-text-3 lg:hidden">导到哪个字段</div>
                        <Select
                          aria-label={col.name + ' 的目标字段'}
                          size="small"
                          style={{ width: '100%' }}
                          value={row.kind === 'skip' ? 'skip' : row.kind === 'field' ? `field:${row.fieldId}` : 'new'}
                          onChange={(v) => {
                            const next: RowTarget =
                              v === 'skip'
                                ? { kind: 'skip' }
                                : v === 'new'
                                  ? { kind: 'new', spec: { name: col.name, type: col.suggestedType } }
                                  : { kind: 'field', fieldId: String(v).slice('field:'.length) };
                            setDrafts(patchDraft(drafts, current.sheet, (d) => patchRow(d, col.index, () => next)));
                          }}
                          options={[{ value: 'skip', label: '不导入' }, { value: 'new', label: '新建字段' }, ...fieldOptions]}
                          data-import-to
                        />
                      </td>
                      <td className="px-3 py-2">
                        <div className="mb-1 text-xs text-text-3 lg:hidden">{row.kind === 'new' ? '新字段名称和类型' : '类型'}</div>
                        {row.kind === 'new' && spec ? (
                          <div className="flex flex-col gap-1">
                            <div className="flex items-center gap-2">
                              <Input
                                aria-label={col.name + ' 的新字段名称'}
                                className="min-w-0 flex-1"
                                size="small"
                                value={spec.name}
                                onChange={(ev) =>
                                  setDrafts(
                                    patchDraft(drafts, current.sheet, (d) =>
                                      patchRow(d, col.index, (r) => (r.kind === 'new' ? { kind: 'new', spec: { ...r.spec, name: ev.target.value } } : r)),
                                    ),
                                  )
                                }
                                data-import-field-name
                              />
                              <Select
                                aria-label={col.name + ' 的字段类型'}
                                className="shrink-0"
                                size="small"
                                style={{ width: 120 }}
                                value={spec.type}
                                onChange={(type) =>
                                  setDrafts(
                                    patchDraft(drafts, current.sheet, (d) =>
                                      patchRow(d, col.index, (r) =>
                                        r.kind === 'new'
                                          ? { kind: 'new', spec: { ...r.spec, type, options: r.spec.type === type ? r.spec.options : undefined, isPrimary: type === 'singleLineText' ? r.spec.isPrimary : false } }
                                          : r,
                                      ),
                                    ),
                                  )
                                }
                                options={IMPORTABLE_TYPES.map((t) => ({ value: t, label: FIELD_TYPE_LABELS[t] }))}
                                data-import-field-type
                              />
                            </div>
                            {clashByRow.has(`${current.sheet}:${col.index}`) ? (
                              <div className="text-xs text-warning">和前面 sheet 的同名列类型不一样，待你定夺</div>
                            ) : null}
                          </div>
                        ) : row.kind === 'field' ? (
                          <span className="text-text-3 text-xs">{FIELD_TYPE_LABELS[existing?.fields.find((f) => f.id === row.fieldId)?.type ?? 'singleLineText']}</span>
                        ) : (
                          <span className="text-text-3 text-xs">—</span>
                        )}
                      </td>
                      <td className="px-3 py-2 max-lg:empty:hidden">
                        {current.mode === 'new' && row.kind === 'new' && spec?.type === 'singleLineText' ? (
                          <Radio
                            aria-label={col.name + ' 设为主字段'}
                            checked={!!spec.isPrimary}
                            onChange={() =>
                              // 主字段只能一个：把这张表其它列的勾去掉
                              setDrafts(
                                patchDraft(drafts, current.sheet, (d) => ({
                                  ...d,
                                  rows: d.rows.map((r, i) => (r.kind === 'new' ? { kind: 'new', spec: { ...r.spec, isPrimary: i === col.index } } : r)),
                                })),
                              )
                            }
                            data-import-primary
                          ><span className="lg:hidden">设为主字段</span></Radio>
                        ) : null}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
          {current.mode === 'existing' && current.rows.some((r) => r.kind === 'field' && existing?.fields.some((f) => f.id === r.fieldId && f.type === 'link')) && (
            <Alert type="info" showIcon message="关联字段按目标记录的主字段名称匹配。级联字段需同时映射上级关联；名称找不到或匹配多条时，按错误行处理。" />
          )}
          {tables.error ? <div className="text-xs text-danger">表列表加载失败：{tables.error}</div> : null}
          {clashes.length > 0 ? (
            <div className="flex flex-col gap-2" data-import-clash>
              {clashes.map((c) => (
                <Alert
                  key={`${c.tableId}:${c.name}`}
                  type="warning"
                  showIcon
                  message={clashText(c, sheets)}
                  description={
                    <div className="flex flex-col gap-2">
                      <div className="text-xs">要合成同一个字段，还是另建一列？不合并的话名字由你定。</div>
                      <div className="flex flex-wrap items-center gap-2">
                        <Button
                          size="small"
                          type="primary"
                          onClick={() => setDrafts(mergeClash(drafts, c))}
                          data-import-clash-merge
                        >
                          合成一个字段（按「{sheets[c.first.sheet]?.name ?? `第 ${c.first.sheet + 1} 个 sheet`}」的{FIELD_TYPE_LABELS[c.first.type]}）
                        </Button>
                        {c.others.map((o) => renaming?.clash.tableId === c.tableId && renaming.clash.name === c.name && renaming.side.sheet === o.sheet ? (
                          <InlineNameInput key={o.sheet} label="新字段的名字" commitUnchanged
                            initialValue={`${c.name} (${sheets[o.sheet]?.name ?? o.sheet + 1})`}
                            onCancel={() => setRenaming(null)}
                            onSubmit={(name) => {
                              setDrafts((old) => renameClash(old, c, o.sheet, name));
                              setRenaming(null);
                            }} />
                        ) : (
                          <Button
                            key={o.sheet}
                            size="small"
                            onClick={() => {
                              setRenaming({ clash: c, side: o });
                            }}
                            data-import-clash-rename
                          >
                            「{sheets[o.sheet]?.name ?? `第 ${o.sheet + 1} 个 sheet`}」另建一列
                          </Button>
                        ))}
                      </div>
                    </div>
                  }
                />
              ))}
            </div>
          ) : null}
          {problems.length > 0 ? <Alert type="warning" showIcon message={problems.map((p) => <div key={p}>{p}</div>)} /> : null}
        </div>
      ) : null}

      {stage === 'options' && job ? (
        <div className="flex flex-col gap-5 max-w-xl" data-import-options>
          <div>
            <div className="text-sm text-text mb-2">遇到不合规的行（必填空着、数字里带字、没有的选项……）</div>
            <Radio.Group
              value={onError}
              onChange={(ev) => setOnError(ev.target.value)}
              options={[
                { label: '跳过这一行，其余照常', value: 'skip' },
                {
                  label: willBeSync ? '遇错停止，回滚出错表的全部行，保留已完成的其他表' : '遇错回滚整张表（仅同步导入可用）',
                  disabled: !willBeSync,
                  value: 'abort',
                },
              ]}
            />
          </div>
          <Checkbox checked={newChoices} onChange={(ev) => setNewChoices(ev.target.checked)} data-import-new-choices>
            单选 / 多选里没有的值自动建成新选项
          </Checkbox>
          {hasLinkedMappings && (
            <Checkbox checked={newLinkedRecords} onChange={(ev) => setNewLinkedRecords(ev.target.checked)} data-import-new-linked>
              关联记录不存在时自动新增，级联字段同时填入上级关联
            </Checkbox>
          )}
          <div className="flex items-center gap-2">
            <span className="text-sm text-text">没有时区的时间按</span>
            <Input size="small" style={{ width: 180 }} value={timeZone} onChange={(ev) => setTimeZone(ev.target.value)} data-import-timezone />
            <span className="text-sm text-text">理解</span>
          </div>
          <div className="text-sm text-text-3">
            {drafts
              .map((d) => (d.mode === 'new' ? `新表「${d.newTableName.trim() || '未命名'}」` : `追加到「${tableList.find((t) => t.id === d.tableId)?.name ?? '已有的表'}」`))
              .join('、')}
            ，共 {rows.toLocaleString('zh-CN')} 行。{syncRows == null ? '提交后由服务器决定是否转后台。' : willBeSync ? '当场导完。' : '超过同步上限 ' + syncRows.toLocaleString('zh-CN') + ' 行，将转后台处理。请确认跳过错误行，或拆分文件后再试。'}
          </div>
          {problems.length > 0 ? <Alert type="warning" showIcon message={problems.map((p) => <div key={p}>{p}</div>)} /> : null}
        </div>
      ) : null}

      {stage === 'result' && outcome ? <ImportOutcome job={outcome.job} sync={outcome.sync} baseId={baseId} /> : null}

    </Modal>
  );
}

/** 做完的样子：当场导完看结果；转后台看进度 */
function ImportOutcome({ job, sync, baseId }: { job: ImportJob; sync: boolean; baseId: string }) {
  if (!sync && isJobInProgress(job.status)) {
    const percent = job.progress && job.progress.total ? Math.min(100, Math.round((job.progress.processed / job.progress.total) * 100)) : null;
    return (
      <div className="flex flex-col gap-3 py-4" data-import-async>
        <Alert type="info" showIcon message="数据较多，转后台处理，做完在通知里告诉你。" description={<Link to={jobsPath(baseId)}>在「导入导出」里看进度</Link>} />
        {percent !== null ? <Progress percent={percent} size="small" /> : <Progress percent={0} size="small" status="active" />}
      </div>
    );
  }
  if (job.status === 'failed' || job.status === 'discarded' || job.status === 'cancelled') {
    return <Alert type="error" showIcon message={job.status === 'cancelled' ? '已取消' : '导入没完成'} description={job.error} data-import-failed />;
  }
  const r = job.result;
  if (!r) return <Alert type="info" showIcon message="没有结果" />;
  const errors = r.errors;
  const { tables, summary } = summarizeImport(r);
  return (
    <div className="flex flex-col gap-4" data-import-result>
      {r.aborted ? <Alert type="warning" showIcon title={summary} description="出错表的写入已回滚，后续表未处理。已完成的其他表、已建的表和字段都会保留。" /> : null}
      <div className="rounded-lg border border-border bg-panel">
        {tables.map((t) => (
          <div key={t.tableId} className="flex items-center justify-between px-4 py-3 border-b border-border last:border-b-0 text-sm" data-import-table-result>
            <span className="text-text">
              <Link to={`/bases/${baseId}/${t.tableId}`} className="font-medium hover:text-primary">
                {t.name}
              </Link>
              <span className="text-text-2 ml-3">
                {importedRows(t)}
              </span>
            </span>
            <span className="text-xs text-text-3">
              {[t.createdFields ? `新建 ${t.createdFields} 个字段` : null, t.createdChoices ? `新建 ${t.createdChoices} 个选项` : null, t.createdLinkedRecords ? `新增 ${t.createdLinkedRecords} 条关联记录` : null].filter(Boolean).join(' · ') || null}
            </span>
          </div>
        ))}
      </div>
      {errors.length > 0 ? (
        <div>
          <div className="text-sm text-text mb-2">
            这些行没导进去（{errors.length} 条{r.errorsTruncated ? '，只列前 100 条' : ''}）
            {job.timeZone ? <Tag className="ml-2">时间按 {job.timeZone}</Tag> : null}
          </div>
          <Table<ImportErrorRow>
            size="small"
            rowKey={(e, i) => `${e.sheet}-${e.row}-${e.column}-${i}`}
            pagination={errors.length > 50 ? { pageSize: 50, size: 'small' } : false}
            dataSource={errors}
            columns={[
              { title: '行', dataIndex: 'row', width: 72 },
              { title: '列', dataIndex: 'column', width: 140 },
              { title: '原文', dataIndex: 'raw', width: 180, ellipsis: true },
              { title: '原因', dataIndex: 'reason' },
            ]}
          />
        </div>
      ) : null}
    </div>
  );
}

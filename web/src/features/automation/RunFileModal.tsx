import { useState } from 'react';
import { Alert, Checkbox, Modal, Select, Upload } from 'antd';
import { InboxOutlined } from '@ant-design/icons';
import type { AutomationFileInput, AutomationVariable, Step, Table } from '@/api';
import { useRunFile } from '@/features/importPlan/useRunFile';
import { fileInputs } from './dataFlowModel';
import { cleanVars, initialVars, missingRequired, VariablesForm } from './RunVariables';

export function RunFileModal({ baseId, steps, tables, variables = [], onClose, onRun }: {
  baseId: string; steps: Step[]; tables: Table[]; onClose: () => void;
  /** 触发器声明的变量：和文件一起填 */
  variables?: AutomationVariable[];
  onRun: (file: AutomationFileInput) => Promise<void>;
}) {
  const [vars, setVars] = useState<Record<string, string>>(() => initialVars(variables));
  const sources = fileInputs(steps);
  const { job, sheet, bindings, columns, missing, busy, error, selectSheet, bind, cancel, upload, run } = useRunFile(baseId, sources);
  const linkedSteps = steps.filter((s) => s.type === 'import_records' &&
    tables.find((t) => t.id === s.config.plan.tableId)?.fields.some((f) =>
      f.type === 'link' && s.config.plan.mappings.some((m) => m.fieldId === f.id)));
  const [linked, setLinked] = useState<Record<string, boolean>>(Object.fromEntries(linkedSteps.map((s) =>
    [s.key, s.type === 'import_records' && s.config.plan.createLinkedRecords])));
  const incomplete = missing || missingRequired(variables, vars).length > 0;
  const start = () => {
    if (incomplete) return;
    void run(({ job, sheet, bindings }) => onRun({
      importId: job.id, sheet, bindings, createLinkedRecords: linked, vars: variables.length ? cleanVars(vars) : undefined,
    }), onClose);
  };
  return <Modal title="上传文件并运行" open onCancel={() => cancel(onClose)} onOk={start}
    okText="运行自动化" confirmLoading={busy} okButtonProps={{ disabled: incomplete }} width={640} destroyOnHidden>
    <div className="flex flex-col gap-3 pt-2" data-flow-upload>
      {variables.length > 0 && <VariablesForm variables={variables} value={vars} onChange={setVars} showErrors />}
      <Upload.Dragger accept=".csv,.tsv,.xlsx" showUploadList={false} disabled={busy}
        beforeUpload={(file) => { void upload(file); return false; }}>
        <p className="text-2xl text-primary"><InboxOutlined /></p>
        <p>{job ? job.fileName + ' · 点击更换' : '点击或拖入 CSV、TSV、XLSX 文件'}</p>
      </Upload.Dragger>
      {job && <>
        <label className="flex flex-col gap-1 text-sm">工作表
          <Select value={sheet} options={job.sheets.map((s) => ({ value: s.index, label: `${s.name} · ${s.rows} 行` }))}
            onChange={(i) => selectSheet(i, job)} />
        </label>
        {sources.length > 0 && <div className="flex flex-col gap-2">
          <div className="font-medium">绑定文件列</div>
          {sources.map((s) => <div key={s} className="grid grid-cols-[minmax(100px,1fr)_20px_minmax(100px,1fr)] gap-2 items-center">
            <Select showSearch optionFilterProp="label" placeholder="选择文件列" value={bindings[s] || undefined}
              options={columns.map((c) => ({ value: c, label: c }))}
              onChange={(v) => bind(s, v)} />
            <span className="text-center text-text-4">→</span><span className="text-sm">{s}</span>
          </div>)}
        </div>}
        {linkedSteps.map((s) => <Checkbox key={s.key} checked={!!linked[s.key]}
          onChange={(e) => setLinked((old) => ({ ...old, [s.key]: e.target.checked }))}>
          {s.name || s.key} · 允许新增不存在的关联记录
        </Checkbox>)}
      </>}
      {error && <Alert type="error" showIcon title={error} />}
    </div>
  </Modal>;
}

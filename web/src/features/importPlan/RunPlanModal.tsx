import { useState } from 'react';
import { Alert, Button, Checkbox, Modal, Select, Steps, Upload } from 'antd';
import { InboxOutlined } from '@ant-design/icons';
import type { Table } from '@/api';
import { useRunFile } from './useRunFile';
import { plansApi, type ImportPlan, type PlanRun } from '@/api/importPlans';
import { fileSources } from './planModel';

export function RunPlanModal({ plan, table, open, onClose, onStarted }: {
  plan: ImportPlan; table?: Table; open: boolean; onClose: () => void; onStarted: (run: PlanRun) => void;
}) {
  const published = plan.published;
  const [createLinkedRecords, setCreateLinkedRecords] = useState(!!published?.createLinkedRecords);
  const sources = published ? fileSources(published) : [];
  const { job, sheet, bindings, columns, missing, busy, error, selectSheet, bind, cancel, upload, run } = useRunFile(plan.baseId, sources);
  const close = () => cancel(onClose);
  const start = () => {
    if (published) void run(({ job, sheet, bindings }) =>
      plansApi.start(plan.id, job.id, sheet, bindings, createLinkedRecords), onStarted);
  };
  const hasLinks = table?.fields.some((f) => f.type === 'link' && published?.mappings.some((m) => m.fieldId === f.id));
  const usesModel = published?.steps.some((s) => s.type === 'llm');
  return <Modal title="运行导入方案" open={open} onCancel={close} width={700} destroyOnHidden
    footer={<div className="flex justify-end gap-2">
      <Button onClick={close} disabled={busy}>取消</Button>
      {job && <Button type="primary" loading={busy} disabled={missing} onClick={() => void start()}>
        {published?.executionMode === 'automatic' ? '处理并自动写入' : '生成预览'}
      </Button>}
    </div>}>
    <div className="flex flex-col gap-4 pt-2">
      <Steps size="small" current={job ? 1 : 0} items={[{ title: '上传文件' }, { title: '核对映射' }, { title: '处理结果' }]} />
      <div className="text-sm text-text-3">{plan.name} · {table?.name ?? '目标表'} · 已发布版本 {plan.version}</div>
      {!job ? <div data-plan-upload><Upload.Dragger accept=".csv,.tsv,.xlsx" showUploadList={false} disabled={busy}
        beforeUpload={(file) => { void upload(file); return false; }}>
        <p className="text-3xl text-primary mb-2"><InboxOutlined /></p>
        <p className="font-medium text-text">点击或拖入文件</p>
        <p className="text-xs text-text-3 mt-1">支持 CSV、TSV 和 XLSX</p>
      </Upload.Dragger></div> : <>
        <div className="flex items-center justify-between gap-2 rounded-lg border border-border bg-panel-2 px-3 py-2">
          <span className="truncate font-medium text-text">{job.fileName}</span>
          <Upload accept=".csv,.tsv,.xlsx" showUploadList={false} disabled={busy} beforeUpload={(file) => { void upload(file); return false; }}>
            <Button size="small" loading={busy}>更换文件</Button>
          </Upload>
        </div>
        <label className="flex flex-col gap-1 text-sm text-text-2">工作表
          <Select value={sheet} options={job.sheets.map((s) => ({ value: s.index, label: `${s.name} · ${s.rows} 行` }))}
            onChange={(i) => selectSheet(i, job)} />
        </label>
        <div className="flex flex-col gap-2">
          <div className="font-medium text-text">核对字段映射</div>
          <div className="text-xs text-text-3">将文件列绑定到方案使用的字段。本次调整仅用于当前运行。</div>
          {sources.map((source) => <div key={source} className="grid grid-cols-[minmax(100px,1fr)_20px_minmax(100px,1fr)] items-center gap-2">
            <Select className="w-full" showSearch optionFilterProp="label" placeholder="选择文件列" value={bindings[source] || undefined} options={columns.map((v) => ({ value: v, label: v }))}
              onChange={(column: string) => bind(source, column)} />
            <span className="text-text-4 text-center">→</span>
            <span className="text-sm text-text-2 truncate">{source}</span>
          </div>)}
        </div>
        {hasLinks && <div className="rounded-lg border border-border bg-panel-2 p-3 flex flex-col gap-1">
          <Checkbox checked={createLinkedRecords} onChange={(e) => setCreateLinkedRecords(e.target.checked)}>允许新增不存在的关联记录</Checkbox>
          <span className="text-xs text-text-3">关闭时，找不到的关联记录会进入待核对。</span>
        </div>}
        {missing && <Alert type="warning" showIcon title="请为每个来源字段选择文件列" />}
        {usesModel && <Alert type="info" showIcon title="此方案会调用模型" description="分类步骤选定的字段将发送到配置的模型服务，可能产生费用。" />}
        {published?.executionMode === 'automatic' && <Alert type="warning" showIcon title="此方案将在处理完成后自动写入" />}
      </>}
      {error && <Alert type="error" showIcon title={error} />}
    </div>
  </Modal>;
}

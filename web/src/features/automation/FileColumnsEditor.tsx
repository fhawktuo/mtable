import { useEffect, useRef, useState } from 'react';
import { Alert, Button, Select, Upload } from 'antd';
import { UploadOutlined } from '@ant-design/icons';
import { errorMessage, http } from '@/api/client';
import { uploadImport, type ImportSheet } from '@/api/imports';

export interface FileSampleConfig {
  baseId: string;
  columns: string[];
  onChange: (columns: string[]) => void;
}

/** 读取样例的表头。临时导入任务解析后立即清理，只保存列名。 */
export function FileColumnsEditor({ baseId, columns, onChange }: FileSampleConfig) {
  const [sheets, setSheets] = useState<ImportSheet[]>([]);
  const [sheet, setSheet] = useState(0);
  const [fileName, setFileName] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const active = useRef(true);
  useEffect(() => { active.current = true; return () => { active.current = false; }; }, []);

  const selectSheet = (index: number, available: ImportSheet[]) => {
    const names = available.find((s) => s.index === index)?.columns.map((c) => c.name) ?? [];
    if (!names.length || names.length > 500 || new Set(names).size !== names.length ||
        names.some((n) => !n.trim() || new TextEncoder().encode(n).length > 200)) {
      setError('请选择有唯一列名的工作表，最多 500 列，每列不超过 200 字节。');
      return;
    }
    setError(''); setSheet(index); onChange(names);
  };
  const upload = async (file: File) => {
    setBusy(true); setError('');
    let jobId: string | null = null;
    try {
      const job = await uploadImport(baseId, file);
      jobId = job.id;
      if (!active.current) return;
      setSheets(job.sheets); setFileName(file.name);
      const first = job.sheets[0];
      if (first) selectSheet(first.index, job.sheets);
      else setError('文件中没有可用的工作表。');
    } catch (e) {
      if (active.current) setError(errorMessage(e));
    } finally {
      if (jobId) await http.delete('/imports/' + jobId).catch(() => {});
      if (active.current) setBusy(false);
    }
  };
  return <div className="flex flex-col gap-2" data-file-columns-editor>
    <div className="flex flex-wrap gap-2">
      <Upload accept=".csv,.tsv,.xlsx" showUploadList={false} disabled={busy}
        beforeUpload={(file) => { void upload(file); return false; }}>
        <Button size="small" icon={<UploadOutlined />} loading={busy}>{columns.length ? '更换样例' : '上传样例读取列名'}</Button>
      </Upload>
      {columns.length > 0 && <Button size="small" type="text" onClick={() => {
        setSheets([]); setFileName(''); setError(''); onChange([]);
      }}>清除样例列</Button>}
    </div>
    {sheets.length > 1 && <Select size="small" value={sheet} onChange={(i) => selectSheet(i, sheets)}
      options={sheets.map((s) => ({ value: s.index, label: s.name }))} />}
    {columns.length > 0 && <div className="text-xs text-text-3" title={columns.join('、')}>
      {fileName ? fileName + ' · ' : ''}{columns.length} 列 · {columns.slice(0, 8).join('、')}{columns.length > 8 ? '…' : ''}
    </div>}
    <div className="text-xs text-text-3">样例只保存列名。运行时仍需上传实际文件，也可直接输入列名。</div>
    {error && <Alert type="error" showIcon title={error} />}
  </div>;
}

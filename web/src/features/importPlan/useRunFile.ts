import { useEffect, useRef, useState } from 'react';
import { errorMessage, http } from '@/api/client';
import { uploadImport, type ImportJob } from '@/api/imports';

interface Selection {
  job: ImportJob;
  sheet: number;
  bindings: Record<string, string>;
}

function discard(id: string) {
  void http.delete('/imports/' + id).catch(() => {});
}

/** 文件自动化和导入方案共用的临时上传。任务、工作表、映射一起替换或清空。 */
export function useRunFile(baseId: string, sources: string[]) {
  const [selection, setSelection] = useState<Selection | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const staged = useRef<string | null>(null);
  const locked = useRef(false);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (staged.current) discard(staged.current);
      staged.current = null;
    };
  }, []);
  const selectSheet = (sheet: number, job: ImportJob) => {
    const names = job.sheets.find((s) => s.index === sheet)?.columns.map((c) => c.name) ?? [];
    const bindings = Object.fromEntries(sources.map((key) => [key, names.includes(key) ? key : '']));
    setSelection({ job, sheet, bindings });
  };
  const bind = (key: string, column: string) => {
    setSelection((s) => s && { ...s, bindings: { ...s.bindings, [key]: column } });
  };
  const clear = () => {
    setError('');
    setSelection(null);
    if (staged.current) discard(staged.current);
    staged.current = null;
  };
  const cancel = (onClose: () => void) => {
    if (locked.current) return;
    clear();
    onClose();
  };
  const upload = async (file: File) => {
    if (locked.current || !mounted.current) return;
    locked.current = true;
    setBusy(true);
    clear();
    try {
      const job = await uploadImport(baseId, file);
      if (!mounted.current) { discard(job.id); return; }
      staged.current = job.id;
      selectSheet(job.sheets[0]?.index ?? 0, job);
    } catch (e) {
      if (mounted.current) setError(errorMessage(e));
    } finally {
      locked.current = false;
      if (mounted.current) setBusy(false);
    }
  };

  const { job, sheet, bindings = {} } = selection ?? {};
  const columns = job?.sheets.find((s) => s.index === sheet)?.columns.map((c) => c.name) ?? [];
  const missing = !job?.sheets.length || sources.some((key) => !bindings[key]);
  const run = async <T>(submit: (s: Selection) => Promise<T>, onDone: (result: T) => void) => {
    if (locked.current || !selection || missing || staged.current !== selection.job.id) return;
    locked.current = true;
    setBusy(true);
    setError('');
    // 运行请求接管文件，期间卸载不能删除正在被消费的任务。
    staged.current = null;
    let result: T;
    try {
      result = await submit(selection);
    } catch (e) {
      if (!mounted.current) { discard(selection.job.id); return; }
      staged.current = selection.job.id;
      setError(errorMessage(e));
      return;
    } finally {
      locked.current = false;
      if (mounted.current) setBusy(false);
    }
    if (!mounted.current) return;
    setSelection(null);
    onDone(result);
  };
  return { job, sheet, bindings, columns, missing, busy, error, selectSheet, bind, cancel, upload, run };
}

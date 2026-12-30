import { useCallback, useEffect, useRef, useState } from 'react';
import { App, Button, Input, Popconfirm, Progress, Select } from 'antd';
import { DeleteOutlined, DownloadOutlined, PlayCircleOutlined, ReloadOutlined, SearchOutlined, StopOutlined, UploadOutlined } from '@ant-design/icons';
import { Link } from 'react-router';
import { errorMessage } from '@/api/client';
import { deleteJob, downloadBlob, downloadExport, listJobs, type Job, type JobStatus } from '@/api/exports';
import type { ImportJob } from '@/api/imports';
import { LoadError, Loading } from '@/components/LoadState';
import { ImportWizard } from '@/features/import/ImportWizard';
import { importLine } from '@/features/import/importModel';
import { useLiveEvent } from '@/features/live/useLive';
import { relativeTime } from '@/features/notification/notificationModel';
import { cn } from '@/shared/cn';
import { JOB_STATUS_LABEL, canCancelJob, canDeleteJob, canDownloadJob, jobLine, progressPercent, statusClass } from './jobsModel';

type JobKind = 'import' | 'export';

export function JobsPanel({ baseId }: { baseId: string }) {
  const { message } = App.useApp();
  const [jobs, setJobs] = useState<Job[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [resume, setResume] = useState<ImportJob | null>(null);
  const [kind, setKind] = useState<JobKind>();
  const [status, setStatus] = useState<JobStatus>();
  const [search, setSearch] = useState('');
  const request = useRef(0);

  const reload = useCallback(async () => {
    const seq = ++request.current;
    setLoading(true);
    try {
      const { items } = await listJobs(baseId);
      if (seq === request.current) { setJobs(items); setError(null); }
    } catch (err) {
      if (seq === request.current) setError(errorMessage(err));
    } finally {
      if (seq === request.current) setLoading(false);
    }
  }, [baseId]);

  useEffect(() => {
    void reload();
    return () => { request.current += 1; };
  }, [reload]);

  useLiveEvent((ev) => {
    if (ev.type === 'ready' || (ev.type === 'jobs.changed' && ev.baseId === baseId)) void reload();
  });

  const download = async (job: Job) => {
    setBusyId(job.id);
    try {
      const file = await downloadExport(job.id);
      downloadBlob(file.blob, file.fileName);
    } catch (err) {
      message.error(`下载失败：${errorMessage(err)}`);
    } finally {
      setBusyId(null);
    }
  };

  const cancelOrDelete = async (job: Job) => {
    setBusyId(job.id);
    try {
      await deleteJob(job);
      message.success(job.status === 'done' ? '文件已删除' : job.status === 'running' && job.jobType === 'import' ? '已请求停止，写完当前这一块就停' : '已取消');
      await reload();
    } catch (err) {
      message.error(errorMessage(err));
    } finally {
      setBusyId(null);
    }
  };

  const filtered = Boolean(kind || status || search.trim());
  const visible = (jobs ?? []).filter((job) =>
    (!kind || job.jobType === kind) && (!status || job.status === status) &&
    (!search.trim() || `${job.fileName} ${job.requestedBy.name ?? ''}`.toLocaleLowerCase().includes(search.trim().toLocaleLowerCase())),
  );

  return (
    <section className="flex flex-col gap-3" aria-label="导入导出任务">
      <div className="flex flex-wrap items-center gap-2">
        <Input prefix={<SearchOutlined />} allowClear placeholder="搜索文件或操作人" value={search} onChange={(e) => setSearch(e.target.value)} style={{ width: 192, maxWidth: '100%' }} aria-label="搜索任务" />
        <Select<JobKind> allowClear placeholder="全部类型" value={kind} onChange={setKind} className="w-32" aria-label="任务类型"
          options={[{ value: 'import', label: '导入' }, { value: 'export', label: '导出' }]} />
        <Select<JobStatus> allowClear placeholder="全部状态" value={status} onChange={setStatus} className="w-32" aria-label="任务状态"
          options={Object.entries(JOB_STATUS_LABEL).map(([value, label]) => ({ value: value as JobStatus, label }))} />
        {filtered && <Button type="text" onClick={() => { setKind(undefined); setStatus(undefined); setSearch(''); }}>清除筛选</Button>}
        <Button icon={<ReloadOutlined />} loading={loading && !!jobs} onClick={() => void reload()} aria-label="刷新任务" />
      </div>
      {error ? <LoadError message={error} onRetry={() => void reload()} /> : !jobs ? <Loading /> : (
        <>
          <p className="text-xs text-text-3">显示最近最多 50 个任务 · {visible.length} 个</p>
          <div className="rounded-xl border border-border bg-panel" data-jobs-list>
            {visible.length === 0 ? (
              <div className="px-4 py-10 text-center text-sm text-text-3" data-jobs-empty>
                <span className="size-12 rounded-xl bg-panel-2 text-xl text-text-3 inline-flex items-center justify-center mb-3" aria-hidden><UploadOutlined /></span>
                <div>{filtered ? '没有符合筛选条件的任务。' : <>还没有导入或导出任务。<br />到表格工具栏开始导入或导出。</>}</div>
              </div>
            ) : visible.map((job) => {
              const isImport = job.jobType === 'import';
              const percent = job.status === 'running' ? progressPercent(job.progress) : null;
              const busy = busyId === job.id;
              const line = isImport ? importLine(job) : jobLine(job);
              return (
                <div key={job.id} className="flex flex-wrap items-center gap-3 px-4 py-3 border-b border-border last:border-b-0" data-job={job.id} data-job-status={job.status}>
                  <span className={cn('size-8 rounded-md flex items-center justify-center shrink-0', isImport ? 'bg-panel-3 text-text-2' : 'bg-primary-weak text-primary')}>
                    {isImport ? <UploadOutlined /> : <DownloadOutlined />}
                  </span>
                  <div className="flex-1 min-w-40">
                    <div className="flex flex-wrap items-center gap-2 text-sm text-text">
                      <span className="break-all font-medium" data-job-name>{job.fileName}</span>
                      <span className="text-xs text-text-3">{isImport ? '导入' : '导出'}</span>
                      <span className={cn('text-xs', statusClass(job.status))} data-job-status-label>{JOB_STATUS_LABEL[job.status]}</span>
                    </div>
                    {percent !== null && <Progress percent={percent} size="small" showInfo={false} className="!m-0 mt-1" />}
                    <div className="text-xs text-text-3 break-words">
                      {line || relativeTime(job.createdAt)}
                      {line ? ` · ${relativeTime(job.createdAt)}` : ''}
                      {job.requestedBy.name ? ` · ${job.requestedBy.name}` : ''}
                      {job.tableId && job.viewId && <> · <Link to={`/bases/${job.baseId}/${job.tableId}/${job.viewId}`} className="hover:text-text">打开视图</Link></>}
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-1">
                    {canDownloadJob(job) && <Button size="small" icon={<DownloadOutlined />} loading={busy} onClick={() => void download(job)} data-job-download>下载</Button>}
                    {isImport && job.status === 'analyzed' && <Button size="small" icon={<PlayCircleOutlined />} onClick={() => setResume(job as ImportJob)} data-job-resume>继续映射</Button>}
                    {canCancelJob(job) && <Button size="small" type="text" icon={<StopOutlined />} loading={busy} onClick={() => void cancelOrDelete(job)} data-job-cancel>取消</Button>}
                    {(canDeleteJob(job) || (isImport && job.status === 'done' && !job.fileDeletedAt)) && (
                      <Popconfirm title="删除任务文件？" description="任务记录会保留，文件删除后无法下载。" okText="删除文件" cancelText="取消" okButtonProps={{ danger: true }} onConfirm={() => void cancelOrDelete(job)}>
                        <Button size="small" type="text" danger icon={<DeleteOutlined />} loading={busy} data-job-delete>删除文件</Button>
                      </Popconfirm>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </>
      )}
      {resume && <ImportWizard baseId={baseId} initialJob={resume} onClose={() => { setResume(null); void reload(); }} />}
    </section>
  );
}

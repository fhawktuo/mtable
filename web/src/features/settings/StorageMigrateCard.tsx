import { useState } from 'react';
import { Alert, App, Button, Progress } from 'antd';
import { errorMessage } from '@/api/client';
import { cancelStorageJob, listStorageJobs, startCleanup, startMigrate, type SettingsOut, type StorageBackend, type StorageJob } from '@/api/settings';
import { useResource } from '@/app/useResource';
import { JOB_STATUS_LABEL, canCancelJob, progressPercent, statusClass } from '@/features/export/jobsModel';
import { relativeTime } from '@/features/notification/notificationModel';
import { useLiveEvent } from '@/features/live/useLive';
import { cn } from '@/shared/cn';
import { BACKEND_LABEL, storageIssue, storageJobLine, storageJobTitle } from './storageJobsModel';

/** 存储页签的「迁移 / 切换 / 清理」（合同 API-M9 §2.4）：先把文件拷到另一个后端（后台任务，有进度、能取消），
 *  确认没问题再切换（立即生效）；旧后端上的文件最后手动清理（高影响，要确认）。 */
export function StorageMigrateCard({
  out,
  canEdit,
  dirty,
  onSwitch,
}: {
  out: SettingsOut;
  canEdit: boolean;
  /** 表单有没保存的改动：切换会连带保存，所以先不让切 */
  dirty: boolean;
  /** 切到另一个后端：直接保存（不用再点保存条）；成功返回 true */
  onSwitch: (backend: StorageBackend) => Promise<boolean>;
}) {
  const { message, modal } = App.useApp();
  const jobs = useResource(() => listStorageJobs(), []);
  const [busy, setBusy] = useState(false);
  const running = jobs.data?.items.find((j) => canCancelJob(j)) ?? null;

  // 系统任务的进度走 jobs.changed（baseId 为 null）；切换后另一个后端变了，列表里的「当前」也跟着变
  useLiveEvent((ev) => {
    if (ev.type === 'ready' || (ev.type === 'jobs.changed' && ev.baseId === null) || ev.type === 'settings.changed') void jobs.reload();
  });

  const other = out.otherStorage;
  const otherLabel = BACKEND_LABEL[out.otherBackend];
  const migration = jobs.data?.items.find((j) => j.jobType === 'storageMigrate' &&
    j.fileName === other + ' → ' + out.activeStorage && !(j.status === 'cancelled' && !j.startedAt));
  const unsafeCleanup = !!migration && (migration.status !== 'done' || !!storageIssue(migration));
  const locked = !canEdit || busy || dirty || running !== null;

  const run = async (start: () => Promise<StorageJob>, okText: string) => {
    setBusy(true);
    try {
      await start();
      message.success(okText);
      await jobs.reload();
    } catch (err) {
      message.error(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const migrate = () =>
    modal.confirm({
      title: `把文件拷到 ${other}`,
      content: `从 ${out.activeStorage} 拷到 ${other}。在后台跑，不影响使用；拷完不会自动切换，确认没问题后再切。`,
      okText: '开始迁移',
      onOk: () => run(() => startMigrate(out.doc.storage.backend, out.version), '已开始迁移'),
    });

  const switchTo = () =>
    modal.confirm({
      title: `切换到 ${otherLabel}`,
      content: `切换后新上传的文件写到 ${other}，立即生效，不用重启。确认 ${other} 上的文件已经拷好了？`,
      okText: '切换',
      onOk: async () => {
        setBusy(true);
        try {
          if (await onSwitch(out.otherBackend)) message.success(`已切换到 ${otherLabel}`);
        } finally {
          setBusy(false);
        }
      },
    });

  const cleanup = () =>
    modal.confirm({
      title: `清理 ${other} 上的全部文件`,
      content: `会删掉 ${other} 上的所有文件，删了找不回来。只有已经切换走、确认那边不再需要了才清理。`,
      okText: '清理',
      okButtonProps: { danger: true },
      onOk: () => run(() => startCleanup(out.otherBackend, out.version), '已开始清理'),
    });

  const cancel = async (job: StorageJob) => {
    try {
      await cancelStorageJob(job.id);
      await jobs.reload();
    } catch (err) {
      message.error(errorMessage(err));
    }
  };

  const items = jobs.data?.items.slice(0, 5) ?? [];
  const percent = running ? progressPercent(running.progress) : null;

  return (
    <section className="min-w-0 rounded-lg border border-border bg-panel p-4 flex flex-col gap-3 [overflow-wrap:anywhere]" data-settings-migrate-card>
      <div>
        <h2 className="text-sm font-medium text-text">迁移与切换</h2>
        <p className="text-xs text-text-3 mt-0.5">当前生效 <span className="font-mono text-text-2">{out.activeStorage}</span> → 另一个 <span className="font-mono text-text-2" data-settings-other-storage>{other ?? '（还没配好）'}</span></p>
        {out.otherStorageError && (
          <Alert type="info" showIcon className="mt-2" message={out.otherStorageError} description="先把另一个后端的参数填好、保存，再迁移。" data-settings-other-storage-error />
        )}
      </div>
      <div className="flex flex-wrap gap-2">
        <Button onClick={migrate} disabled={locked || !other} data-settings-migrate-btn>
          开始迁移
        </Button>
        <Button onClick={switchTo} disabled={locked || !other} data-settings-switch-btn>
          切换到{otherLabel}
        </Button>
        <Button danger onClick={cleanup} disabled={locked || !other || !jobs.data || unsafeCleanup} data-settings-cleanup-btn>
          清理{otherLabel}上的文件
        </Button>
      </div>
      {unsafeCleanup && !running && <Alert type="warning" showIcon message="最近一次迁移未成功，请重新迁移并核对文件后再清理。" />}
      {dirty && canEdit && <p className="text-xs text-text-3">表单有没保存的改动：先保存或放弃，再迁移 / 切换。</p>}
      {running && (
        <div className="flex flex-col gap-1.5 rounded-md bg-panel-2 p-3" data-settings-storage-job-running={running.id}>
          <div className="flex items-center justify-between gap-3 text-sm">
            <span className={cn('font-medium', statusClass(running.status))}>
              {storageJobTitle(running)} · {JOB_STATUS_LABEL[running.status]}
            </span>
            <Button size="small" disabled={!canEdit} onClick={() => void cancel(running)} data-settings-storage-job-cancel>
              取消
            </Button>
          </div>
          {percent !== null && <Progress percent={percent} size="small" showInfo={false} className="!m-0" />}
          <span className="text-xs text-text-2">{storageJobLine(running)}</span>
        </div>
      )}
      {jobs.error && <Alert type="error" showIcon message={jobs.error} />}
      {items.length > 0 && (
        <ul className="flex flex-col gap-2" data-settings-storage-jobs>
          {items.map((j) => (
            <li key={j.id} className="flex flex-col gap-0.5 text-xs" data-storage-job={j.id} data-status={j.status}>
              <span className={cn('font-medium', statusClass(storageIssue(j) ? 'failed' : j.status))}>
                {storageJobTitle(j)} · {storageIssue(j) ?? JOB_STATUS_LABEL[j.status]} · {relativeTime(j.createdAt)}
              </span>
              <span className="text-text-3 break-all">{j.fileName}</span>
              {!!j.errors?.length && <details><summary>查看失败文件</summary>
                {j.errors.map((e) => <p key={e.key} className="break-all">{e.key} · {e.error}</p>)}
              </details>}
              <span className="text-text-2 break-all">{storageJobLine(j)}</span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

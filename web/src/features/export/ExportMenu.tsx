import { useState } from 'react';
import { App, Button, Checkbox, Radio } from 'antd';
import { DownloadOutlined } from '@ant-design/icons';
import { useNavigate } from 'react-router';
import { ApiError, errorMessage } from '@/api/client';
import { downloadBlob, requestExport, type ExportFields, type ExportFormat, type ExportRequest } from '@/api/exports';
import type { FilterGroup, SortItem } from '@/api/types';
import { PanelFooter, ToolDropdown } from '@/features/filter/ToolDropdown';
import { exportedMessage } from './jobsModel';

/** 导出什么：哪张表的哪个视图，以及当前看到的筛选 / 排序 */
export interface ExportSource {
  baseId: string;
  viewId: string;
  /** 当前看到的筛选（网格是未保存的临时条件）；不传 = 用视图保存的 */
  filter?: FilterGroup | null;
  /** 当前看到的排序；不传 = 用视图保存的 */
  sort?: SortItem[];
  /** 日历视图当前可见的日期段（闭区间）。传了才出现「iCalendar (.ics)」；默认导出这一段，可改 */
  calendar?: { from: string; to: string };
}

export const jobsPath = (baseId: string): string => `/bases/${baseId}/settings/import-export`;

/**
 * 工具栏的「导出」（合同 API-M5 §2、§2.3、§6）：
 * CSV 一万行以内立刻下载；Excel 或更多行转后台，做完在通知里告诉你。
 * 拿到 413 EXPORT_TOO_LARGE 自动改异步再发一次。
 * 日历视图多一个 iCalendar (.ics)：按时间范围导出事件（默认当前可见段，就地改区间）。
 */
export function ExportMenu({ source }: { source: ExportSource }) {
  const { message } = App.useApp();
  const navigate = useNavigate();
  const [open, setOpen] = useState(false);
  const [format, setFormat] = useState<ExportFormat>('csv');
  const [fields, setFields] = useState<ExportFields>('visible');
  const [follow, setFollow] = useState(true);
  const [busy, setBusy] = useState(false);
  const calendar = source.calendar;
  const [range, setRange] = useState(() => ({ from: calendar?.from ?? '', to: calendar?.to ?? '' }));

  const filter = source.filter ?? null;
  const sort = source.sort ?? [];
  const isIcs = format === 'ics';
  const hasQuery = isIcs ? filter !== null : filter !== null || sort.length > 0;

  // 每次打开都回到当前可见的日期段；用户在面板里改过的区间只在这一次打开里有效
  const onOpenChange = (next: boolean) => {
    if (next && calendar) setRange({ from: calendar.from, to: calendar.to });
    setOpen(next);
  };

  // 勾着：把当前条件原样发过去（null / [] = 明确不用）；没给条件就不传，服务端用视图保存的
  const buildInput = (runAsync = false): ExportRequest => {
    const base: ExportRequest = isIcs ? { format, from: range.from, to: range.to, async: runAsync || undefined } : { format, fields, async: runAsync || undefined };
    if (!follow || source.filter !== undefined) base.filter = follow ? filter : null;
    // .ics 的顺序由时间定，排序条件不参与
    if (!isIcs && (!follow || source.sort !== undefined)) base.sort = follow ? sort : [];
    return base;
  };

  const handedOff = () => {
    setOpen(false);
    message.open({
      type: 'info',
      duration: 6,
      content: (
        <span>
          数据较多，转后台处理，完成后通知你。
          <Button type="link" size="small" className="px-1" onClick={() => navigate(jobsPath(source.baseId))}>
            查看任务
          </Button>
        </span>
      ),
    });
  };

  const run = async () => {
    if (isIcs && (!range.from || !range.to)) {
      message.warning('请选择要导出的时间范围');
      return;
    }
    if (isIcs && range.from > range.to) {
      message.warning('开始日期不能晚于结束日期');
      return;
    }
    setBusy(true);
    try {
      const outcome = await requestExport(source.viewId, buildInput());
      if (outcome.kind === 'file') {
        downloadBlob(outcome.file.blob, outcome.file.fileName);
        message.success(exportedMessage(format, outcome.file.rows, outcome.file.skipped));
        setOpen(false);
      } else {
        handedOff();
      }
      return;
    } catch (err) {
      // .ics 单个 92 天窗口就超过条数上限：转后台也一样失败，直接把服务端的原因告诉用户
      const details = err instanceof ApiError && typeof err.details === 'object' && err.details !== null ? (err.details as { reason?: string }) : null;
      const windowLimit = format === 'ics' && details?.reason === 'window';
      if (err instanceof ApiError && err.code === 'EXPORT_TOO_LARGE' && !windowLimit) {
        try {
          await requestExport(source.viewId, buildInput(true));
          handedOff();
        } catch (again) {
          message.error(errorMessage(again));
        }
        return;
      }
      message.error(`导出失败：${errorMessage(err)}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <ToolDropdown
      open={open}
      onOpenChange={onOpenChange}
      icon={<DownloadOutlined />}
      label="导出"
      width={320}
      panel={
        <div className="px-3 py-2 flex flex-col gap-3" data-export-panel>
          <div>
            <div className="mb-1.5 text-xs text-text-3">格式</div>
            <Radio.Group
              size="small"
              value={format}
              onChange={(ev) => setFormat(ev.target.value)}
              options={[
                { label: 'CSV', value: 'csv' },
                { label: 'Excel（XLSX）', value: 'xlsx' },
                ...(calendar ? [{ label: 'iCalendar (.ics)', value: 'ics' }] : []),
              ]}
            />
          </div>
          {isIcs ? (
            <div>
              <div className="mb-1.5 text-xs text-text-3">时间范围</div>
              <label className="flex items-center gap-1 text-xs text-text-2" data-export-range>
                从
                <input
                  type="date"
                  aria-label="导出开始日期"
                  value={range.from}
                  onChange={(ev) => setRange((r) => ({ ...r, from: ev.target.value }))}
                  className="rounded border border-border bg-panel px-2 py-1 text-text"
                  data-export-from
                />
                到
                <input
                  type="date"
                  aria-label="导出结束日期"
                  value={range.to}
                  onChange={(ev) => setRange((r) => ({ ...r, to: ev.target.value }))}
                  className="rounded border border-border bg-panel px-2 py-1 text-text"
                  data-export-to
                />
              </label>
            </div>
          ) : (
            <div>
              <div className="mb-1.5 text-xs text-text-3">导出哪些字段</div>
              <Radio.Group
                size="small"
                value={fields}
                onChange={(ev) => setFields(ev.target.value)}
                options={[
                  { label: '仅当前视图可见的', value: 'visible' },
                  { label: '全部字段', value: 'all' },
                ]}
              />
            </div>
          )}
          {hasQuery ? (
            <Checkbox checked={follow} onChange={(ev) => setFollow(ev.target.checked)}>
              {isIcs ? '带上当前的筛选' : '带上当前的筛选和排序'}
            </Checkbox>
          ) : null}
          <div className="text-xs text-text-3">
            {isIcs
              ? '按时间范围导出日历（可导入 Outlook、Apple 日历、Google 日历）；标题不可见或为空的事件会跳过，并在完成后提示条数。'
              : format === 'csv'
                ? '可同步导出的 CSV 会立即下载，超出限制的任务转后台处理。'
                : 'Excel 在后台生成，做完在通知里告诉你。'}
            文件可在保留期内到「导入导出」重新下载。
          </div>
          <PanelFooter
            right={
              <>
                <Button size="small" onClick={() => setOpen(false)}>
                  取消
                </Button>
                <Button size="small" type="primary" loading={busy} onClick={() => void run()} data-export-run>
                  导出
                </Button>
              </>
            }
          />
        </div>
      }
    />
  );
}

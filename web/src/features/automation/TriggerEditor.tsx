import type { ReactNode } from 'react';
import { Button, Checkbox, Input, InputNumber, Segmented, Select, TimePicker } from 'antd';
import dayjs from 'dayjs';
import { DeleteOutlined, PlusOutlined } from '@ant-design/icons';
import type { AutomationVariable, FilterGroup, Table, Trigger } from '@/api';
import { WidgetFilterEditor } from '@/features/dashboard/WidgetFilterEditor';
import { MAX_DAYS_BEFORE, MAX_VARIABLES, TRIGGER_META, TRIGGER_TYPES, WEEKDAY_LABELS, cfg, defaultTrigger, triggerVariables, type DraftIssue, notAssignable } from './automationModel';
import { FileColumnsEditor, type FileSampleConfig } from './FileColumnsEditor';
import { WebhookTriggerEditor } from './WebhookTriggerEditor';

const TIME_RE = /^\d{2}:\d{2}$/;
const baseTime = (t: unknown) => (typeof t === 'string' && TIME_RE.test(t) ? t : '09:00');
/** TimePicker 只要时分；固定挂在一个无关紧要的日期上 */
const toDay = (t: unknown) => {
  const s = baseTime(t);
  return dayjs().year(2000).month(0).date(1).hour(Number(s.slice(0, 2))).minute(Number(s.slice(3))).second(0).millisecond(0);
};

export function Label({ children, optional }: { children: ReactNode; optional?: boolean }) {
  return (
    <div className="mt-config-label">
      {children}
      {optional ? <span className="font-normal text-text-3">（可选）</span> : null}
    </div>
  );
}

function Note({ children }: { children: ReactNode }) {
  return <div className="text-xs text-text-3">{children}</div>;
}

/** 手动 / 文件上传触发器声明的运行时变量：立即运行时填写，步骤里用 {{vars.变量名}} 引用 */
function VariablesEditor({ variables, issue, onChange }: {
  variables: AutomationVariable[]; issue: DraftIssue | null; onChange: (next: AutomationVariable[]) => void;
}) {
  const at = (path: string) => (issue?.path === path ? issue.message : null);
  const set = (i: number, patch: Partial<AutomationVariable>) => onChange(variables.map((v, j) => (j === i ? { ...v, ...patch } : v)));
  return <div className="flex flex-col gap-2" data-trigger-variables>
    <Label optional>运行时要填的变量</Label>
    <Note>立即运行时填写这些值；步骤的条件值、分类值、固定值里用 {'{{vars.变量名}}'} 引用，模板输入框里也能直接插入。</Note>
    {variables.map((v, i) => <div key={i} className="rounded-lg bg-panel-2 border border-border p-3 flex flex-col gap-2" data-trigger-variable>
      <div className="mt-variable-fields grid grid-cols-1 gap-2">
        <div>
          <Label>变量名</Label>
          <Input value={v.key} placeholder="例如 A" status={at(`trigger.config.variables[${i}].key`) ? 'error' : undefined}
            onChange={(e) => set(i, { key: e.target.value })} />
        </div>
        <div>
          <Label optional>说明</Label>
          <Input value={v.description ?? ''} maxLength={200} placeholder="告诉运行的人填什么"
            onChange={(e) => set(i, { description: e.target.value || undefined })} />
        </div>
      </div>
      {at(`trigger.config.variables[${i}].key`) && <div className="text-xs text-danger">{at(`trigger.config.variables[${i}].key`)}</div>}
      <div className="flex items-center gap-3 flex-wrap">
        <Checkbox checked={!!v.required} onChange={(e) => set(i, { required: e.target.checked })}>必填</Checkbox>
        <Input className="flex-1 min-w-40" value={v.default ?? ''} maxLength={1000} placeholder="默认值（可选）"
          onChange={(e) => set(i, { default: e.target.value || undefined })} />
        <Button type="text" danger icon={<DeleteOutlined />} aria-label="删除变量" onClick={() => onChange(variables.filter((_, j) => j !== i))} />
      </div>
    </div>)}
    {variables.length < MAX_VARIABLES && <Button type="dashed" size="small" className="self-start" icon={<PlusOutlined />} data-add-variable
      onClick={() => onChange([...variables, { key: '' }])}>添加变量</Button>}
  </div>;
}

/** 触发器：先选什么时候触发，再按类型给配置项 */
export function TriggerEditor({ trigger, table, onChange, issue, nextRun, fileSample }: {
  trigger: Trigger;
  table: Table | null;
  onChange: (next: Trigger) => void;
  issue: DraftIssue | null;
  /** 线上的「下次运行」：服务端按已发布的触发器算；草稿里的触发器改了就对不上，用 stale 提示 */
  nextRun: { at: string | null; active: boolean; hasDraft: boolean; stale: boolean } | null;
  fileSample?: FileSampleConfig;
}) {
  const fields = table?.fields ?? [];
  const valued = fields.filter((f) => !notAssignable(f));
  const c = cfg(trigger);
  const set = (patch: Record<string, unknown>) => onChange({ ...trigger, config: { ...c, ...patch } } as unknown as Trigger);
  const at = (path: string) => (issue?.path === path ? issue.message : null);

  const conditionEditor = (optional: boolean) => (
    <div>
      <Label optional={optional}>满足条件才触发</Label>
      <WidgetFilterEditor key={trigger.type} fields={valued} filter={(c.condition as FilterGroup | null) ?? null} onChange={(next) => set({ condition: next })} />
      {at('trigger.config.condition') ? <div className="mt-1 text-xs text-danger">{at('trigger.config.condition')}</div> : null}
    </div>
  );

  const timePicker = (path: string) => (
    <>
      <TimePicker
        format="HH:mm"
        minuteStep={5}
        allowClear={false}
        value={toDay(c.time)}
        status={at(path) ? 'error' : undefined}
        onChange={(d) => set({ time: d ? d.format('HH:mm') : '09:00' })}
      />
      {at(path) ? <div className="mt-1 text-xs text-danger">{at(path)}</div> : null}
    </>
  );

  let config: ReactNode = null;
  switch (trigger.type) {
    case 'manual':
    case 'file_uploaded': {
      // 变量清空时把键去掉，存库形状和没声明过一样
      const setVariables = (variables: AutomationVariable[]) => {
        const next: Record<string, unknown> = { ...c };
        if (variables.length) next.variables = variables; else delete next.variables;
        onChange({ ...trigger, config: next } as unknown as Trigger);
      };
      const variables = <VariablesEditor variables={triggerVariables(trigger)} issue={issue} onChange={setVariables} />;
      config = trigger.type === 'manual'
        ? <><Note>点击「立即运行」时执行，不需要记录。{triggerVariables(trigger).length ? '运行前会先让用户填写下面的变量。' : ''}</Note>{variables}</>
        : <><Note>立即运行时上传 CSV、TSV 或 XLSX。选择工作表后，文件行将作为数据节点的输入。</Note>
            {fileSample && <FileColumnsEditor {...fileSample} />}{variables}</>;
      break;
    }
    case 'record_deleted':
      config = <><Note>条件和记录变量均使用删除前的值。不能更新已删除的触发记录。</Note>{conditionEditor(true)}</>;
      break;
    case 'record_created':
      config = conditionEditor(true);
      break;
    case 'record_updated':
      config = (
        <>
          <div>
            <Label optional>只看这几个字段的变化</Label>
            <Select
              mode="multiple"
              allowClear
              className="w-full"
              value={(c.watchFieldIds as string[] | null) ?? []}
              options={valued.map((f) => ({ value: f.id, label: f.name }))}
              placeholder="不选 = 任何字段变化都触发"
              onChange={(ids: string[]) => set({ watchFieldIds: ids.length ? ids : null })}
            />
          </div>
          {conditionEditor(true)}
        </>
      );
      break;
    case 'record_enters_condition':
      config = conditionEditor(false);
      break;
    case 'schedule':
      config = (
        <div className="mt-automation-three grid grid-cols-1 gap-3">
          <div>
            <Label>频率</Label>
            {/* 换频率时把不属于它的 weekday / monthDay 去掉（服务端不许带） */}
            <Segmented
              value={c.every}
              options={[{ value: 'day', label: '每天' }, { value: 'week', label: '每周' }, { value: 'month', label: '每月' }]}
              onChange={(every) => set({ every, weekday: undefined, monthDay: undefined })}
            />
          </div>
          {c.every === 'week' ? (
            <div>
              <Label>星期</Label>
              <Select className="w-full" value={typeof c.weekday === 'number' ? c.weekday : null} options={[1, 2, 3, 4, 5, 6, 7].map((i) => ({ value: i, label: WEEKDAY_LABELS[i] }))} onChange={(weekday) => set({ weekday })} placeholder="选一天" />
            </div>
          ) : null}
          {c.every === 'month' ? (
            <div>
              <Label>几号</Label>
              <InputNumber min={1} max={28} precision={0} className="w-full" value={typeof c.monthDay === 'number' ? c.monthDay : null} onChange={(v) => set({ monthDay: typeof v === 'number' ? v : 1 })} />
            </div>
          ) : null}
          <div>
            <Label>几点</Label>
            {timePicker('trigger.config.time')}
            <Note>按服务端时区</Note>
          </div>
        </div>
      );
      break;
    case 'form_submitted': {
      const forms = table?.views.filter((v) => v.type === 'form') ?? [];
      config = forms.length ? (
        <div>
          <Label>表单视图</Label>
          <Select className="w-full" value={c.viewId} options={forms.map((v) => ({ value: v.id, label: v.name }))} onChange={(viewId) => set({ viewId })} />
        </div>
      ) : (
        <Note>这张表还没有表单视图。先给这张表加一个「表单」视图，再来绑定。</Note>
      );
      break;
    }
    case 'button_clicked': {
      const buttons = fields.filter((f) => f.type === 'button');
      config = buttons.length ? (
        <div>
          <Label>哪个按钮</Label>
          <Select className="w-full" value={c.fieldId} options={buttons.map((f) => ({ value: f.id, label: f.options?.label ?? f.name }))} onChange={(fieldId) => set({ fieldId })} />
          <Note>记得回到字段配置里把这个按钮绑到本自动化。</Note>
        </div>
      ) : (
        <Note>这张表还没有按钮字段。先加一个「按钮」类型的字段，再来绑定。</Note>
      );
      break;
    }
    case 'relative_date': {
      const dates = fields.filter((f) => f.type === 'date' || f.type === 'dateTime');
      config = (
        <div className="mt-automation-three grid grid-cols-1 gap-3">
          <div>
            <Label>日期字段</Label>
            <Select className="w-full" value={dates.some((f) => f.id === c.fieldId) ? c.fieldId : undefined} options={dates.map((f) => ({ value: f.id, label: f.name }))} onChange={(fieldId) => set({ fieldId })} placeholder="选一个日期字段" status={at('trigger.config.fieldId') ? 'error' : undefined} />
            {at('trigger.config.fieldId') ? <div className="mt-1 text-xs text-danger">{at('trigger.config.fieldId')}</div> : null}
          </div>
          <div>
            <Label>提前几天</Label>
            <InputNumber min={0} max={MAX_DAYS_BEFORE} precision={0} className="w-full" value={typeof c.daysBefore === 'number' ? c.daysBefore : null} onChange={(v) => set({ daysBefore: typeof v === 'number' ? v : 0 })} status={at('trigger.config.daysBefore') ? 'error' : undefined} />
            {at('trigger.config.daysBefore') ? <div className="mt-1 text-xs text-danger">{at('trigger.config.daysBefore')}</div> : null}
          </div>
          <div>
            <Label>几点提醒</Label>
            {timePicker('trigger.config.time')}
          </div>
        </div>
      );
      break;
    }
    case 'webhook_received':
      config = <WebhookTriggerEditor trigger={trigger} issue={issue} onChange={onChange} />;
      break;
  }

  return (
    <div className="mt-trigger-editor flex flex-col gap-3">
      <div className="flex flex-col gap-2">
        <div>
          <Label>什么时候触发</Label>
          <Select className="w-full" value={trigger.type} options={TRIGGER_TYPES.map((t) => ({ value: t, label: TRIGGER_META[t].label }))} onChange={(type) => table && onChange(defaultTrigger(type, table))} data-trigger-type />
        </div>
        <Note>{TRIGGER_META[trigger.type].hint}</Note>
      </div>
      {config}
      {nextRun && (trigger.type === 'schedule' || trigger.type === 'relative_date') ? (
        <div data-next-run className="text-xs text-text-4">
          {!nextRun.active
            ? '启用后才会按时触发'
            : nextRun.stale
              ? '触发器改了：保存并发布后重算下次运行'
              : nextRun.hasDraft
                ? '有草稿：发布后按新的触发器重算下次运行'
                : nextRun.at
                  ? `下次运行：${dayjs(nextRun.at).format('YYYY-MM-DD HH:mm')}（按你设备的时区）`
                  : '发布后开始按时触发'}
        </div>
      ) : null}
    </div>
  );
}

import { Alert, Modal } from 'antd';
import type { CellValue, Field, RecordItem } from '@/api/types';
import { displayText } from '@/shared/format';
import { LinkChips } from '@/features/link/LinkChips';
import { linkIdsOf } from '@/features/link/linkModel';

export interface ConflictState {
  record: RecordItem;
  field: Field;
  /** 我方要写入的值 */
  value: CellValue;
  current: RecordItem;
  currentVersion: number;
}

/** 409 WRITE_CONFLICT：「该记录已被他人修改」→ 重新载入 / 覆盖 */
export function ConflictModal({ state, timeZone, onReload, onOverwrite, overwriting }: {
  state: ConflictState | null;
  timeZone: string;
  onReload: () => void;
  onOverwrite: () => void;
  overwriting: boolean;
}) {
  const valueText = (value: CellValue) => state?.field.type === 'link' && linkIdsOf(value).length
    ? <LinkChips field={state.field} value={value} />
    : state ? displayText(state.field, value, timeZone) || '（空）' : '';
  const mine = state ? valueText(state.value) : '';
  const theirs = state ? valueText(state.current.data[state.field.id] ?? null) : '';
  return (
    <Modal
      open={state !== null}
      title="该记录已被他人修改"
      onCancel={onReload}
      footer={[
        <button key="reload" type="button" className="h-7 px-3 rounded-md border border-border-2 text-text bg-panel hover:bg-panel-2 cursor-pointer" onClick={onReload}>
          重新载入
        </button>,
        <button key="overwrite" type="button" disabled={overwriting} className="h-7 px-3 rounded-md bg-primary text-on-color hover:bg-primary-hover cursor-pointer disabled:opacity-60" onClick={onOverwrite}>
          {overwriting ? '覆盖中…' : '覆盖'}
        </button>,
      ]}
      destroyOnHidden
    >
      <Alert type="warning" showIcon title={`「${state?.field.name ?? ''}」字段在别处已被修改，请选择以谁的为准。`} className="mb-3" />
      {state && (
        <div className="text-sm flex flex-col gap-1.5">
          <div className="flex gap-2">
            <span className="w-16 text-text-3 shrink-0">你的修改</span>
            <span className="mt-ellipsis">{mine}</span>
          </div>
          <div className="flex gap-2">
            <span className="w-16 text-text-3 shrink-0">当前值</span>
            <span className="mt-ellipsis">{theirs}</span>
          </div>
          <div className="text-xs text-text-3 mt-1">「重新载入」放弃你的修改并显示最新内容；「覆盖」以你的修改为准。</div>
        </div>
      )}
    </Modal>
  );
}

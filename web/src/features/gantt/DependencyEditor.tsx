import { useEffect, useState } from 'react';
import { App, InputNumber, Select } from 'antd';
import type { DependencyConflict, DependencyEdge, DependencyKind } from '@/api/types-m2-views';
import { resetDependency, updateDependency } from '@/api/views';
import { errorMessage } from '@/api/client';
import { DEPENDENCY_KINDS, MAX_LAG_DAYS, dependencyKindLabel, describeConflict } from '@/shared/dependencies';

export interface DependencyEditorProps {
  viewId: string;
  edge: DependencyEdge;
  /** 服务端算出的冲突（有就显示说明；只提示，不改期） */
  conflict: DependencyConflict | null;
  fromTitle: string;
  toTitle: string;
  /** 面板左上角（内容坐标，放在行区里） */
  x: number;
  y: number;
  /** 行区宽高，用来把面板夹在可见范围内 */
  bounds: { width: number; height: number };
  onClose: () => void;
  /** 改好了：父组件重取连线 */
  onSaved: () => void;
}

const PANEL_W = 280;

/** 甘特连线上的就地编辑：改类型 / 缓冲，或恢复默认 FS / 0。接口拒绝时提示并把草稿恢复成原值。 */
export function DependencyEditor({ viewId, edge, conflict, fromTitle, toTitle, x, y, bounds, onClose, onSaved }: DependencyEditorProps) {
  const { message } = App.useApp();
  const [kind, setKind] = useState<DependencyKind>(edge.kind);
  const [lagDays, setLagDays] = useState<number>(edge.lagDays);
  const [busy, setBusy] = useState(false);
  // 父组件重取后 edge 换了新对象：草稿跟着回到服务端的值
  useEffect(() => {
    setKind(edge.kind);
    setLagDays(edge.lagDays);
  }, [edge.kind, edge.lagDays]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  const run = async (work: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await work();
      onSaved();
    } catch (err) {
      message.error(`保存失败：${errorMessage(err)}`);
      setKind(edge.kind);
      setLagDays(edge.lagDays);
    } finally {
      setBusy(false);
    }
  };

  const left = Math.min(Math.max(8, x - PANEL_W / 2), Math.max(8, bounds.width - PANEL_W - 8));
  const top = Math.min(Math.max(8, y + 12), Math.max(8, bounds.height - 150));

  return (
    <>
      {/* 点外面关掉：盖在行区上的一层透明 */}
      <div className="absolute inset-0 z-[19]" onClick={onClose} data-dep-editor-outside />
      <div
        className="absolute z-20 rounded-lg border border-border bg-panel shadow-lg p-3 flex flex-col gap-2 text-sm"
        style={{ left, top, width: PANEL_W }}
        data-dep-editor
        onClick={(e) => e.stopPropagation()}
      >
        <div className="text-xs text-text-3 truncate">
          前置 <span className="text-text">{fromTitle}</span> → <span className="text-text">{toTitle}</span>
        </div>
        {conflict ? (
          <div className="rounded bg-danger-weak px-2 py-1 text-xs text-danger" data-dep-conflict>
            {describeConflict(conflict)}
          </div>
        ) : null}
        <div className="flex items-center gap-2">
          <span className="text-text-2 w-10">关系</span>
          <Select
            size="small"
            className="flex-1"
            value={kind}
            disabled={busy}
            options={DEPENDENCY_KINDS.map((k) => ({ value: k.value, label: `${k.label}（${k.value}）` }))}
            onChange={(next) => {
              setKind(next);
              void run(() => updateDependency(viewId, edge.fromRecordId, edge.toRecordId, { kind: next }));
            }}
            data-dep-kind
          />
        </div>
        <div className="flex items-center gap-2">
          <span className="text-text-2 w-10">缓冲</span>
          {/* antd 的 InputNumber 带附加件时不把 data-* 透传到输入框的祖先上，外面自己包一层给测试认 */}
          <div className="flex-1 min-w-0" data-dep-lag>
         <InputNumber
           size="small"
           className="w-full"
            value={lagDays}
            min={-MAX_LAG_DAYS}
            max={MAX_LAG_DAYS}
            precision={0}
            disabled={busy}
            addonAfter="天"
            onChange={(next) => setLagDays(typeof next === 'number' ? next : edge.lagDays)}
            onBlur={() => {
              if (lagDays !== edge.lagDays) void run(() => updateDependency(viewId, edge.fromRecordId, edge.toRecordId, { lagDays }));
            }}
            onPressEnter={() => {
              if (lagDays !== edge.lagDays) void run(() => updateDependency(viewId, edge.fromRecordId, edge.toRecordId, { lagDays }));
            }}
         />
          </div>
        </div>
        <div className="flex items-center justify-between text-xs">
          <button
            type="button"
            className="text-text-3 hover:text-primary cursor-pointer disabled:opacity-50"
            disabled={busy || (edge.kind === 'FS' && edge.lagDays === 0)}
            onClick={() => void run(() => resetDependency(viewId, edge.fromRecordId, edge.toRecordId))}
            data-dep-reset
          >
            恢复默认（{dependencyKindLabel('FS')}，0 天）
          </button>
          <button type="button" className="text-text-2 hover:text-primary cursor-pointer" onClick={onClose}>关闭</button>
        </div>
      </div>
    </>
  );
}

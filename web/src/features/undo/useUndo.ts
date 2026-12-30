import { useCallback, useEffect, useRef } from 'react';
import { App as AntdApp } from 'antd';
import { ApiError, errorMessage } from '@/api/client';
import { undoTransaction } from '@/api/records';
import { useUndoStore } from '@/store/undo';
import { isEditableTarget, isUndoShortcut, type UndoEntry } from './undoStack';

/** 这些状态码说明这一条已经撤不动了：出栈（后面的还能继续撤），其它错误留着栈再试 */
const GONE = new Set([403, 404, 410, 409]);

/**
 * C1 撤销（实施方案 12 · C1）：栈顶动作 + Ctrl/Cmd+Z。
 * - 快捷键是窗口级的：网格容器上按也触发；输入框 / 下拉里不拦，留给原生撤销
 * - 一次只撤一个：上一次还没回来时再按不排队（防连按把 409 当成功）
 * - 撤成功后调 onUndone（列表软重取 + 汇总刷新）
 */
export function useUndo(onUndone: () => void) {
  const { message } = AntdApp.useApp();
  const entries = useUndoStore((s) => s.entries);
  const busyRef = useRef(false);
  const onUndoneRef = useRef(onUndone);
  onUndoneRef.current = onUndone;

  const undoTop = useCallback(async () => {
    if (busyRef.current) return;
    const top = useUndoStore.getState().entries.at(-1);
    if (!top) return;
    busyRef.current = true;
    try {
      await undoTransaction(top.id);
      useUndoStore.getState().remove(top.id);
      message.success(`已撤销：${top.label}`);
      onUndoneRef.current();
    } catch (err) {
      if (err instanceof ApiError && GONE.has(err.status)) {
        useUndoStore.getState().remove(top.id);
        if (err.status === 409) message.warning(`没能撤销「${top.label}」：${errorMessage(err)}`);
        else message.warning(`「${top.label}」已经不能撤销了`);
      } else {
        message.error(`撤销失败：${errorMessage(err)}`);
      }
    } finally {
      busyRef.current = false;
    }
  }, [message]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!isUndoShortcut(e) || isEditableTarget(e.target)) return;
      e.preventDefault();
      void undoTop();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [undoTop]);

  const top: UndoEntry | null = entries.at(-1) ?? null;
  return { top, undoTop };
}

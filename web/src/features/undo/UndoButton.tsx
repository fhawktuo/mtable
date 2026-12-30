import { Button, Tooltip } from 'antd';
import { UndoOutlined } from '@ant-design/icons';
import type { UndoEntry } from './undoStack';

/** 工具栏的撤销入口：提示栈顶动作，空栈时置灰；快捷键 Ctrl/Cmd+Z 在 useUndo 里 */
export function UndoButton({ top, onUndo }: { top: UndoEntry | null; onUndo: () => void }) {
  return (
    <Tooltip title={top ? `撤销：${top.label}（Ctrl/⌘+Z）` : '没有可撤销的操作'}>
      <Button
        size="small"
        type="text"
        icon={<UndoOutlined />}
        disabled={!top}
        onClick={onUndo}
        aria-label={top ? `撤销：${top.label}` : '撤销'}
        data-undo
      >
        撤销
      </Button>
    </Tooltip>
  );
}

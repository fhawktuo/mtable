import { useCallback, useState, type ReactNode } from 'react';
import { useBlocker, type BlockerFunction } from 'react-router';
import { Modal } from 'antd';
import { DraftGuards } from './useUnsavedChanges';

/** React Router 每个路由器只能有一个 blocker，页面和抽屉可同时持有草稿。 */
export function DraftBoundary({ children }: { children: ReactNode }) {
  const [guards] = useState(() => new Set<BlockerFunction>());
  const shouldBlock = useCallback<BlockerFunction>((args) => [...guards].some((guard) => guard(args)), [guards]);
  const blocker = useBlocker(shouldBlock);
  return (
    <DraftGuards.Provider value={guards}>
      {children}
      {blocker.state === 'blocked' && (
        <Modal open title="放弃未保存的改动？" okText="放弃并离开" cancelText="继续编辑"
          okButtonProps={{ danger: true }} onOk={blocker.proceed} onCancel={blocker.reset}>
          离开后，未保存的内容将丢失。
        </Modal>
      )}
    </DraftGuards.Provider>
  );
}

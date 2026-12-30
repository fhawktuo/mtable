import { Tooltip } from 'antd';
import { ExclamationCircleOutlined } from '@ant-design/icons';
import { Avatar } from '@/features/auth/AccountMenu';
import { useLiveStatus } from './liveBus';
import { useTablePresence } from './presence';

/** 工具栏右侧：这张表上还有谁（最多 5 个头像，正在编辑的排前面）。 */
export function PresenceAvatars({ tableId }: { tableId: string }) {
  const { users } = useTablePresence(tableId);
  if (!users.length) return null;
  const shown = users.slice(0, 5);
  return (
    <div className="flex items-center" data-presence-count={users.length}>
      {shown.map((u) => (
        <Tooltip key={u.userId} title={(u.userName ?? '成员') + (u.state === 'editing' ? ' 正在编辑' : ' 正在查看')}>
          <Avatar name={u.userName ?? ''} email={null} className="ml-1 ring-2 ring-panel" />
        </Tooltip>
      ))}
      {users.length > 5 && <span className="ml-1 text-xs text-text-3">+{users.length - 5}</span>}
    </div>
  );
}

/** 长连接断了才出现：数据不再实时更新，浏览器正在重连。 */
export function LiveIndicator() {
  const status = useLiveStatus();
  if (status !== 'down') return null;
  return (
    <Tooltip title="实时连接断了，正在重连；期间界面不会自动更新">
      <ExclamationCircleOutlined className="text-warning text-sm" data-live-indicator="down" />
    </Tooltip>
  );
}

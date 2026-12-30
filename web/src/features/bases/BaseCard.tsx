import { useState, type CSSProperties } from 'react';
import { Dropdown, Tooltip } from 'antd';
import { ArrowRightOutlined, BgColorsOutlined, ClockCircleOutlined, EditOutlined, MoreOutlined, DeleteOutlined, StarFilled, StarOutlined, TableOutlined } from '@ant-design/icons';
import type { Base } from '@/api';
import { formatRelativeDay, browserTimeZone } from '@/shared/format';
import { chipVars } from '@/theme/palette';
import { cn } from '@/shared/cn';
import { InlineNameInput } from '@/components/InlineNameInput';

export function BaseCard({ base, canEdit, favorite, visitedAt, onFavorite, onOpen, onRename, onConfigure, onDelete }: {
  base: Base; canEdit: boolean; favorite: boolean; visitedAt?: string; onFavorite: () => void; onOpen: () => void;
  onRename: (name: string) => Promise<boolean>; onConfigure: () => void; onDelete: () => void;
}) {
  const [renaming, setRenaming] = useState(false);
  const colors = chipVars(base.color);
  const style = { '--mt-card-accent': colors.color, '--mt-card-tint': colors.background } as CSSProperties;
  const icon = (
    <span className="mt-base-card-icon" aria-hidden="true">
      {base.icon || <TableOutlined />}
    </span>
  );

  return (
    <article className="mt-base-card group" style={style}>
      {canEdit && renaming ? (
        <>
          <div className="mt-base-card-cover">{icon}</div>
          <div className="mt-base-card-body">
            <InlineNameInput initialValue={base.name} label="数据空间名称" onCancel={() => setRenaming(false)}
              onSubmit={async (name) => { if (await onRename(name)) setRenaming(false); }} />
          </div>
        </>
      ) : (
        <button type="button" aria-label={'打开 ' + base.name} onClick={onOpen} className="mt-base-card-open">
          <span className="mt-base-card-cover">{icon}</span>
          <span className="mt-base-card-body">
            <span className="mt-base-card-name">{base.name}</span>
            <span className="mt-base-card-meta">
              <ClockCircleOutlined aria-hidden="true" />
              <Tooltip title={visitedAt ? '访问于 ' + visitedAt : '更新于 ' + base.updatedAt}>
                <span>{visitedAt ? '访问于 ' + formatRelativeDay(visitedAt, browserTimeZone()) : '更新于 ' + formatRelativeDay(base.updatedAt, browserTimeZone())}</span>
              </Tooltip>
            </span>
            <ArrowRightOutlined className="mt-base-card-arrow" aria-hidden="true" />
          </span>
        </button>
      )}
      {(!canEdit || !renaming) && <div className="mt-base-card-actions">
        <Tooltip title={favorite ? '取消收藏' : '收藏'}>
          <button type="button" aria-label={(favorite ? '取消收藏 ' : '收藏 ') + base.name} aria-pressed={favorite}
            onClick={onFavorite} className={cn('mt-base-card-action', favorite && 'mt-base-card-favorite')}>
            {favorite ? <StarFilled /> : <StarOutlined />}
          </button>
        </Tooltip>
        {canEdit && <Dropdown trigger={['click']} menu={{
          items: [
            { key: 'rename', icon: <EditOutlined />, label: '重命名' },
            { key: 'configure', icon: <BgColorsOutlined />, label: '图标和颜色' },
            { key: 'delete', icon: <DeleteOutlined />, label: '删除', danger: true },
          ],
          onClick: ({ key }) => {
            if (key === 'rename') setRenaming(true);
            else if (key === 'configure') onConfigure();
            else if (key === 'delete') onDelete();
          },
        }}>
          <button type="button" aria-label={base.name + ' 的菜单'} className="mt-base-card-action">
            <MoreOutlined />
          </button>
        </Dropdown>}
      </div>}
    </article>
  );
}

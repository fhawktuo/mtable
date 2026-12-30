import { Button } from 'antd';
import { PlusOutlined, TableOutlined } from '@ant-design/icons';

export function EmptyTable({ onNewTable }: { onNewTable: () => void }) {
  return (
    <div className="flex-1 flex flex-col items-center justify-center gap-3 text-text-3 bg-bg">
      <span className="size-14 rounded-2xl bg-panel-3 flex items-center justify-center text-2xl text-text-4">
        <TableOutlined />
      </span>
      <div className="text-md text-text-2">这个数据空间还没有表</div>
      <div className="text-sm">建一张表，开始录入数据。</div>
      <Button type="primary" icon={<PlusOutlined />} onClick={onNewTable}>
        新建表
      </Button>
    </div>
  );
}

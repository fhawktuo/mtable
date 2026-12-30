import { Button, Spin } from 'antd';
import { ReloadOutlined } from '@ant-design/icons';

export function Loading({ label = '加载中…' }: { label?: string }) {
  return (
    <div role="status" aria-live="polite" className="h-full flex items-center justify-center gap-2 text-text-2 text-sm">
      <Spin size="small" />
      {label}
    </div>
  );
}

export function LoadError({ message, onRetry }: { message: string; onRetry: () => void }) {
  return (
    <div className="h-full flex flex-col items-center justify-center gap-3 text-sm">
      <div role="alert" className="text-danger">加载失败：{message}</div>
      <Button size="small" icon={<ReloadOutlined />} onClick={onRetry}>重试</Button>
    </div>
  );
}

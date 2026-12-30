import { Link } from 'react-router';
import { Button } from 'antd';

export function NotFound() {
  return (
    <div className="h-full flex flex-col items-center justify-center gap-3 bg-bg text-text-2">
      <div className="text-xl text-text">页面不存在</div>
      <div className="text-sm">你访问的页面可能已被删除或地址有误。</div>
      <Link to="/">
        <Button type="primary">返回工作台</Button>
      </Link>
    </div>
  );
}

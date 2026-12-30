import { useState } from 'react';
import { UploadOutlined } from '@ant-design/icons';
import { Button } from 'antd';
import { useAuthStore } from '@/store/auth';
import { roleAtLeast } from '@/features/members/membersModel';
import { ImportWizard } from './ImportWizard';

/** 普通导入从表格打开，数据处理流程在自动化中配置。 */
export function ImportButton({ baseId, tableId = null, primary = false }: { baseId: string; tableId?: string | null; primary?: boolean }) {
  const me = useAuthStore((s) => s.me);
  const [open, setOpen] = useState(false);
  if (!roleAtLeast(me?.workspace?.role, 'editor')) return null;
  return <>
    {primary ? (
      <Button type="primary" icon={<UploadOutlined />} aria-label="导入" onClick={() => setOpen(true)} data-import-open>导入</Button>
    ) : <button type="button" className="h-7 px-2 rounded-md flex items-center gap-1.5 text-sm text-text-2 hover:bg-panel-3 hover:text-text cursor-pointer transition-colors"
      onClick={() => setOpen(true)} aria-label="导入" data-import-open>
      <span className="text-text-3"><UploadOutlined /></span>导入
    </button>}
    {open && <ImportWizard baseId={baseId} preferredTableId={tableId} onClose={() => setOpen(false)} />}
  </>;
}

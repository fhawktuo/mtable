import { useEffect, useState } from 'react';
import { useNavigate } from 'react-router';
import { App, Dropdown, Input, Modal, Select, Tooltip } from 'antd';
import { DeleteOutlined, DownloadOutlined, EditOutlined, EllipsisOutlined, ImportOutlined, PlusOutlined, ThunderboltOutlined } from '@ant-design/icons';
import { errorMessage } from '@/api/client';
import { createAutomation, deleteAutomation, listAutomations, updateAutomationMeta, type Automation, type Table } from '@/api';
import { useResource } from '@/app/useResource';
import { InlineNameInput } from '@/components/InlineNameInput';
import { defaultStep, defaultTrigger } from './automationModel';
import { AutomationImportModal, downloadAutomationFile, exportAutomationFile } from './AutomationTransferModal';

function NewAutomationModal({ open, baseId, tables, onCancel, onCreated }: {
  open: boolean;
  baseId: string;
  tables: Table[];
  onCancel: () => void;
  onCreated: (created: Automation) => void;
}) {
  const [name, setName] = useState('');
  const [tableId, setTableId] = useState<string | undefined>();
  const [trigger, setTrigger] = useState<'record_created' | 'record_deleted' | 'record_updated' | 'file_uploaded' | 'manual'>('record_created');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setName('');
      setTableId(tables[0]?.id);
      setTrigger('record_created');
      setError(null);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const submit = async () => {
    const table = tables.find((t) => t.id === tableId);
    if (!table) return;
    setBusy(true);
    try {
      const created = await createAutomation(baseId, {
        tableId: table.id,
        name: name.trim() || '新自动化',
        trigger: defaultTrigger(trigger, table),
        // 服务端校验通知标题不能为空，默认草稿要带着非空标题才能创建成功
        steps: [trigger === 'file_uploaded'
          ? defaultStep('import_records', table.id, 'i1', '', table)
          : defaultStep('send_notification', table.id, 'n1', '新通知')],
      });
      onCreated(created);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal title="新建自动化" open={open} onCancel={onCancel} okText="创建" okButtonProps={{ loading: busy, disabled: !tableId }} onOk={() => void submit()} destroyOnHidden>
      <div className="flex flex-col gap-3 pt-2">
        <div>
          <div className="text-xs text-text-3 mb-1.5">触发方式</div>
          <Select className="w-full" value={trigger} onChange={setTrigger} options={[
            { value: 'record_created', label: '记录新建时' }, { value: 'record_deleted', label: '记录删除时' }, { value: 'record_updated', label: '记录更新时' },
            { value: 'file_uploaded', label: '手动上传文件' }, { value: 'manual', label: '手动运行' },
          ]} />
        </div>
        <div>
          <div className="text-xs text-text-3 mb-1.5">名字</div>
          <Input value={name} maxLength={100} placeholder="例如：逾期提醒" onChange={(e) => setName(e.target.value)} data-new-automation-name />
        </div>
        <div>
          <div className="text-xs text-text-3 mb-1.5">触发表</div>
          <Select className="w-full" showSearch optionFilterProp="label" value={tableId} options={tables.map((t) => ({ value: t.id, label: t.name }))} onChange={setTableId} data-new-automation-table />
        </div>
        <div className="text-xs text-text-4">创建后先是一份没发布的配置：加好步骤，点「发布」，再打开启用开关。</div>
        {error ? <div className="text-xs text-danger">{error}</div> : null}
      </div>
    </Modal>
  );
}

/** 侧栏「自动化」一节：列表 + 新建；version 变了就重取 */
export function AutomationNav({ baseId, activeId, version, tables, onChanged, query = '' }: {
  baseId: string;
  activeId: string;
  version: number;
  tables: Table[];
  onChanged: () => Promise<void>;
  query?: string;
}) {
  const navigate = useNavigate();
  const { message, modal } = App.useApp();
  const res = useResource(() => listAutomations(baseId), [baseId, version]);
  const items = res.data?.items ?? [];
  const [createOpen, setCreateOpen] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  const [renaming, setRenaming] = useState<Automation | null>(null);
  const shown = items.filter((a) => !query || a.name.toLocaleLowerCase().includes(query));
  if (query && !shown.length) return null;

  const rename = async (name: string) => {
    const target = renaming;
    if (!target) return;
    try {
      await updateAutomationMeta(target.id, { name });
      setRenaming((old) => old?.id === target.id ? null : old);
      await onChanged();
    } catch (err) {
      message.error('重命名失败：' + errorMessage(err));
    }
  };

  const exportFile = async (a: Automation) => {
    try {
      const file = await exportAutomationFile(a.id, tables);
      modal.confirm({
        title: '导出自动化「' + file.automation.name + '」？',
        content: '导出当前已保存的配置。文件可能包含接口密钥、变量默认值和业务数据，请妥善保管。',
        okText: '下载配置',
        cancelText: '取消',
        onOk: () => downloadAutomationFile(file),
      });
    } catch (err) {
      message.error('导出失败：' + errorMessage(err));
    }
  };

  const remove = (a: Automation) =>
    modal.confirm({
      title: '删除自动化「' + a.name + '」？',
      content: '运行日志一并删除；表里绑着它的按钮会提示「已被删除」。',
      okText: '删除',
      okButtonProps: { danger: true },
      onOk: async () => {
        try {
          await deleteAutomation(a.id);
          if (a.id === activeId) navigate('/bases/' + baseId);
          await onChanged();
        } catch (err) {
          message.error('删除失败：' + errorMessage(err));
        }
      },
    });

  return (
    <>
      <div className="mt-4 px-2 pb-1 flex items-center justify-between mt-section-label" data-automation-nav>
        <span>自动化</span>
        <div className="flex items-center gap-1">
          <Tooltip title="导入自动化">
            <button type="button" className="size-5 rounded flex items-center justify-center text-text-3 hover:text-primary hover:bg-primary-weak cursor-pointer"
              aria-label="导入自动化" onClick={() => setImportOpen(true)}>
              <ImportOutlined />
            </button>
          </Tooltip>
          <Tooltip title="新建自动化">
            <button
              type="button"
              className="size-5 rounded flex items-center justify-center text-text-3 hover:text-primary hover:bg-primary-weak cursor-pointer"
              aria-label="新建自动化"
              disabled={tables.length === 0}
              onClick={() => setCreateOpen(true)}
            >
              <PlusOutlined />
            </button>
          </Tooltip>
        </div>
      </div>
      {shown.map((a) => {
        const active = a.id === activeId;
        return (
          <div
            key={a.id}
            data-nav-match
            className={'group h-8 pr-1 pl-2 rounded-md flex items-center gap-2 text-sm cursor-pointer ' + (active ? 'bg-primary-weak text-primary' : 'text-text-2 hover:bg-panel-3 hover:text-text')}
            title={a.description ?? undefined}
            role="link" tabIndex={0} aria-current={active ? 'page' : undefined}
            onKeyDown={(e) => {
              if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) {
                e.preventDefault(); navigate('/bases/' + baseId + '/automations/' + a.id);
              }
            }}
            data-automation-id={a.id}
            onClick={() => navigate('/bases/' + baseId + '/automations/' + a.id)}
          >
            <ThunderboltOutlined className={'shrink-0 ' + (a.active ? 'text-primary' : 'text-text-4')} />
            {renaming?.id === a.id ? (
              <InlineNameInput initialValue={a.name} label="自动化名字" onCancel={() => setRenaming(null)} onSubmit={rename} />
            ) : <span className="mt-ellipsis">{a.name}</span>}
            {a.hasDraft ? <span className="size-1.5 rounded-full bg-warning shrink-0" title="有草稿没发布" /> : null}
            <span className="flex-1" />
            <Dropdown
              menu={{
                items: [
                  { key: 'rename', label: '重命名', icon: <EditOutlined /> },
                  { key: 'export', label: '导出配置', icon: <DownloadOutlined /> },
                  { key: 'delete', label: '删除', danger: true, icon: <DeleteOutlined /> },
                ],
                onClick: ({ key, domEvent }) => {
                  domEvent.stopPropagation();
                  if (key === 'rename') setRenaming(a);
                  if (key === 'delete') remove(a);
                  if (key === 'export') void exportFile(a);
                },
              }}
              trigger={['click']}
            >
              <button
                type="button"
                className="size-5 rounded flex items-center justify-center text-text-3 hover:text-text cursor-pointer opacity-0 group-hover:opacity-100 focus:opacity-100"
                aria-label="自动化菜单"
                onClick={(e) => e.stopPropagation()}
              >
                <EllipsisOutlined />
              </button>
            </Dropdown>
          </div>
        );
      })}
      <AutomationImportModal open={importOpen} baseId={baseId} tables={tables} onCancel={() => setImportOpen(false)}
        onCreated={(created) => {
          setImportOpen(false);
          void onChanged();
          navigate('/bases/' + baseId + '/automations/' + created.id);
        }} />
      <NewAutomationModal
        open={createOpen}
        baseId={baseId}
        tables={tables}
        onCancel={() => setCreateOpen(false)}
        onCreated={(created) => {
          setCreateOpen(false);
          void onChanged();
          navigate('/bases/' + baseId + '/automations/' + created.id);
        }}
      />
    </>
  );
}

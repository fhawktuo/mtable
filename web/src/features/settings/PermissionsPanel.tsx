import { useState } from 'react';
import { Alert, Button, Select, Checkbox } from 'antd';
import { listTables } from '@/api/tables';
import { listMembers, type Member } from '@/api/members';
import { ROLE_LABEL, type Role } from '@/api/auth';
import { errorMessage, http } from '@/api/client';
import type { FilterGroup, Table } from '@/api/types';
import { useResource } from '@/app/useResource';
import { LoadError } from '@/components/LoadState';
import { completeGroup, GroupEditor } from '@/features/filter/GroupEditor';
import { isReadOnlyType } from '@/shared/fieldMeta';

interface Policy {
  allowImport?: boolean; allowExport?: boolean;
  tableId: string; role: Role; revision: number;
  hiddenFieldIds: string[]; readOnlyFieldIds: string[];
  rowMode: 'all' | 'none' | 'filter'; filter: FilterGroup | null;
}

export function PermissionsPanel({ baseId, owner }: { baseId: string; owner: boolean }) {
  const path = `/bases/${baseId}/permissions`;
  const [role, setRole] = useState<Role>('editor');
  const [id, setId] = useState<string>();
  const roles: Role[] = ['viewer', 'commenter', 'editor'];
  if (owner) roles.push('admin');
  const { data, error, reload, loading, setData } = useResource(async () => {
    const [tables, policies, members] = await Promise.all([listTables(baseId), http.get<{ items: Policy[] }>(path), listMembers()]);
    return { tables: tables.items, policies: policies.items, members: members.members };
  }, [baseId]);
  if (error) return <LoadError message={error} onRetry={reload} />;
  if (!data || loading) return <p>正在加载权限…</p>;
  const table = data.tables.find((t) => t.id === id) ?? data.tables[0];
  if (!table) return <p>请先创建一张表。</p>;
  const match = (p: Policy) => p.role === role && p.tableId === table.id;
  const policy: Policy = data.policies.find(match) ?? {
    tableId: table.id, role, revision: 0, hiddenFieldIds: [], readOnlyFieldIds: [], rowMode: 'all', filter: null,
  };
  return <>
    <div className="flex flex-wrap gap-3">
      <Select aria-label="权限数据表" className="min-w-48" showSearch={{ optionFilterProp: 'label' }} value={table.id}
        options={data.tables.map((t) => ({ label: t.name, value: t.id }))} onChange={setId} />
      <Select aria-label="权限角色" className="min-w-36" value={role} onChange={setRole}
        options={roles.map((r) => ({ label: ROLE_LABEL[r], value: r }))} />
    </div>
    <Editor key={`${table.id}:${role}`} table={table} initial={policy} path={path} members={data.members.filter((m) => m.role === role)}
      reload={reload} saved={(next) => setData((prev) => prev && ({ ...prev, policies: [...prev.policies.filter((p) => !match(p)), next] }))} />
  </>;
}

function Editor({ table, initial, path, members, reload, saved }: {
  table: Table; initial: Policy; path: string; members: Member[]; reload: () => void; saved: (p: Policy) => void;
}) {
  const [p, set] = useState(initial);
  const [userId, select] = useState(members[0]?.userId);
  const [message, show] = useState('');
  const [error, fail] = useState('');
  const [busy, wait] = useState(false);
  const patch = (delta: Partial<Policy>) => { set({ ...p, ...delta }); show(''); fail(''); };
  const fields = table.fields.filter((f) => !p.hiddenFieldIds.includes(f.id) && !['formula', 'rollup', 'conditionalRollup', 'button'].includes(f.type));
  const valid = p.rowMode !== 'filter' || (p.filter && completeGroup(p.filter, fields));
  const run = async (preview: boolean) => {
    wait(true); fail(''); show('');
    try {
      if (preview) {
        const { count } = await http.post<{ count: number }>(path + '/preview', { policy: p, userId });
        show(`按当前草稿，该成员可见 ${count} 条记录`);
      } else {
        const next = await http.put<Policy>(path, p);
        saved(next); set(next); show('已保存权限');
      }
    } catch (e) { fail(errorMessage(e)); } finally { wait(false); }
  };
  return <>
    <Alert type="info" showIcon title="角色权限是上限。汇总值可能包含其他表的信息，请按需隐藏。切换表或角色将丢弃未保存的修改。" />
    <div className={busy ? 'pointer-events-none opacity-70' : ''}>
      <div className="flex gap-4 mb-4">
        <Checkbox checked={!['viewer','commenter'].includes(p.role) && p.allowImport !== false} disabled={['viewer','commenter'].includes(p.role)} onChange={ev => patch({allowImport: ev.target.checked})}>允许导入</Checkbox>
        <Checkbox checked={p.allowExport !== false} onChange={ev => patch({allowExport: ev.target.checked})}>允许导出</Checkbox>
      </div>
      <h3 className="font-semibold mb-2">字段权限</h3>
      <div className="rounded-lg border border-border divide-y divide-border max-h-80 overflow-auto">
        {table.fields.map((f) => {
          const access = p.hiddenFieldIds.includes(f.id) ? 'hidden' : p.readOnlyFieldIds.includes(f.id) ? 'read' : 'default';
          const list = (ids: string[], include: boolean) => [...ids.filter((id) => id !== f.id), ...(include ? [f.id] : [])];
          return <div key={f.id} className="flex items-center justify-between gap-3 px-4 py-2">
            <span className="truncate">{f.name}</span>
            <Select aria-label={f.name + '权限'} className="w-36 shrink-0" value={access}
              options={[{ value: 'default', label: isReadOnlyType(f.type) || ['viewer', 'commenter'].includes(p.role) ? '默认只读' : '可编辑' },
                { value: 'read', label: '只读' }, { value: 'hidden', label: '隐藏' }]}
              onChange={(v) => patch({ hiddenFieldIds: list(p.hiddenFieldIds, v === 'hidden'), readOnlyFieldIds: list(p.readOnlyFieldIds, v === 'read') })} />
          </div>;
        })}
      </div>
      <h3 className="font-semibold mt-5 mb-2">可见记录</h3>
      <Select aria-label="行范围" className="w-48" value={p.rowMode} onChange={(rowMode) => patch({ rowMode, filter: rowMode === 'filter' ? { conj: 'and', children: [] } : null })}
        options={[{ value: 'all', label: '全部记录' }, { value: 'filter', label: '符合条件的记录' }, { value: 'none', label: '无记录' }]} />
      {p.filter && <div className="mt-3 overflow-auto"><GroupEditor fields={fields} group={p.filter} onChange={(filter) => patch({ filter })} /></div>}
      {!valid && <p className="text-warning mt-2">请补全条件，条件字段必须可见。</p>}
    </div>
    <div className="flex flex-wrap items-center gap-2">
      <Select aria-label="预览成员" className="min-w-44" value={userId} placeholder="暂无对应角色成员" showSearch={{ optionFilterProp: 'label' }}
        options={members.map((m) => ({ label: m.name + ' · ' + m.userId.slice(-8), value: m.userId }))}
        onChange={(v) => { select(v); show(''); }} disabled={busy || !members.length} />
      <Button disabled={!valid || !userId || busy} onClick={() => run(true)}>预览可见行数</Button>
      <Button className="ml-auto" disabled={busy} onClick={reload}>重新加载</Button>
      <Button type="primary" disabled={!valid || busy} onClick={() => run(false)}>保存权限</Button>
    </div>
    {message && <Alert type="success" title={message} />}
    {error && <Alert type="error" title={error} />}
  </>;
}

import { useState } from 'react';
import { App, Button, Input, Modal, Popconfirm, Select } from 'antd';
import { http, errorMessage } from '@/api/client';
import { publicShareUrl, revokePublicLink, rotatePublicLink } from '@/api/publicShares';
import { useAuthStore } from '@/store/auth';
import { roleAtLeast } from '@/features/members/membersModel';

type Link = { id: string; fieldIds: string[]; expiresAt: string | null; hasPassword: boolean };
export function ReportLink({ path, options, filters = [] }: {
  path: string; options: { label: string; value: string }[]; filters?: { label: string; value: string }[];
}) {
  const admin = useAuthStore(s => roleAtLeast(s.me?.workspace?.role, 'admin'));
  const [open, show] = useState(false);
  const [ids, select] = useState<string[]>([]);
  const [filterIds, selectFilters] = useState<string[]>([]);
  const [links, list] = useState<Link[]>([]);
  const [url, reveal] = useState('');
  const [password, setPassword] = useState('');
  const [days, setDays] = useState(7);
  const [busy, wait] = useState(false);
  const {message} = App.useApp();
  if (!admin) return null;
  const endpoint = path + '/public-links';
  async function refresh(action?: () => Promise<{token:string} | void>) {
    wait(true);
    try {
      const created = await action?.();
      reveal(created ? publicShareUrl(location.origin, created.token) : '');
      if (created) setPassword('');
      list((await http.get<{items:Link[]}>(endpoint)).items);
    } catch (err) {message.error(errorMessage(err));} finally {wait(false);}
  }
  const dashboard = path.startsWith('/dashboards');
  return <>
    <Button size="small" onClick={() => {show(true); select([]); selectFilters([]); setPassword(''); reveal(''); void refresh();}}>只读分享</Button>
    <Modal title={dashboard ? '公开汇总报告' : '分享单条记录'} open={open} onCancel={() => show(false)} footer={null}>
      <div className="flex flex-col gap-3">
        <p>{dashboard ? '访客可查看选中的组件和明细，并使用你公开的筛选选项。修改组件或筛选后需要重新发布。' : '仅公开勾选的字段，后续修改对访客可见。'}</p>
        <Select mode="multiple" placeholder={dashboard ? '选择报告组件' : '选择公开字段'} options={options} value={ids} onChange={select} showSearch={{optionFilterProp:'label'}} />
        {filters.length > 0 && <Select mode="multiple" maxCount={8} aria-label="访客可用筛选" placeholder="选择访客可用筛选"
          options={filters} value={filterIds} onChange={selectFilters} showSearch={{ optionFilterProp: 'label' }} />}
        {filters.length > 0 && <span className="text-xs text-text-3">公开级联筛选时，请同时选择关联的父项和子项。</span>}
        <Input.Password placeholder="可选密码，4–64 个字符" maxLength={64} value={password} onChange={e=>setPassword(e.target.value)} />
        <Select value={days} onChange={setDays} options={[1,7,30].map(value=>({value,label:value+' 天后失效'}))}/>
        <Button disabled={!ids.length || busy} type="primary" onClick={()=>void refresh(()=>http.post<{token:string}>(endpoint,{fieldIds:ids,filterIds,password,expiresAt:new Date(Date.now()+days*86400000).toISOString()}))}>创建链接</Button>
        {url && <Input readOnly value={url} onFocus={e=>e.target.select()} suffix={<a href={url} target="_blank" rel="noopener noreferrer">预览</a>} />}
        {links.map(link=><div key={link.id} className="border-t py-2">
          <div>{link.fieldIds.map(id=>options.find(o=>o.value===id)?.label ?? '已失效').join('、')}</div>
          {link.hasPassword ? '密码保护 · ' : ''}{link.expiresAt ? new Date(link.expiresAt).toLocaleString() + ' 到期' : '长期有效'}
          <Popconfirm title="替换后旧链接立即失效，继续？" onConfirm={()=>refresh(()=>rotatePublicLink(link.id))}><Button type="link" disabled={busy}>轮换</Button></Popconfirm>
          <Popconfirm title="撤销这个公开链接？" onConfirm={()=>refresh(()=>revokePublicLink(link.id))}><Button type="link" danger disabled={busy}>撤销</Button></Popconfirm>
        </div>)}
      </div>
    </Modal>
  </>;
}

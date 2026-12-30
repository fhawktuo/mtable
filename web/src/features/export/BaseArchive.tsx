import { useState } from 'react';
import { App, Button, Input, Modal, Select } from 'antd';
import { useNavigate } from 'react-router';
import { errorMessage, http } from '@/api/client';
import { listMembers, type Member } from '@/api/members';

interface Package { manifest: string; tag: string }
interface Report { counts: Record<string,number>; exclusions:string[]; baseId?:string; files?:number; sourceMembers?: { id: string; name: string | null; requiredRows?: number }[] }
export function BaseArchive({baseId}:{baseId:string}) {
  const [file, setFile]=useState<Package>();
  const [name,rename]=useState('');
  const [busy, wait]=useState(false);
  const [report,setReport]=useState<Report>();
  const [restoreError, setRestoreError] = useState('');
  const [members, setMembers] = useState<Member[]>([]);
  const [memberMap, setMemberMap] = useState<Record<string, string | null>>({});
  const {message}=App.useApp();
  const navigate=useNavigate();
  if (import.meta.env.MT_PREVIEW) return <p>整库迁移需要真实数据库，预览环境仅支持行导入。</p>;
  const download=async()=>{
    wait(true);
    try {
      const data=await http.get<Package>('/bases/'+baseId+'/archive');
      const link=document.createElement('a');
      link.href=URL.createObjectURL(new Blob([JSON.stringify(data)],{type:'application/json'}));
      link.download='mtable-'+baseId+'.mtable';
      link.click();
      setTimeout(()=>URL.revokeObjectURL(link.href),1000);
    } catch(e){message.error(errorMessage(e));} finally {wait(false);}
  };
  const restore=async()=>{
    wait(true);
    setRestoreError('');
    try {
      const result=await http.post<Report>('/archives/restore',{archive:file,name,commit:!!report && !report.baseId,memberMap});
      if (result.baseId && report) {
        setFile(undefined);
        navigate('/bases/'+result.baseId);
      } else {
        if (!result.baseId && result.sourceMembers?.length) setMembers((await listMembers()).members);
        setReport(result);
      }
    } catch(e){setRestoreError(errorMessage(e));} finally{wait(false);}
  };
  return <section className="border rounded-lg p-4 space-y-3">
    <h3 className="font-semibold">数据空间迁移</h3>
    <p className="text-sm text-text-2">仅所有者可操作。迁移包含明文业务数据。成员需选择目标账号，自动化导入后停用。</p>
    <div className="flex flex-wrap gap-3">
      <Button onClick={download} loading={busy}>下载迁移包</Button>
      <label className="cursor-pointer py-1 text-primary">导入到新空间
        <input hidden type="file" accept=".mtable" disabled={busy} onChange={async e=>{
          const selected=e.target.files?.[0];
          e.target.value='';
          if (!selected) return;
          try{
            if (selected.size>34*1024*1024) throw Error('文件过大');
            const archive=JSON.parse(await selected.text()) as Package;
            const source=JSON.parse(archive.manifest) as {name:string};
            rename(source.name+' 副本');setFile(archive);setReport(undefined);setMemberMap({});setRestoreError('');
          }catch{message.error('请使用有效的 .mtable 迁移包');}
        }}/>
      </label>
    </div>
    <Modal open={!!file} title="导入到新空间" confirmLoading={busy} onCancel={()=>setFile(undefined)} onOk={restore}
      okButtonProps={{disabled:!name.trim() || (!report?.baseId && !!report?.sourceMembers?.some((member) =>
        !Object.hasOwn(memberMap, member.id) || (!!member.requiredRows && !memberMap[member.id])))}}
      okText={report?.baseId ? '打开已有空间' : report ? '创建新空间' : '校验并试运行'}>
      <Input aria-label="新空间名称" disabled={busy} value={name} onChange={e=>{rename(e.target.value);setReport(undefined);setRestoreError('');}}/>
      {restoreError && <p role="alert" className="my-2 text-danger">{restoreError}</p>}
      {report?.baseId && <p className="my-3">此迁移包已导入到「{name}」。更换名称可创建另一份副本。</p>}
      {report && !report.baseId && <>
        <p className="my-3">将创建 {report.counts['mt_meta.table_def']} 张表、{report.counts['mt_data.record']} 条记录、{report.files ?? 0} 个记录附件、{report.counts['mt_meta.dashboard']} 个仪表盘及 {report.counts['mt_meta.automation']} 条停用的自动化。</p>
        <p>以下内容未迁移或需要重新配置。</p>
        <ul className="list-disc pl-5">{report.exclusions.map(line=><li key={line}>{line}</li>)}</ul>
        {!!report.sourceMembers?.length && <div className="mt-3 max-h-64 space-y-2 overflow-y-auto">
          {report.sourceMembers.map((source) => <label key={source.id} className="grid grid-cols-2 items-center gap-2">
            <span title={source.id} className="truncate">{source.name ?? source.id}
              {!!source.requiredRows && <span className="block text-xs text-text-2">{source.requiredRows} 条记录必填</span>}
            </span>
            <Select aria-label={`为 ${source.name ?? source.id} 选择目标成员`} showSearch optionFilterProp="label"
              value={Object.hasOwn(memberMap, source.id) ? memberMap[source.id] ?? 'skip' : undefined}
              disabled={busy} placeholder={source.requiredRows ? '请选择目标成员' : '选择成员或跳过'}
              options={[...(source.requiredRows ? [] : [{ value: 'skip', label: '跳过此成员' }]), ...members.map((member) =>
                ({ value: member.userId, label: member.email ? `${member.name} · ${member.email}` : member.name }))]}
              onChange={(value) => {setRestoreError(''); setMemberMap((current) => ({ ...current, [source.id]: value === 'skip' ? null : value }));}} />
          </label>)}
        </div>}
      </>}
    </Modal>
  </section>;
}

import { useState } from 'react';
import { App, Button, Checkbox, Input, Modal, Select } from 'antd';
import { http, errorMessage } from '@/api/client';
import type { Widget } from '@/api/types-m2-dash';
import { useResource } from '@/app/useResource';
import { DashboardSnapshot, type SnapshotData } from './DashboardSnapshot';

type Settings = {enabled:boolean; time:string; zone:string; email:boolean; attachPdf?:boolean; widgetIds:string[]};
type Daily = {subscription:Settings|null; issues:{day:string;status:string;hasPdf?:boolean;content:{
  snapshot?: SnapshotData; cards?: {title:string;rows:{label:string;value:number|string|null}[]}[];
}|null}[]};

export function DailyReport({id,widgets}:{id:string;widgets:Widget[]}) {
  const day = new URLSearchParams(location.search).get('report');
  const [open,show] = useState(!!day);
  return <>
    <Button size="small" onClick={()=>show(true)}>日报</Button>
    <Modal title="我的仪表盘日报" width={700} open={open} onCancel={()=>show(false)} footer={null}>
      {open && <Subscription id={id} widgets={widgets} day={day}/>}
    </Modal>
  </>;
}

function Subscription({id,widgets,day}:{id:string;widgets:Widget[];day:string|null}) {
  const {message}=App.useApp();
  const path='/dashboards/'+id+'/daily';
  const options=widgets.map(w=>({value:w.id,label:w.title||w.type}));
  const [draft,set]=useState<Settings>({enabled:true,time:'08:00',zone:Intl.DateTimeFormat().resolvedOptions().timeZone,email:false,widgetIds:options.slice(0,32).map(o=>o.value)});
  const [selected,select]=useState(day);
  const [busy,wait]=useState(false);
  const {data,error,reload}=useResource(async()=>{
    const result=await http.get<Daily>(path);
    if (result.subscription) set(result.subscription);
    return result;
  },[id]);
  if (error) return <p>{error}</p>;
  if (!data) return <p>加载中…</p>;
  const issue=data.issues.find(i=>i.day===selected) ?? (selected ? undefined : data.issues[0]);
  const save=async()=>{
    wait(true);
    try {await http.put(path,draft);message.success('日报设置已保存');await reload();}
    catch(err){message.error(errorMessage(err));}finally{wait(false);}
  };
  return <div className="flex flex-col gap-3">
    <p>每天按已保存的布局和筛选生成快照，仅本人可见，保留 7 天。</p>
    <Select mode="multiple" maxCount={32} placeholder="选择日报组件" options={options} value={draft.widgetIds} onChange={widgetIds=>set({...draft,widgetIds})}/>
    <div className="flex items-center gap-3 flex-wrap">
      <Checkbox checked={draft.enabled} onChange={e=>set({...draft,enabled:e.target.checked})}>启用</Checkbox>
      <Input type="time" className="max-w-32" value={draft.time} onChange={e=>set({...draft,time:e.target.value})}/>{draft.zone}
      <Checkbox checked={draft.email} onChange={e=>set({...draft,email:e.target.checked})}>邮件提醒我</Checkbox>
      {draft.email && import.meta.env.MT_PREVIEW && <span className="text-xs text-text-3">预览环境不发送邮件或生成 PDF</span>}
      {draft.email && !import.meta.env.MT_PREVIEW && <Checkbox checked={draft.attachPdf ?? false} onChange={e=>set({...draft,attachPdf:e.target.checked})}>邮件附带 PDF</Checkbox>}
      <Button type="primary" loading={busy} onClick={save}>保存</Button>
    </div>
    <div className="flex gap-3">
      <Select className="flex-1" placeholder="尚未生成日报" value={issue?.day} onChange={select} options={data.issues.map(i=>({value:i.day,label:i.day+' · '+(i.status==='done'?'已完成':i.status==='pending'?'生成中':i.status)}))}/>
      {!import.meta.env.MT_PREVIEW && issue?.hasPdf && <Button href={`/api/v1${path}/${issue.day}/pdf`}>下载 PDF</Button>}
      <Button disabled={!issue?.content} onClick={()=>window.print()}>打印</Button>
    </div>
    {selected && !issue && <p>该日报已过期或不可用</p>}
    {issue?.content && <article id="daily-print" className="space-y-3">
      <style>{'@media print {body:has(#daily-print) * {visibility:hidden} #daily-print,#daily-print *{visibility:visible} #daily-print{position:absolute;top:0;left:0;width:100%} #daily-print section{break-inside:avoid}}'}</style>
      {!issue.content.snapshot && <h2>{issue.day} · 汇总日报</h2>}
      {issue.content.snapshot && <DashboardSnapshot day={issue.day} snapshot={issue.content.snapshot} />}
      {issue.content.cards?.map((c,i)=><section key={i}><h3 className="font-semibold">{c.title}</h3>
        {c.rows.map((r,j)=><div key={j} className="border-t py-1 flex justify-between"><span>{r.label}</span>{r.value ?? '—'}</div>)}
      </section>)}
    </article>}
  </div>;
}

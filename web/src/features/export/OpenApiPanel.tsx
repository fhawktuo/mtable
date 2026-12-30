import { useState } from 'react';
import { App, Button, Input } from 'antd';
import { http } from '@/api/client';
import { useResource } from '@/app/useResource';
import { LoadError, Loading } from '@/components/LoadState';

interface Spec {
  openapi: string;
  paths: Record<string,Record<string,{'x-access':string; operationId:string}>>;
  'x-tables': {id:string; name:string; fields:{id:string; name:string; type:string}[]}[];
}

export function OpenApiPanel({baseId}:{baseId:string}) {
  const path = '/bases/' + baseId + '/openapi.json';
  const spec = useResource(() => http.get<Spec>(path), [baseId]);
  const [query,setQuery] = useState('');
  const {message} = App.useApp();
  if (spec.error) return <LoadError message={spec.error} onRetry={()=>void spec.reload()} />;
  if (!spec.data) return <Loading />;
  const copy = async (table:string) => {
    const sample = "curl -X POST '" + location.origin + "/api/v1/tables/" + table + "/records/search' -H 'Content-Type: application/json' -H \"Authorization: Bearer $MT_TOKEN\" -d '{\"limit\":10}'";
    try { await navigator.clipboard.writeText(sample); message.success('已复制查询示例'); }
    catch { message.error('请允许访问剪贴板'); }
  };
  return <div className="flex flex-col gap-3">
    <div className="flex items-center gap-3">
      <Input allowClear placeholder="按方法、路径或访问角色搜索" value={query} onChange={e=>setQuery(e.target.value)} />
      <Button href={'/api/v1'+path} download="openapi.json">下载 OpenAPI {spec.data.openapi}</Button>
    </div>
    <p className="text-sm text-text-3">个人令牌最高为编辑者。示例使用环境变量 MT_TOKEN，字段以 UUID 为键。实际访问还受视图和数据权限限制。</p>
    {spec.data['x-tables'].map(t=><details key={t.id}><summary className="cursor-pointer">{t.name}</summary>
      <Button size="small" onClick={()=>void copy(t.id)}>复制查询示例</Button>
      {t.fields.map(v=><div key={v.id} className="break-all">{v.name} · {v.type} <code>{v.id}</code></div>)}
    </details>)}
    {Object.entries(spec.data.paths).flatMap(([url,ops])=>Object.entries(ops).map(([method,op])=>{
      const access=op['x-access'];
      return (method+' '+url+' '+access).toLowerCase().includes(query.trim().toLowerCase()) && <details key={op.operationId}>
        <summary className="cursor-pointer break-all"><strong className="text-primary">{method.toUpperCase()}</strong> {url} · {access}</summary>
        <pre className="text-xs whitespace-pre-wrap break-all">{JSON.stringify(op,null,2)}</pre>
      </details>;
    }))}
  </div>;
}

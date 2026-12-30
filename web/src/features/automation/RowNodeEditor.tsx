import { Input, Select, Switch } from 'antd';
import type { Step, Table } from '@/api';
import { ConditionsEditor } from '@/features/importPlan/StepConfiguration';
import { Label } from './TriggerEditor';
import { rowKeys } from './dataFlowModel';
import { FileColumnsEditor, type FileSampleConfig } from './FileColumnsEditor';
import { ConfigSection } from './ConfigSection';

export function RowNodeEditor({ step, prior, fields, tables, onChange, connectedSource, fileSample, variables }: {
  step: Extract<Step, { type: 'filter_data' | 'join_data' | 'deduplicate' | 'drop_columns' }>;
  prior: Step[]; fields: string[]; tables: Table[]; onChange: (step: Step) => void; connectedSource?: string | null;
  fileSample?: FileSampleConfig;
  /** 触发器声明的变量名，条件值里可以引用 */
  variables?: string[];
}) {
  const keys = rowKeys(fields, prior, tables);
  return <div className="flow-config-sections">
    <ConfigSection title="数据来源" description="输入来自画布上连接的上游节点。"><div className="rounded-md border border-border bg-panel-2 px-3 py-2 text-sm text-text-2">
      {connectedSource ?? '请在画布上连接输入端口'}
    </div></ConfigSection>
    {fileSample && !prior.some((s) => s.type === 'find_records') && <FileColumnsEditor {...fileSample} />}
    {step.type === 'join_data' || step.type === 'deduplicate' ?
      <MatchEditor step={step} tables={tables} keys={keys} variables={variables} onChange={onChange} /> :
      step.type === 'filter_data' ? <ConfigSection title="筛选条件" description="仅符合条件的行会传给下游。">
      <div><Label>保留符合条件的行</Label>
        <ConditionsEditor keys={keys} variables={variables} value={step.config.conditions}
          onChange={(conditions) => onChange({ ...step, config: { ...step.config, conditions } })} />
      </div>
      <div className="text-xs text-text-3">仅符合条件的行传给下游。已有待核对错误的行会保留供核对。</div>
    </ConfigSection> : <ConfigSection title="输出列" description="仅从输出数据中删除所选列。">
      <div><Label>删除的列</Label>
        <Select className="w-full" mode="tags" showSearch value={step.config.columns}
          options={keys.map((k) => ({ value: k, label: k }))} tokenSeparators={[',', '，']}
          placeholder="选择列，或输入文件列名" onChange={(columns) => onChange({ ...step, config: { ...step.config, columns } })} />
      </div>
      <div className="text-xs text-text-3">只从输出数据中删除这些列，原始文件和表结构保持不变。</div>
    </ConfigSection>}
  </div>;
}

type MatchStep = Extract<Step, { type: 'join_data' | 'deduplicate' }>;
function MatchEditor({step, keys, tables, variables, onChange}: {
  step: MatchStep; keys: string[]; tables: Table[]; variables?: string[]; onChange: (step: Step) => void;
}) {
  const c = step.config;
  const join = step.type === 'join_data';
  const patch = (update: Partial<MatchStep['config']>) => onChange({...step, config: {...c, ...update}});
  const table = tables.find(t => t.id === c.tableId);
  const options = keys.map(value => ({label: value, value}));
  const sources = table?.fields.map(f => ({label:f.name, value:f.id})) ?? options;
  const align = (cols: string[], external: boolean) => cols.map(k => external
    ? table?.fields.find(f => f.name === k)?.id ?? '' : k);
  return <>
    <ConfigSection title={join ? '关联来源' : '去重范围'} description={join ?
      '批内关联可筛选原始行。匹配多行或匹配列为空时进入核对。' :
      '按所选列组合去重，保留首行。选择表后还会跳过表内已有的记录。空键进入核对。'}>
      <Select className="w-full" showSearch optionFilterProp="label" aria-label="匹配来源" value={c.tableId ?? ''}
        options={[{label:'本批数据',value:''}, ...tables.map(t=>({label:t.name,value:t.id}))]}
        onChange={id=>patch({tableId:id || null, candidates:null, mappings:[],
          sourceKeys:id ? c.keys.map(k=>tables.find(t=>t.id===id)?.fields.find(f=>f.name===k)?.id ?? '') : join ? [...c.keys] : []})}/>
      <Label>匹配列</Label>
      <Select className="w-full" aria-label="匹配列" mode="tags" maxCount={10} options={options} value={c.keys}
        placeholder="选择或输入列名" onChange={cols=>patch({keys:cols,sourceKeys:join || table ?
          cols.map((k,i)=>c.sourceKeys[c.keys.indexOf(k)] ?? align(cols,!!table)[i]!) : []})}/>
      {(join || table) && c.keys.map((k,i)=><div className="grid grid-cols-2 gap-2 items-center" key={k}>
        <span className="truncate">{k} →</span>
        <Select showSearch optionFilterProp="label" aria-label={'对应列 '+k} options={sources} placeholder="选择来源列"
          value={c.sourceKeys[i] || undefined} onChange={v=>patch({sourceKeys:c.keys.map((_,j)=>i===j?v:c.sourceKeys[j] ?? '')})}/>
      </div>)}
    </ConfigSection>
    {join && <ConfigSection title="带回字段" description="匹配成功时写入输出列，同名列会被覆盖。">
      <Select className="w-full" mode="multiple" options={sources} optionFilterProp="label" aria-label="带回字段"
        placeholder="选择要带回的字段" maxCount={30} value={c.mappings.map(m=>m.source)}
        onChange={cols=>patch({mappings:cols.map(source=>c.mappings.find(m=>m.source===source) ??
          {source,output:'关联'+sources.find(f=>f.value===source)?.label})})}/>
      {c.mappings.map((m,i)=><div key={m.source} className="grid grid-cols-2 gap-2 items-center">
        <span className="truncate">{sources.find(f=>f.value===m.source)?.label} →</span>
        <Input aria-label={'输出列 '+(i+1)} value={m.output} onChange={e=>patch({mappings:c.mappings.map((v,j)=>i===j?{...v,output:e.target.value}:v)})}/>
      </div>)}
      <label><Switch size="small" checked={!!c.reviewMissing} onChange={reviewMissing=>patch({reviewMissing})}/> 未匹配时进入核对</label>
      {(['when','candidates'] as const).map(k=>k==='candidates' && table ? null : <div key={k}>
        <label><Switch size="small" checked={!!c[k]} onChange={on=>patch({[k]:on ?
          {any:false,rules:[{field:'',op:'not_empty',value:''}]}:null})}/> {k==='when'?'只为符合条件的行关联':'筛选本批来源行'}</label>
        {c[k] && <ConditionsEditor keys={keys} variables={variables} value={c[k]} onChange={v=>patch({[k]:v})}/>}
      </div>)}
    </ConfigSection>}
  </>;
}

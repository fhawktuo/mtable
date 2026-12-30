import { useEffect, useState } from 'react';
import { Button, Tooltip } from 'antd';
import { FunnelPlotOutlined, LockOutlined } from '@ant-design/icons';
import type { Field, FilterGroup } from '@/api';
import { countRules } from '@/shared/filterOps';
import { PanelFooter, ToolDropdown } from './ToolDropdown';
import { filterEquals } from './filterDraft';
import { completeGroup, GroupEditor } from './GroupEditor';

/** 「筛选」下拉：规则列表，算子按字段类型白名单过滤，改动即时重取 */
export function FilterDropdown({
  fields, value, saved, onChange, onSave, processing, open, onOpenChange, locked,
}: {
  fields: Field[];
  value: FilterGroup | null;
  /** 视图保存的筛选，用于判断是否有未保存改动 */
  saved: FilterGroup | null;
  onChange: (filter: FilterGroup | null) => void;
  onSave: () => void;
  processing: boolean;
  /** V4 视图已锁定：改动只在页面生效，不给保存入口 */
  locked?: boolean;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [draft, setDraft] = useState<FilterGroup>({ conj: 'and', children: [] });
  useEffect(() => {
    if (open) setDraft(value ?? { conj: 'and', children: [] });
  }, [open]);
  const incomplete = !!draft.children.length && !completeGroup(draft, fields);
  const apply = (group: FilterGroup) => {
    setDraft(group);
    if (!group.children.length) onChange(null);
    else if (completeGroup(group, fields)) onChange(group);
  };
  const complete = countRules(value);
  const dirty = !filterEquals(value, saved);
  const panel = (
    <div>
      <GroupEditor group={draft} fields={fields} onChange={apply} />
      <PanelFooter
        left={<span>{countRules(value)} 条规则 · {incomplete ? '请补全条件' : '改动即时生效'}{dirty && <span className="text-warning">{locked ? ' · 视图已锁定，仅本页生效' : ' · 未保存'}</span>}</span>}
        right={
          <>
            <Button size="small" onClick={() => apply({ conj: 'and', children: [] })} disabled={!draft.children.length}>清空</Button>
            {locked ? <Tooltip title="视图已锁定：管理员解锁后才能保存为视图默认"><span className="text-xs text-text-3 inline-flex items-center gap-1"><LockOutlined />已锁定</span></Tooltip> :
              <Button size="small" type="primary" onClick={onSave} disabled={!dirty || incomplete} loading={processing}>保存为视图默认</Button>}
          </>
        }
      />
    </div>
  );

  return (
    <ToolDropdown
      open={open}
      onOpenChange={onOpenChange}
      icon={<FunnelPlotOutlined />}
      label="筛选"
      count={complete}
      active={dirty || complete > 0}
      panel={panel}
      width={576}
      testId="filter"
    />
  );
}

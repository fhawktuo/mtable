import type { ReactNode } from 'react';
import { useState } from 'react';
import { Button, Dropdown, Modal, Popover } from 'antd';
import { AreaChartOutlined, BarChartOutlined, CalculatorOutlined, DeleteOutlined, EditOutlined, FileTextOutlined, FullscreenOutlined, LineChartOutlined, MoreOutlined, PieChartOutlined, ReloadOutlined, SettingOutlined, TableOutlined, WarningOutlined } from '@ant-design/icons';
import type { ChartPoint, Widget, WidgetData, WidgetDataItem } from '@/api/types-m2-dash';
import type { FilterNode, Table } from '@/api/types';
import { describeSource } from '@/shared/dashStats';
import { filteredWidgetSource } from '@/shared/dashboardFilters';
import { describeRule } from '@/shared/dashStats';
import { WidgetBody } from './WidgetBody';
import { cn } from '@/shared/cn';

const TYPE_LABEL: Record<Widget['type'], string> = {
  funnel: '漏斗图', gauge: '仪表图', radar: '雷达图', scatter: '散点图',
  metric: '指标卡', bar: '柱状图', hbar: '条形图', pie: '饼图', line: '折线图', area: '面积图', table: '表格', pivot: '透视表', text: '文本',
};

/* 组件卡片：标题 + 数据源提示 + 「最大化」「⋯」，正文按类型分派；加载态骨架屏，算不出来时显示 code / message。
 * 「最大化」把同一份正文放进撑满视口的 Modal 里再看（下钻 / 筛选联动照旧可用），卡片本身不动。 */
const TYPE_ICON: Record<Widget['type'], ReactNode> = {
  funnel: <BarChartOutlined />, gauge: <PieChartOutlined />, radar: <PieChartOutlined />, scatter: <BarChartOutlined />,
  metric: <CalculatorOutlined />, bar: <BarChartOutlined />, hbar: <BarChartOutlined />,
  pie: <PieChartOutlined />, line: <LineChartOutlined />, area: <AreaChartOutlined />,
  table: <TableOutlined />, pivot: <TableOutlined />, text: <FileTextOutlined />,
};

export function WidgetCard({ widget, item, loading, editing, canEdit, table, timeZone, onConfigure, onDelete, onRefresh, onDrill, onDrillFilter, onChooseFilter }: {
  widget: Widget;
  item: WidgetDataItem | undefined;
  loading: boolean;
  editing: boolean;
  canEdit: boolean;
  table?: Table;
  timeZone: string;
  onConfigure: () => void;
  onDelete: () => void;
  onRefresh: () => void;
  onDrill: (point: ChartPoint) => void;
  onDrillFilter: (filter: FilterNode | null, label: string) => void;
  onChooseFilter: (id: string) => void;
}) {
  const [maximized, setMaximized] = useState(false);
  const hint = describeSource(widget.type, widget.source, () => table?.name, table?.fields ?? []);
  const data: WidgetData | undefined = item && 'data' in item ? item.data : undefined;
  const error = item && 'error' in item ? item.error : undefined;
  const needs = item && 'needsValue' in item ? item.needsValue : undefined;
  const notice = item && 'notFiltered' in item ? item.notFiltered : undefined;
  const grain = item && 'grain' in item ? item.grain : null;
  const source = grain ? filteredWidgetSource(widget.source, widget.type, { filter: null, grain, notFiltered: null, needsValue: null }) : widget.source;

  // 卡片与最大化浮层共用这一段正文；浮层里的「去选择」要先收起浮层，才点得到筛选栏
  const renderBody = (chooseFilter: (id: string) => void): ReactNode => {
    if (error) {
      return (
        <div className="h-full flex flex-col items-center justify-center gap-1.5 text-center px-2">
          <WarningOutlined className="text-warning text-base" />
          <div className="text-sm text-text-2">组件算不出来</div>
          <div className="text-xs text-text-3 font-mono break-all">{error.code} · {error.message}</div>
        </div>
      );
    }
    if (needs) {
      return <div className="h-full flex flex-col items-center justify-center gap-2 text-text-3">
        <span>请选择{needs.filterLabel}</span><Button size="small" onClick={() => chooseFilter(needs.filterId)}>去选择</Button>
      </div>;
    }
    if (item === undefined) {
      return loading ? <Skeleton /> : <div className="h-full flex items-center justify-center text-xs text-text-3">等待数据</div>;
    }
    return <WidgetBody type={widget.type} source={source} data={data ?? null} table={table} timeZone={timeZone} onDrill={onDrill} onDrillFilter={onDrillFilter} />;
  };
  const body = renderBody(onChooseFilter);
  const showViewAll = widget.type === 'table' && !editing && !!data;

  const menu = {
    items: editing
      ? [{ key: 'settings', icon: <SettingOutlined />, label: '设置' }, { key: 'delete', icon: <DeleteOutlined />, label: '删除', danger: true }]
      : [...(canEdit ? [{ key: 'edit', icon: <EditOutlined />, label: '编辑组件' }] : []), { key: 'refresh', icon: <ReloadOutlined />, label: '刷新数据' }],
    onClick: ({ key }: { key: string }) => {
      if (key === 'settings' || key === 'edit') onConfigure();
      else if (key === 'delete') onDelete();
      else onRefresh();
    },
  };

  return (
    <>
      <div data-widget-id={widget.id} data-widget-type={widget.type} className="mt-widget-card group h-full min-w-0 [container-type:inline-size] flex flex-col rounded-[10px] border border-border bg-panel shadow-card overflow-hidden">
        <div className={cn("mt-widget-heading mt-widget-drag flex items-start gap-2.5 pl-3.5 pr-2.5 select-none", widget.type === 'metric' ? 'pt-2' : 'pt-3')}>
          <span className="size-7 shrink-0 rounded-md flex items-center justify-center bg-primary-weak text-primary" title={TYPE_LABEL[widget.type]} aria-hidden>
            {TYPE_ICON[widget.type]}
          </span>
          <div className="min-w-0 flex-1">
            <div className="text-md font-semibold text-text leading-5 mt-ellipsis" title={hint ? widget.title + ' · ' + hint : widget.title}>{widget.title}</div>
            {hint && widget.type !== 'metric' ? <div className="text-xs text-text-3 mt-ellipsis" title={hint}>{hint}</div> : null}
            {notice && notice.reason !== 'excluded' && <Popover trigger="click" content={<div className="max-w-64 text-xs">
              <div>{notice.filterLabel}未覆盖此组件</div>
              {'filter' in widget.source && widget.source.filter?.children.length
                ? <div>组件自身筛选：{describeRule(widget.source.filter, table?.fields ?? [])}</div> : null}
            </div>}>
              <button type="button" className="no-drag text-xs text-text-3 underline decoration-dotted">
                {notice.reason === 'noGrain' ? '粒度不适用' : '不受本筛选'} · {notice.filterLabel}
              </button>
            </Popover>}
          </div>
          {showViewAll && <button type="button" className="no-drag text-xs text-primary hover:underline shrink-0 mt-0.5" onClick={() => onDrillFilter(null, widget.title)}>查看全部</button>}
          {editing && canEdit && <Button type="text" size="small" icon={<SettingOutlined />} aria-label="配置组件" onClick={onConfigure} className="no-drag" />}
          <button
            type="button"
            aria-label="最大化"
            title="最大化查看"
            onClick={() => setMaximized(true)}
            className="no-drag size-6 rounded flex items-center justify-center text-text-3 hover:text-text hover:bg-panel-3 shrink-0"
          >
            <FullscreenOutlined />
          </button>
          <Dropdown menu={menu} trigger={['click']}>
            <button
              type="button"
              aria-label="组件菜单"
              className="no-drag size-6 rounded flex items-center justify-center text-text-3 hover:text-text hover:bg-panel-3 shrink-0"
            >
              <MoreOutlined />
            </button>
          </Dropdown>
          <span className="hidden" title={TYPE_LABEL[widget.type]} />
        </div>
        <div className={cn("flex-1 min-h-0 px-3.5", widget.type === 'metric' ? 'pb-2 pt-0.5' : 'pb-3 pt-1.5')}>{body}</div>
      </div>
      {/* 最大化：顶到视口上沿、撑满高度（上下各留 12px）。容器改成纵向 flex，正文拿剩余高度，图表才能按新尺寸撑开 */}
      <Modal
        open={maximized}
        onCancel={() => setMaximized(false)}
        footer={null}
        width="95vw"
        destroyOnHidden
        data-widget-maximized={widget.id}
        style={{ top: 0, height: '100vh', maxWidth: '95vw', padding: '12px 0', margin: '0 auto' }}
        styles={{
          container: { height: '100%', display: 'flex', flexDirection: 'column', padding: 0 },
          header: { flex: 'none', margin: 0, padding: '10px 60px 10px 16px', borderBottom: '1px solid var(--mt-line)' },
          body: { flex: 1, minHeight: 0, display: 'flex', flexDirection: 'column', padding: 12 },
        }}
        title={
          <span className="flex items-center gap-3 min-w-0">
            <span className="truncate">{widget.title}</span>
            {hint && widget.type !== 'metric' ? <span className="text-xs font-normal text-text-3 truncate">{hint}</span> : null}
            {showViewAll && <button type="button" className="ml-auto text-xs text-primary hover:underline shrink-0" onClick={() => onDrillFilter(null, widget.title)}>查看全部</button>}
          </span>
        }
      >
        <div className="flex-1 min-h-0 [container-type:inline-size]">{renderBody((id) => { setMaximized(false); onChooseFilter(id); })}</div>
      </Modal>
    </>
  );
}

function Skeleton() {
  return (
    <div className="h-full flex flex-col gap-2 animate-pulse pt-1" aria-busy="true">
      <div className="h-5 w-1/3 rounded bg-panel-3" />
      <div className="flex-1 rounded bg-panel-2" />
      <div className="h-3 w-2/3 rounded bg-panel-3" />
    </div>
  );
}

export { TYPE_LABEL };

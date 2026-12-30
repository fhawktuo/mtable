import { useMemo } from 'react';
import type { Table } from '@/api/types';
import type { TableSource, Widget, WidgetDataItem } from '@/api/types-m2-dash';
import { LookupTablesProvider } from '@/shared/lookup';
import { SnapshotLinkLabels } from '@/features/link/linkLabels';
import { filteredWidgetSource } from '@/shared/dashboardFilters';
import { indexMemberNames, SnapshotMemberNames } from '@/shared/memberNames';
import { ROW_HEIGHT, GRID_MARGIN } from './DashCanvas';
import { WidgetBody } from './WidgetBody';
import { StaticChart } from './EChart';

export interface SnapshotData {
  title: string;
  timeZone: string;
  widgets: Widget[];
  items: WidgetDataItem[];
  tables: Table[];
  labels: Record<string, Record<string, string>>;
  members: { id: string; name: string }[];
}

const noop = () => {};

export function DashboardSnapshot({ day, snapshot }: { day: string; snapshot: SnapshotData }) {
  const members = useMemo(() => indexMemberNames(snapshot.members), [snapshot.members]);
  return <SnapshotMemberNames.Provider value={members}><LookupTablesProvider tables={snapshot.tables}>
    <SnapshotLinkLabels.Provider value={snapshot.labels}>
      <StaticChart.Provider value={true}>
        <main className="bg-bg px-3 pb-3 text-text" data-dashboard-snapshot>
          <header className="py-3">
            <h1 className="text-xl font-semibold">{snapshot.title}</h1>
            <p className="text-sm text-text-3">{day}</p>
          </header>
          <div className="grid grid-cols-12" style={{ gridAutoRows: ROW_HEIGHT, gap: GRID_MARGIN[0] }}>
            {snapshot.widgets.map((widget) => {
              const item = snapshot.items.find((item) => item.id === widget.id);
              const tableId = (widget.source as TableSource).tableId;
              const table = snapshot.tables.find((item) => item.id === tableId);
              const source = item && 'grain' in item && item.grain
                ? filteredWidgetSource(widget.source, widget.type, {
                  filter: null, grain: item.grain, needsValue: null, notFiltered: null,
                })
                : widget.source;
              return <article key={widget.id} data-widget-type={widget.type}
                className="min-w-0 overflow-hidden rounded-lg border border-border bg-panel flex flex-col"
                style={{
                  gridColumn: `${widget.layout.x + 1} / span ${widget.layout.w}`,
                  gridRow: `${widget.layout.y + 1} / span ${widget.layout.h}`,
                  breakInside: 'avoid',
                }}>
                <h2 className="px-3 pt-2 text-md font-semibold truncate">{widget.title}</h2>
                <div className="flex-1 min-h-0 px-3 py-1">
                  {item && 'data' in item
                    ? <WidgetBody type={widget.type} source={source} data={item.data} table={table}
                      timeZone={snapshot.timeZone} onDrill={noop} onDrillFilter={noop} />
                    : <div className="flex h-full items-center justify-center text-sm text-text-3">
                      {item && 'needsValue' in item ? '请选择' + item.needsValue.filterLabel : '组件数据不可用'}
                    </div>}
                </div>
              </article>;
            })}
          </div>
        </main>
      </StaticChart.Provider>
    </SnapshotLinkLabels.Provider>
  </LookupTablesProvider></SnapshotMemberNames.Provider>;
}

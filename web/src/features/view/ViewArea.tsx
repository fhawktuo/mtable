import { useReducer } from 'react';
import type { Table, View } from '@/api';
import { useTableLive } from '@/features/live/useLive';
import { CalendarBoard } from '@/features/calendar/CalendarBoard';
import { FormViewEditor } from '@/features/formView/FormViewEditor';
import { GanttBoard } from '@/features/gantt/GanttBoard';
import { GalleryBoard } from '@/features/gallery/GalleryBoard';
import { KanbanBoard } from '@/features/kanban/KanbanBoard';
import { ViewTabs } from '@/features/table/ViewTabs';
import type { SetTable } from './useViewPatch';

export interface ViewAreaProps {
  table: Table;
  view: View;
  setTable: SetTable;
  reloadTable: () => void;
}

function Board({ table, view, setTable, reloadTable, liveSeq }: ViewAreaProps & { liveSeq: number }) {
  switch (view.type) {
    case 'kanban':
      return <KanbanBoard table={table} view={view} setTable={setTable} reloadTable={reloadTable} liveSeq={liveSeq} />;
    case 'gallery':
      return <GalleryBoard table={table} view={view} setTable={setTable} reloadTable={reloadTable} liveSeq={liveSeq} />;
    case 'calendar':
      return <CalendarBoard table={table} view={view} setTable={setTable} reloadTable={reloadTable} liveSeq={liveSeq} />;
    case 'gantt':
      return <GanttBoard table={table} view={view} setTable={setTable} reloadTable={reloadTable} liveSeq={liveSeq} />;
    case 'form':
      return <FormViewEditor table={table} view={view} setTable={setTable} reloadTable={reloadTable} />;
    default:
      return null;
  }
}

/** 非网格视图的入口：视图切换条 + 按 view.type 分发的视图主体（网格仍由 GridArea 渲染） */
export function ViewArea({ table, view, setTable, reloadTable }: ViewAreaProps) {
  // 别人改了这张表：看板 / 日历 / 甘特整段重取（它们本来就没有增量更新）
  const [liveSeq, bumpLive] = useReducer((n: number) => n + 1, 0);
  useTableLive(table.id, bumpLive);
  return (
    <div className="flex-1 min-h-0 flex flex-col">
      <ViewTabs table={table} view={view} setTable={setTable} />
      <Board table={table} view={view} setTable={setTable} reloadTable={reloadTable} liveSeq={liveSeq} />
    </div>
  );
}

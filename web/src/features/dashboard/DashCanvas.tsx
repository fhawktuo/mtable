import type { ReactNode } from 'react';
import GridLayout, { useContainerWidth } from 'react-grid-layout';
import type { Layout, LayoutItem } from 'react-grid-layout';
import type { EventCallback } from 'react-grid-layout';
import 'react-grid-layout/css/styles.css';
import { cn } from '@/shared/cn';

/** 一行 48px + 12px 间距：指标卡 2 行 ≈ 108px，图表 4 行 ≈ 228px，与交互稿 p08 接近 */
export const ROW_HEIGHT = 48;
export const GRID_MARGIN: [number, number] = [12, 12];

/**
 * 12 栅格画布。查看态不拖不改；编辑态从标题行拖动（卡片里的表格 / 图表仍可滚动、点击），右 / 下 / 右下角改大小。
 * 布局变化只回传给父组件，是否保存由父组件决定（拖拽 / 改大小结束时才存）。
 */
export function DashCanvas({ layout, editing, onLayoutChange, onDragStop, onResizeStop, children }: {
  layout: LayoutItem[];
  editing: boolean;
  onLayoutChange: (layout: Layout) => void;
  onDragStop: EventCallback;
  onResizeStop: EventCallback;
  children: ReactNode;
}) {
  const { width, containerRef, mounted } = useContainerWidth({ debounceTimeout: 60 });
  return (
    <div ref={containerRef} className={cn('min-w-0 overflow-x-hidden', editing && 'mt-dash-edit')}>
      {mounted ? (
        <GridLayout
          className="mt-dash-layout"
          layout={layout}
          width={width}
          gridConfig={{ cols: 12, rowHeight: ROW_HEIGHT, margin: GRID_MARGIN, containerPadding: [0, 0], maxRows: 1000 }}
          dragConfig={{ enabled: editing, handle: '.mt-widget-drag', cancel: 'button, a, input, textarea, .no-drag', enableUserSelectHack: false }}
          resizeConfig={{ enabled: editing, handles: ['se', 'e', 's'], enableUserSelectHack: false }}
          onLayoutChange={onLayoutChange}
          onDragStop={onDragStop}
          onResizeStop={onResizeStop}
        >
          {children}
        </GridLayout>
      ) : null}
    </div>
  );
}

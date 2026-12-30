import { createContext, useContext, useEffect, useRef, type ReactNode } from 'react';
import { cn } from '@/shared/cn';
import { echarts, type DashEChartOption, type EChartsInstance } from './echarts';

export const StaticChart = createContext(false);
/**
 * ECharts 的 React 外壳：负责初始化、跟随容器尺寸、option 更新、点击回调与销毁。
 * 点击通过数据项上的 pointIndex 回传（见 chartOptions.ts），不依赖 echarts 的事件参数形状。
 */
export function EChart({ option, onPointClick, className, empty }: {
  option: DashEChartOption;
  onPointClick?: (pointIndex: number) => void;
  className?: string;
  /** 有值时不画图，居中显示这段文字（容器照常挂着，切换时不用重建实例） */
  empty?: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const staticChart = useContext(StaticChart);
  const chartRef = useRef<EChartsInstance | null>(null);
  const clickRef = useRef(onPointClick);
  clickRef.current = onPointClick;

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const chart = echarts.init(el, undefined, { renderer: staticChart ? 'svg' : 'canvas' });
    chartRef.current = chart;
    const ro = new ResizeObserver(() => chart.resize());
    ro.observe(el);
    chart.on('click', (params: unknown) => {
      const idx = (params as { data?: { pointIndex?: unknown } }).data?.pointIndex;
      if (typeof idx === 'number') clickRef.current?.(idx);
    });
    return () => {
      ro.disconnect();
      chart.dispose();
      chartRef.current = null;
    };
  }, [staticChart]);

  useEffect(() => {
    chartRef.current?.setOption(staticChart ? { ...option, animation: false } : option, { notMerge: true });
  }, [option, staticChart]);

  return (
    <div className={cn('relative h-full w-full min-h-0', className)}>
      <div ref={ref} className="h-full w-full" />
      {empty ? <div className="absolute inset-0 flex items-center justify-center text-xs text-text-3">{empty}</div> : null}
    </div>
  );
}

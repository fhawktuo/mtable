import * as echarts from 'echarts/core';
import { BarChart, LineChart, PieChart, GaugeChart, RadarChart, ScatterChart, FunnelChart } from 'echarts/charts';
import type { BarSeriesOption, LineSeriesOption, PieSeriesOption, GaugeSeriesOption, RadarSeriesOption, ScatterSeriesOption, FunnelSeriesOption } from 'echarts/charts';
import { GridComponent, TooltipComponent, RadarComponent } from 'echarts/components';
import type { GridComponentOption, TooltipComponentOption, RadarComponentOption } from 'echarts/components';
import { CanvasRenderer, SVGRenderer } from 'echarts/renderers';
import type { ComposeOption } from 'echarts/core';

/**
 * 按需注册：仪表盘按需加载图形、坐标系与提示框，不引整个 echarts 以控制包体。
 * 图例、标题都用 React 画（能走 Design Token，也能做下钻交互），所以不注册 LegendComponent / TitleComponent。
 */
echarts.use([BarChart, LineChart, PieChart, GaugeChart, RadarChart, ScatterChart, FunnelChart, GridComponent, TooltipComponent, RadarComponent, CanvasRenderer, SVGRenderer]);

/** 本模块会用到的 option 片段的并集，写 option 时有类型提示 */
export type DashEChartOption = ComposeOption<
  GaugeSeriesOption | RadarSeriesOption | ScatterSeriesOption | FunnelSeriesOption | RadarComponentOption | BarSeriesOption | LineSeriesOption | PieSeriesOption | GridComponentOption | TooltipComponentOption
>;

export type EChartsInstance = ReturnType<typeof echarts.init>;
export { echarts };

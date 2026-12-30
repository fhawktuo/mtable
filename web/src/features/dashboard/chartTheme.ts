import { type PaletteColorKey } from '@/theme/palette';

/**
 * 图表的颜色。ECharts 画在 canvas 上，认不出 CSS 变量，所以在这里用 getComputedStyle 把 --mt-* 读成具体色值；
 * 组件代码里不出现任何写死的色值，换主题时图表跟着走。
 */
export interface ChartTheme {
  primary: string;
  /** 负值统一用危险色 */
  danger: string;
  text: string;
  textMuted: string;
  border: string;
  panel: string;
  tooltipBg: string;
  tooltipText: string;
  /** 默认系列色，显式选项颜色单独读取 */
  palette: string[];
  /** 取某个选项色（含 Light 变体）的实际色值 */
  paletteOf: (color: PaletteColorKey | null | undefined) => string;
}

const FALLBACK = 'currentColor';

function readVar(name: string): string {
  if (typeof document === 'undefined') return FALLBACK;
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || FALLBACK;
}

/** 读一次当前主题；主题是静态的，模块加载时读一次即可（测试环境下拿不到变量时用 currentColor 兜底） */
export function readChartTheme(): ChartTheme {
  const cache = new Map<string, string>();
  const read = (name: string) => {
    let v = cache.get(name);
    if (v === undefined) {
      v = readVar(name);
      cache.set(name, v);
    }
    return v;
  };
  const paletteOf = (color: PaletteColorKey | null | undefined) => (color ? read('--mt-pal-' + color.replace(/Light$/, '')) : FALLBACK);
  return {
    primary: read('--mt-primary'),
    danger: read('--mt-danger'),
    text: read('--mt-text'),
    textMuted: read('--mt-text-3'),
    border: read('--mt-border'),
    panel: read('--mt-panel'),
    // 深色底 + 浅色字：用文字色当提示框底，面板色当字色
    tooltipBg: read('--mt-text'),
    tooltipText: read('--mt-panel'),
    palette: Array.from({ length: 11 }, (_, i) => read('--mt-chart-' + (i + 1))),
    paletteOf,
  };
}

import type { ThemeConfig } from 'antd';

/**
 * antd 主题令牌。TS 读不了 CSS 变量，所以这里维护一份与 tokens.css 同值的常量：
 * 改颜色时两处一起改。src 下只有本文件与 tokens.css 允许出现色值（scripts/check-hex.mjs 校验）。
 */
export const ANTD_TOKENS = {
  colorPrimary: '#1456F0', // = --mt-primary
  colorInfo: '#1456F0', // = --mt-primary
  colorSuccess: '#18A058', // = --mt-success
  colorWarning: '#B26A00', // = --mt-warning(antd 的 warning 文字色)
  colorError: '#D93026', // = --mt-danger
  colorText: '#1F2329', // = --mt-text
  colorTextSecondary: '#646A73', // = --mt-text-2
  colorTextTertiary: '#69717C', // = --mt-text-3
  colorTextQuaternary: '#BBBFC4', // = --mt-text-4
  colorBorder: '#D0D3D9', // = --mt-border-2
  colorBorderSecondary: '#E6E8EB', // = --mt-border
  colorBgLayout: '#F5F6F7', // = --mt-bg
  colorBgContainer: '#FFFFFF', // = --mt-panel
  colorBgElevated: '#FFFFFF', // = --mt-panel
} as const;

export const FONT_FAMILY =
  '-apple-system, "PingFang SC", "Microsoft YaHei", "Segoe UI", system-ui, sans-serif'; // = --mt-font-family

export const antdTheme: ThemeConfig = {
  token: {
    ...ANTD_TOKENS,
    fontFamily: FONT_FAMILY,
    fontSize: 14, // = --mt-text-base
    borderRadius: 6, // = --mt-radius-md
    controlHeight: 32,
    controlHeightSM: 24,
    lineWidth: 1,
    lineType: 'solid',
  },
  components: {
    Button: { controlHeight: 32, paddingInline: 12, fontSize: 13 },
    Input: { controlHeight: 32, paddingInline: 10 },
    InputNumber: { controlHeight: 32, paddingInline: 10 },
    Select: { controlHeight: 32, optionFontSize: 14 },
    DatePicker: { controlHeight: 32, paddingInline: 10 },
    Checkbox: { fontSize: 13 },
    Dropdown: { controlHeight: 32 },
    Drawer: { fontSize: 13 },
    Modal: { fontSize: 13 },
    Popover: { fontSize: 13 },
    Tooltip: { fontSize: 12 },
    Switch: { trackHeight: 18, trackMinWidth: 32, handleSize: 14 },
  },
};

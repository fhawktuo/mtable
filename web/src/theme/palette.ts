/**
 * 调色板（合同 §1.5）：11 个基础色 + 浅色变体（后缀 Light），共 22 个键。
 * 这里只做「键 → CSS 变量」的映射，色值本身在 tokens.css。
 */
export const PALETTE_BASE_KEYS = [
  'gray', 'brown', 'orange', 'yellow', 'green', 'cyan', 'blue', 'purple', 'pink', 'red', 'teal',
] as const;

export type PaletteBaseKey = (typeof PALETTE_BASE_KEYS)[number];
export type PaletteColorKey = PaletteBaseKey | `${PaletteBaseKey}Light`;

export const PALETTE_LIGHT_KEYS: PaletteColorKey[] = PALETTE_BASE_KEYS.map((k) => `${k}Light` as PaletteColorKey);
export const PALETTE_COLOR_KEYS: PaletteColorKey[] = [...PALETTE_BASE_KEYS, ...PALETTE_LIGHT_KEYS];

export function isPaletteColorKey(value: string | null | undefined): value is PaletteColorKey {
  return typeof value === 'string' && PALETTE_COLOR_KEYS.includes(value as PaletteColorKey);
}

function baseOf(key: string): PaletteBaseKey {
  return (key.endsWith('Light') ? key.slice(0, -5) : key) as PaletteBaseKey;
}

/** 实色变量（用于实心底，如 Base 图标）。 */
export function solidVar(color: string | null | undefined): string {
  const key = isPaletteColorKey(color) ? color : 'gray';
  return `var(--mt-pal-${key.replace('Light', '-light')})`;
}

/** chip 配色：浅色变体的键 → 浅底 + 深字；基础色键 → 对应浅底 + 实色字。 */
export function chipVars(color: string | null | undefined): { color: string; background: string } {
  const base = baseOf(isPaletteColorKey(color) ? color : 'gray');
  return { color: `var(--mt-pal-${base})`, background: `var(--mt-pal-${base}-light)` };
}

/** 实底上的文字色：浅色变体做底时用基础色字，否则用白色。 */
export function onSolidTextVar(color: string | null | undefined): string {
  const key = isPaletteColorKey(color) ? color : 'gray';
  return key.endsWith('Light') ? `var(--mt-pal-${baseOf(key)})` : 'var(--mt-on-color)';
}

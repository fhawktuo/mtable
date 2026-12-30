import { PALETTE_COLOR_KEYS, solidVar, type PaletteColorKey } from '@/theme/palette';
import { cn } from '@/shared/cn';

/** 22 色调色板（合同 §1.5） */
export function PaletteSwatches({ value, onChange, size = 22 }: { value: PaletteColorKey | null; onChange: (key: PaletteColorKey) => void; size?: number }) {
  return (
    <div className="flex flex-wrap gap-1.5">
      {PALETTE_COLOR_KEYS.map((key) => {
        const active = value === key;
        return (
          <button
            key={key}
            type="button"
            title={key}
            aria-label={key}
            onClick={() => onChange(key)}
            className={cn(
              'rounded-full border border-transparent cursor-pointer transition-transform hover:scale-110 focus:outline-none',
              active && 'ring-2 ring-primary ring-offset-2 ring-offset-panel',
            )}
            style={{ width: size, height: size, background: solidVar(key) }}
          />
        );
      })}
    </div>
  );
}

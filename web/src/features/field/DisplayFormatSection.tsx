import { Input, InputNumber, Select } from 'antd';
import type { Field } from '@/api/types';
import { CURRENCY_SYMBOL_MAX_SCALARS, DISPLAY_FORMATS, NUMBER_FORMAT_LABELS, formatByDisplay, sampleValueOf, trimZeros } from '@/shared/numberFormat';
import { displayOfDraft, withDisplayFormat, type DisplayDraft } from './fieldDraft';

/**
 * 公式 / 汇总 / 条件汇总的「显示格式」区块（合同 F1 §3）：下拉默认 = 普通数字（汇总列跟随被汇总字段），
 * 其余格式就地联动符号（货币）/ 满值（进度、评分）/ 小数位，并给实时样例；不用另开确认步骤。
 */
export function DisplayFormatSection({ draft, source, onChange }: { draft: DisplayDraft; onChange: (next: DisplayDraft) => void; source?: Field }) {
  const options = [
    // 默认项说明会跟随谁：汇总列继承被汇总字段的格式，公式列就是普通数字
    { value: '', label: source ? `默认（跟随「${source.name}」）` : '默认（普通数字）' },
    ...DISPLAY_FORMATS.map((f) => ({ value: f, label: NUMBER_FORMAT_LABELS[f] })),
  ];
  const display = displayOfDraft(draft);
  const sample = display ? sampleValueOf(display) : 0;
  return (
    <div className="flex flex-col gap-3" data-display-format-block>
      <div>
        <div className="text-xs text-text-3 mb-1.5">显示格式</div>
        <Select
          value={draft.format}
          options={options}
          data-display-format
          onChange={(format) => onChange(withDisplayFormat(draft, format))}
          style={{ width: '100%' }}
        />
      </div>
      {draft.format === 'currency' && (
        <div>
          <div className="text-xs text-text-3 mb-1.5">符号</div>
          <Input
            value={draft.symbol}
            maxLength={CURRENCY_SYMBOL_MAX_SCALARS * 2}
            data-display-symbol
            onChange={(e) => onChange({ ...draft, symbol: e.target.value })}
          />
        </div>
      )}
      {(draft.format === 'progress' || draft.format === 'rating') && (
        <div>
          <div className="text-xs text-text-3 mb-1.5">{draft.format === 'progress' ? '满值' : '满分'}</div>
          <InputNumber
            min={draft.format === 'rating' ? 1 : undefined}
            max={draft.format === 'rating' ? 10 : undefined}
            precision={draft.format === 'rating' ? 0 : undefined}
            value={draft.max}
            data-display-max
            onChange={(v) => onChange({ ...draft, max: typeof v === 'number' ? v : null })}
            style={{ width: 120 }}
          />
        </div>
      )}
      {display && (
        <>
          <div>
            <div className="text-xs text-text-3 mb-1.5">小数位数</div>
            <InputNumber min={0} max={8} precision={0} value={draft.precision} data-display-precision
              onChange={(v) => onChange({ ...draft, precision: typeof v === 'number' ? v : 2 })} style={{ width: 120 }} />
          </div>
          <div className="text-xs text-text-3" data-display-sample>样例：{trimZeros(String(sample))} → {formatByDisplay(display, sample)}</div>
        </>
      )}
    </div>
  );
}

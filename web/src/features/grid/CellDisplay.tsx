import { useMemberNames } from '@/features/members/MemberPicker';
import { isMemberType } from '@/shared/fieldMeta';
import { CheckSquareFilled, CheckSquareOutlined, StarFilled, StarOutlined } from '@ant-design/icons';
import type { CellValue, Field } from '@/api/types';
import { Chip } from '@/components/Chip';
import { DerivedError } from '@/components/DerivedError';
import { TextLink } from '@/components/TextLink';
import { displayText, formatNumberValue } from '@/shared/format';
import { choiceById, fieldValueType } from '@/shared/fieldMeta';
import { AttachmentChips } from '@/features/attachment/AttachmentChips';
import { asFileRefs } from '@/features/attachment/attachmentModel';
import { LinkChips } from '@/features/link/LinkChips';
import { cn } from '@/shared/cn';
import { LookupText, useLookupTables } from '@/shared/lookup';
import { GRAPHIC_LABELS, formatByDisplay, numberDisplayOf, progressRatioOf, ratingFilledOf } from '@/shared/numberFormat';
import { isBarcodeFormat, textFormatOfField } from '@/shared/textFormat';
import { useSnapshotMemberNames } from '@/shared/memberNames';

function oneLine(text: string): string {
  return text.replace(/\s*\n+\s*/g, ' ').trim();
}

/**
 * 数值的行内内容（合同 F1）：货币 / 百分比只有文字；进度条与星星只在网格和卡片里画，
 * 图形带无障碍名称（「进度 120%」「评分 3/5」），超界只截断图形，文字仍显示真实值。
 * 自身是行内元素，对齐与宽度交给外层（网格格子右对齐、看板卡片跟着文字流）。
 * 汇总列要靠当前可见的表（schema）找到被汇总字段来继承格式。
 */
export function NumberCell({ field, value, className }: { field: Field; value: CellValue; className?: string }) {
  const schema = useLookupTables();
  const display = numberDisplayOf(field, schema);
  const text = display ? formatByDisplay(display, value) : formatNumberValue(field, value, schema);
  const numeric = typeof value === 'number' && Number.isFinite(value);
  const graphicLabel = display && numeric ? GRAPHIC_LABELS[display.format] : undefined;
  if (!display || !graphicLabel) return <span className={cn(className, 'tabular-nums')}>{text}</span>;
  return (
    <span role="img" aria-label={`${graphicLabel} ${text}`} data-number-display={display.format}
      className={cn(className, 'tabular-nums inline-flex items-center gap-1.5')}>
      <span aria-hidden="true">
        {display.format === 'progress'
          ? <span className="inline-block w-12 h-1.5 rounded-full bg-border overflow-hidden align-middle">
              <span data-progress-fill className="block h-full rounded-full bg-primary" style={{ width: `${progressRatioOf(display, value) * 100}%` }} />
            </span>
          : Array.from({ length: display.max }, (_, i) => (i < ratingFilledOf(display, value)
            ? <StarFilled key={i} data-rating-star="filled" className="text-warning text-[10px]" />
            : <StarOutlined key={i} data-rating-star="empty" className="text-text-4 text-[10px]" />))}
      </span>
      <span aria-hidden="true">{text}</span>
    </span>
  );
}

/** 只读展示（按字段类型） */
export function CellDisplay({ field, value, timeZone, className, error }: { field: Field; value: CellValue; timeZone: string; className?: string; error?: string }) {
  const snapshot = useSnapshotMemberNames();
  useMemberNames(isMemberType(field.type) && !snapshot);
  const base = cn('mt-ellipsis', className);
  if (error) return <DerivedError field={field} error={error} />;
  // 数值列右对齐：外层撑满整格，行内的 NumberCell 靠 text-align 靠右
  const numberCell = (f: Field, v: CellValue) => (
    <span className={cn(base, 'tabular-nums text-right w-full')}>
      <NumberCell field={f} value={v} />
    </span>
  );
  switch (field.type) {
    case 'formula':
      // 公式列：数值结果只认 options.display（换成数字列再读 precision 就丢了公式身份），其余按结果类型走
      if (fieldValueType(field) === 'number') return numberCell(field, value);
      return <CellDisplay field={{ ...field, type: fieldValueType(field) }} value={value} timeZone={timeZone} className={className} />;
    case 'number':
      return numberCell(field, value);
    case 'autoNumber':
      return (
        <span className={cn(base, 'tabular-nums text-right w-full')}>
          {value === null || value === undefined ? '' : String(value)}
        </span>
      );
    case 'singleSelect': {
      if (value === null || value === undefined || value === '') return <span className={base} />;
      const choice = choiceById(field, value);
      if (choice) return <Chip name={choice.name} color={choice.color} />;
      return <span className={cn(base, 'text-text-3')}>选项不可用</span>;
    }
    case 'multiSelect': {
      if (!Array.isArray(value) || value.length === 0) return <span className={base} />;
      return (
        <span className="flex items-center gap-1 overflow-hidden">
          {value.map((id, i) => {
            const choice = choiceById(field, id);
            return <Chip key={`${id}-${i}`} name={choice?.name ?? '选项不可用'} color={choice?.color ?? null} />;
          })}
        </span>
      );
    }
    case 'checkbox':
      return value ? <CheckSquareFilled className="text-success" /> : <CheckSquareOutlined className="text-text-4" />;
    case 'date':
      return <span className={base}>{typeof value === 'string' ? value.slice(0, 10) : displayText(field, value, timeZone)}</span>;
    case 'dateTime':
    case 'createdAt':
    case 'updatedAt':
      return <span className={cn(base, 'tabular-nums text-text-2')}>{displayText(field, value, timeZone)}</span>;
    case 'singleLineText': {
      // 邮箱 / 网址 / 电话（合同 F3）：有效的值给 mailto / tel / 新窗口链接，其余（含无效历史值）只显示文本
      const format = textFormatOfField(field);
      if (isBarcodeFormat(format)) return <code className={base}>{String(value)}</code>;
      if (format === 'location') return <span className={base}>{String(value)}</span>;
      if (format === 'markdown' || format === 'ai') return <span className={base}>{oneLine(String(value))}</span>;
      if (format !== 'plain' && typeof value === 'string') return <TextLink format={format} value={value} className={className} />;
      return <span className={base}>{displayText(field, value, timeZone)}</span>;
    }
    case 'longText':
      return <span className={base}>{oneLine(typeof value === 'string' ? value : displayText(field, value, timeZone))}</span>;
    case 'attachment':
      if (snapshot) return <span className={base}>{displayText(field, value, timeZone)}</span>;
      // 表头 40 行高只露前几个，多出的 +N；行高 56 / 88 时由 GridArea 的 render 决定
      return <AttachmentChips items={asFileRefs(value)} size="sm" max={4} className={className} />;
    case 'link':
      // 关联：目标记录主字段文本 chips（合同 API-M7 §1；失效字段恒「已失效」）
      return <LinkChips field={field} value={value} className={className} />;
    case 'rollup':
    case 'conditionalRollup':
      // 汇总 / 条件汇总：agg=values（查找引用）是数组 → 逗号拼接文本；数值结果按列的显示格式（合同 F1）；
      // 日期类的 min/max 是 ISO 文本原样；失效恒 null → 空
      if (Array.isArray(value)) return <span className={base}><LookupText field={field} value={value} timeZone={timeZone} /></span>;
      if (typeof value !== 'number') return <span className={cn(base, 'tabular-nums text-right w-full')}>{value === null || value === undefined ? '' : String(value)}</span>;
      return numberCell(field, value);
    default:
      return <span className={base}>{displayText(field, value, timeZone, undefined, snapshot ?? undefined)}</span>;
  }
}

import type { Field, Table } from '@/api/types';
import { numberDisplayOf } from '@/shared/numberFormat';

/**
 * 组名要按显示格式重写的分组字段：关联列（用目标记录主字段）与解析出货币 / 百分比 / 进度 / 评分的
 * 数值列（number / 公式 / 汇总列，合同 F1）。普通数字与文本的组名保持原样文本，日期组名由
 * chartOptions 按粒度另行换算，都不在这里重写。
 * 这里只判断要不要重写；文本由 useGroupLabel → groupValueText 生成，数据 key 与下钻 filter 始终保持原值。
 */
export function relabelGroupField(field: Field | undefined, schema?: Table[]): boolean {
  if (!field) return false;
  if (field.type === 'link') return true;
  const display = numberDisplayOf(field, schema);
  return !!display && display.format !== 'number';
}

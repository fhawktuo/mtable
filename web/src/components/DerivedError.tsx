import type { Field } from '@/api/types';
import { isRollupType } from '@/shared/fieldMeta';

/** formulaErrors 同时承载公式和汇总列的逐行诊断。 */
export function DerivedError({ field, error }: { field: Field; error: string }) {
  return <span className="text-danger" title={error}>{isRollupType(field.type) ? '汇总失效' : '公式错误'}</span>;
}

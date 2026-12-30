import type { Field } from '@/api/types';
import { fieldValueType } from './fieldMeta.js';
import { OPERATORS_BY_TYPE } from './filterOps.js';

export function operatorsForField(field: Field) {
  return OPERATORS_BY_TYPE[fieldValueType(field)];
}

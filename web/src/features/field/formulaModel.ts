import type { Field } from '@/api/types';

const ID_REFERENCE = /\{([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\}/gi;

export function showFormula(source: string, fields: Field[]): string {
  return source.replace(ID_REFERENCE, (reference, id: string) => {
    const field = fields.find((f) => f.id === id);
    return field && !/[\[\]]/.test(field.name) && fields.filter((f) => f.name === field.name).length === 1
      ? `[${field.name}]` : reference;
  });
}

export function saveFormula(source: string, fields: Field[]): { expression: string; error?: string } {
  let error: string | undefined;
  const expression = source.replace(/\[([^\[\]]+)\]/g, (_, name: string) => {
    const matches = fields.filter((f) => f.name === name);
    if (matches.length !== 1) {
      error = `字段「${name}」不存在或名称不唯一`;
      return _;
    }
    return `{${matches[0]!.id}}`;
  });
  if (!error && /[\[\]]/.test(expression)) error = '字段引用缺少方括号';
  return { expression, error };
}

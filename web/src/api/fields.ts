import { http } from './client';
import type { CreateFieldInput, Field, UpdateFieldInput } from './types';

export function createField(tableId: string, input: CreateFieldInput) {
  return http.post<Field>(`/tables/${tableId}/fields`, input);
}

export function updateField(fieldId: string, input: UpdateFieldInput) {
  return http.patch<Field>(`/fields/${fieldId}`, input);
}

export function deleteField(fieldId: string) {
  return http.delete<void>(`/fields/${fieldId}`);
}

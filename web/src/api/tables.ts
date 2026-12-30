import { http } from './client';
import type { CreateTableInput, ListResponse, Table, UpdateTableInput } from './types';

export function listTables(baseId: string, signal?: AbortSignal) {
  return http.get<ListResponse<Table>>(`/bases/${baseId}/tables`, undefined, signal);
}

export function getTable(tableId: string) {
  return http.get<Table>(`/tables/${tableId}`);
}

export function createTable(baseId: string, input: CreateTableInput) {
  return http.post<Table>(`/bases/${baseId}/tables`, input);
}

export function updateTable(tableId: string, input: UpdateTableInput) {
  return http.patch<Table>(`/tables/${tableId}`, input);
}

export function deleteTable(tableId: string) {
  return http.delete<void>(`/tables/${tableId}`);
}

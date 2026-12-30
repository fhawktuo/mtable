import { http } from './client';
import type { Base, BaseDetail, CreateBaseInput, ListResponse, UpdateBaseInput } from './types';

export function listBases() {
  return http.get<ListResponse<Base>>('/bases');
}

export function getBase(baseId: string) {
  return http.get<BaseDetail>(`/bases/${baseId}`);
}

export function createBase(input: CreateBaseInput) {
  return http.post<Base>('/bases', input);
}

export function updateBase(baseId: string, input: UpdateBaseInput) {
  return http.patch<Base>(`/bases/${baseId}`, input);
}

export function deleteBase(baseId: string) {
  return http.delete<void>(`/bases/${baseId}`);
}

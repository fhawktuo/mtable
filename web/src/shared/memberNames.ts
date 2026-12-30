import { createContext, useContext } from 'react';

let names = new Map<string, string>();
export const SnapshotMemberNames = createContext<ReadonlyMap<string, string> | null>(null);

export function indexMemberNames(items: { id: string; name: string }[]) {
  const counts = new Map<string, number>();
  for (const { name } of items) counts.set(name, (counts.get(name) ?? 0) + 1);
  return new Map(items.map(({ id, name }) => [id, counts.get(name) === 1 ? name : `${name} · ${id.slice(-8)}`]));
}

export function replaceMemberNames(items: { id: string; name: string }[]) {
  names = indexMemberNames(items);
}

export function memberName(id: string, directory: ReadonlyMap<string, string> = names) {
  return directory.get(id) ?? `已离开成员 · ${id.slice(-8)}`;
}

export function useSnapshotMemberNames() {
  return useContext(SnapshotMemberNames);
}

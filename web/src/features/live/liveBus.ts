import { useSyncExternalStore } from 'react';
import type { LiveEvent } from '@/api/live';

/**
 * 全页一条 EventSource（LiveProvider），收到的帧都扔到这条总线上；谁关心谁订阅。
 * mock 的 dev server 也实现 /api/v1/events，所以这里不用区分真假后端。
 */
type Listener = (ev: LiveEvent) => void;
const listeners = new Set<Listener>();

export function emitLive(ev: LiveEvent): void {
  for (const l of [...listeners]) l(ev);
}

export function subscribeLive(l: Listener): () => void {
  listeners.add(l);
  return () => {
    listeners.delete(l);
  };
}

export type LiveStatus = 'connecting' | 'open' | 'down';

let status: LiveStatus = 'connecting';
const statusListeners = new Set<() => void>();

export function setLiveStatus(next: LiveStatus): void {
  if (next === status) return;
  status = next;
  for (const l of statusListeners) l();
}

function subscribeStatus(l: () => void): () => void {
  statusListeners.add(l);
  return () => {
    statusListeners.delete(l);
  };
}

export function useLiveStatus(): LiveStatus {
  return useSyncExternalStore(subscribeStatus, () => status);
}

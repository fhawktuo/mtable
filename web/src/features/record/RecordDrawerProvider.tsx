import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { useParams, useSearchParams } from 'react-router';
import type { GridView, RecordData, RecordItem, Table } from '@/api';
import { RecordDrawer } from './RecordDrawer';

export type DrawerTab = 'fields' | 'history' | 'comments';

type OpenState =
  | { key: string; kind: 'record'; recordId: string; tab?: DrawerTab; anchor?: CommentsAnchor }
  | { key: string; kind: 'new'; preset: RecordData }
  | null;

/** 开到「评论」页签时顺带定位：评论框默认就这个单元格、高亮并滚到这一串 */
export interface CommentsAnchor {
  fieldId?: string | null;
  commentId?: string | null;
}

export interface RecordDrawerApi {
  /** 打开已有记录（可以直接落到某个页签，比如单元格角标 → 评论） */
  open: (recordId: string, tab?: DrawerTab, anchor?: CommentsAnchor) => void;
  /** 新建记录（可预填一些字段的值） */
  openNew: (preset?: RecordData) => void;
  /** 锁定视图的临时配置只在当前页面生效。 */
  setPageView: (view: GridView | null) => void;
  /** 订阅保存成功后的记录：视图据此局部更新或重取 */
  subscribe: (listener: (record: RecordItem) => void) => () => void;
}

const RecordDrawerContext = createContext<RecordDrawerApi | null>(null);

export function useRecordDrawer(): RecordDrawerApi {
  const api = useContext(RecordDrawerContext);
  if (!api) throw new Error('useRecordDrawer 必须在 RecordDrawerProvider 里使用');
  return api;
}

/** 记录详情抽屉的宿主：网格 / 看板 / 日历 / 甘特通过 useRecordDrawer().open 打开 */
export function RecordDrawerProvider({ table, children }: { table: Table; children: ReactNode }) {
  const [state, setState] = useState<OpenState>(null);
  const { viewId } = useParams();
  const [pageView, setPageView] = useState<GridView | null>(null);
  const view = pageView && pageView.id === viewId ? pageView : table.views.find((item) => item.id === viewId);
  const newSession = useRef(0);
  const [params, setParams] = useSearchParams();
  const linkedRecordId = params.get('record');
  const linkedComments = params.get('comments') === '1';
  const linkedCommentId = params.get('comment');
  const previousLink = useRef<string | null>(null);
  const listeners = useRef(new Set<(record: RecordItem) => void>());
  const api = useMemo<RecordDrawerApi>(() => ({
    open: (recordId, tab, anchor) => setState((current) => ({
      key: current?.kind === 'record' && current.recordId === recordId ? current.key : recordId,
      kind: 'record', recordId, tab, anchor,
    })),
    openNew: (preset = {}) => setState({ key: 'new-' + ++newSession.current, kind: 'new', preset }),
    setPageView,
    subscribe: (listener) => {
      listeners.current.add(listener);
      return () => {
        listeners.current.delete(listener);
      };
    },
  }), []);
  // 链接参数保留到关闭抽屉，路由重挂载时仍能恢复记录和评论位置。
  useEffect(() => {
    const previous = previousLink.current;
    previousLink.current = linkedRecordId;
    if (linkedRecordId) {
      api.open(linkedRecordId, linkedComments ? 'comments' : undefined, linkedCommentId ? { commentId: linkedCommentId } : undefined);
    } else if (previous) {
      // 浏览器后退离开链接时，关闭由该链接打开的记录。
      setState((current) => current?.kind === 'record' && current.recordId === previous ? null : current);
    }
  }, [linkedRecordId, linkedComments, linkedCommentId, api]);
  const close = () => {
    setState(null);
    if (!linkedRecordId) return;
    setParams((current) => {
      const next = new URLSearchParams(current);
      next.delete('record');
      next.delete('comments');
      next.delete('comment');
      return next;
    }, { replace: true });
  };
  const notify = useCallback((record: RecordItem) => {
    for (const listener of listeners.current) listener(record);
  }, []);
  return (
    <RecordDrawerContext.Provider value={api}>
      {children}
      {state && (
        <RecordDrawer
          key={state.key}
          open
          table={table}
          hiddenFieldIds={view?.type === 'grid' ? view.config.hiddenFieldIds : undefined}
          recordId={state.kind === 'record' ? state.recordId : null}
          initialTab={state.kind === 'record' ? state.tab : undefined}
          commentsAnchor={state.kind === 'record' ? state.anchor : undefined}
          preset={state.kind === 'new' ? state.preset : null}
          onClose={close}
          onSaved={notify}
          onCreated={(record) => {
            notify(record);
            // 保留这次打开的组件实例，POST 期间追加的草稿和上传都能接着用。
            setState((current) => current?.key === state.key
              ? { key: state.key, kind: 'record', recordId: record.id }
              : current);
          }}
        />
      )}
    </RecordDrawerContext.Provider>
  );
}

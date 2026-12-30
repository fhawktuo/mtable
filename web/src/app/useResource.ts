import { useCallback, useEffect, useRef, useState, type Dispatch, type SetStateAction } from 'react';
import { errorMessage } from '@/api/client';

export interface Resource<T> {
  data: T | null;
  error: string | null;
  /** 原始错误对象（用于按错误码分流） */
  errorObj: unknown;
  loading: boolean;
  /** 保留当前数据重新请求 */
  reload: () => Promise<void>;
  /** 本地替换（例如用接口返回的新对象覆盖） */
  setData: Dispatch<SetStateAction<T | null>>;
}

/** 极简的服务端数据读取钩子：不缓存，依赖变了就重取。 */
export function useResource<T>(fetcher: () => Promise<T>, deps: readonly unknown[]): Resource<T> {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [errorObj, setErrorObj] = useState<unknown>(null);
  const [loading, setLoading] = useState(true);
  const key = JSON.stringify(deps);
  const keyRef = useRef(key);
  const fetcherRef = useRef(fetcher);
  fetcherRef.current = fetcher;
  const versionRef = useRef(0);

  const run = useCallback(async (reset: boolean) => {
    const v = ++versionRef.current;
    if (reset) {
      setData(null);
    }
    setError(null);
    setErrorObj(null);
    setLoading(true);
    try {
      const result = await fetcherRef.current();
      if (v !== versionRef.current) return;
      setData(result);
    } catch (err) {
      if (v !== versionRef.current) return;
      setError(errorMessage(err));
      setErrorObj(err);
    } finally {
      if (v === versionRef.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    const changed = keyRef.current !== key;
    keyRef.current = key;
    void run(changed);
    return () => {
      versionRef.current += 1;
    };
  }, [key, run]);

  return { data, error, errorObj, loading, reload: () => run(false), setData };
}
import { useState } from 'react';
import { Alert, Button } from 'antd';
import { errorMessage } from '@/api/client';
import { testStorage, type SettingsDoc, type StorageTestResult } from '@/api/settings';

/** 存储页签的「测试连接」（合同 API-M9 §2.3）：用屏幕上填的（还没保存的）设置写读删一个探针对象。
 *  密钥留空就用已保存的（后端补）。 */
export function StorageTestCard({
  draft,
  activeStorage,
  canEdit,
  dirty,
}: {
  draft: SettingsDoc;
  activeStorage: string;
  canEdit: boolean;
  dirty: boolean;
}) {
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<StorageTestResult | null>(null);

  const run = async () => {
    setBusy(true);
    try {
      setResult(await testStorage(draft.storage));
    } catch (err) {
      setResult({ ok: false, latencyMs: 0, error: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="min-w-0 rounded-lg border border-border bg-panel p-4 flex flex-col gap-3 [overflow-wrap:anywhere]" data-settings-storage-test>
      <div className="flex items-start justify-between gap-4">
        <div>
          <h2 className="text-sm font-medium text-text">测试连接</h2>
          <p className="text-xs text-text-3 mt-0.5">用现在填的设置（不用先保存）写读删一个探针对象；密钥留空就用已保存的。</p>
        </div>
        <Button onClick={() => void run()} loading={busy} disabled={!canEdit} data-settings-storage-test-btn>
          测试连接
        </Button>
      </div>
      <p className="text-xs text-text-3">
        当前生效：<span className="font-mono text-text-2" data-settings-active-storage>{activeStorage}</span>
      </p>
      {result && (
        <Alert
          type={result.ok ? 'success' : 'error'}
          showIcon
          data-settings-storage-test-result={result.ok ? 'ok' : 'fail'}
          message={result.ok ? `可以用，${result.latencyMs} ms${dirty ? ' · 还没保存，保存后才切换' : ''}` : '连不上'}
          description={!result.ok && result.error ? result.error : undefined}
        />
      )}
    </section>
  );
}
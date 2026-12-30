import { getRun, listAutomations } from '@/api/automations';
import { ApiError } from '@/api/client';

/** 只在用户打开关联运行时查询，分批限制并发。 */
export async function findAutomationRun(baseId: string, runId: string): Promise<string | null> {
  const { items } = await listAutomations(baseId);
  for (let i = 0; i < items.length; i += 8) {
    const matches = await Promise.all(items.slice(i, i + 8).map(async (automation) => {
      try { await getRun(automation.id, runId); return automation.id; }
      catch (error) {
        if (error instanceof ApiError && error.status === 404) return null;
        throw error;
      }
    }));
    const match = matches.find((id) => id !== null);
    if (match) return match;
  }
  return null;
}

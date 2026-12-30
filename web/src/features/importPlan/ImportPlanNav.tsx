import { useLocation, useNavigate } from 'react-router';
import { FileSyncOutlined } from '@ant-design/icons';
import { plansApi } from '@/api/importPlans';
import { useResource } from '@/app/useResource';
import { useAuthStore } from '@/store/auth';
import { roleAtLeast } from '@/features/members/membersModel';

/** 仅展示已有方案，供迁移和查看历史运行。 */
export function ImportPlanNav({ baseId, activeId, version, query }: {
  baseId: string; activeId: string; version: number; query: string;
}) {
  const navigate = useNavigate();
  const location = useLocation();
  const role = useAuthStore((s) => s.me?.workspace?.role);
  const canEdit = roleAtLeast(role, 'editor');
  const res = useResource(() => canEdit ? plansApi.list(baseId) : Promise.resolve({ items: [] }), [baseId, version, canEdit, location.pathname]);
  const plans = (res.data?.items ?? []).filter((p) => !query || p.name.toLocaleLowerCase().includes(query));
  if (!plans.length) return null;
  return <>
    <div className="mt-4 px-2 pb-1 mt-section-label">旧导入方案</div>
    {plans.map((p) => <button type="button" key={p.id} data-nav-match onClick={() => navigate(`/bases/${baseId}/import-plans/${p.id}`)}
      className={`w-full h-8 px-2 rounded-md flex items-center gap-2 text-sm cursor-pointer ${activeId === p.id ? 'bg-primary-weak text-primary' : 'text-text-2 hover:bg-panel-3'}`}
      aria-current={activeId === p.id ? 'page' : undefined}>
      <FileSyncOutlined className="shrink-0" /><span className="mt-ellipsis">{p.name}</span>
    </button>)}
  </>;
}

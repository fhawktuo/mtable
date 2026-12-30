import { useState } from 'react';
import { Alert, App, Button } from 'antd';
import { getAuditStatus, listAuditAnchors, verifyAudit, type AuditAnchorPage, type AuditStatus, type ExternalCheck } from '@/api/audit';
import { errorMessage } from '@/api/client';
import { useResource } from '@/app/useResource';
import { LoadError, Loading } from '@/components/LoadState';
import { relativeTime } from '@/features/notification/notificationModel';
import { cn } from '@/shared/cn';
import { brokenTotal, chainLabel, reasonLabel, shortHash, sinkLabel } from './auditModel';
import { AuditLogPanel } from './AuditLogPanel';

type Busy = null | 'inc' | 'full' | 'ext';

/** 系统设置 → 审计（合同 API-M10 §3）：四条链的状态、锚点状况、手动校验、锚点列表。只读不算，算在 worker。 */
export function AuditPanel() {
  const { message } = App.useApp();
  const out = useResource(() => getAuditStatus(), []);
  const [busy, setBusy] = useState<Busy>(null);

  const run = async (mode: Exclude<Busy, null>) => {
    setBusy(mode);
    const full = mode === 'full';
    const external = mode === 'ext';
    try {
      const s = await verifyAudit(full, external);
      out.setData(s);
      if (s.error) message.error(`校验没跑完：${s.error}`);
      else if (!s.ok) message.warning(`发现 ${brokenTotal(s)} 处断点，看下面的红字`);
      else if (external) {
        const e = s.external;
        if (e?.ok) message.success(`从数据库之外读回 ${e.compared} 个锚点，全部一致`);
        else message.warning(e?.error ?? '外部锚点对不上');
      } else message.success(full ? '从头对了一遍，全部一致' : '新入链的行全部一致');
    } catch (err) {
      message.error(`校验失败：${errorMessage(err)}`);
    } finally {
      setBusy(null);
    }
  };

  if (out.error) return <LoadError message={out.error} onRetry={() => void out.reload()} />;
  if (!out.data) return <Loading />;
  const s = out.data;
  const total = brokenTotal(s);

  return (
    <div className="flex flex-col gap-6" data-audit-panel>
      <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-3" data-audit-status>
        <div className="flex items-start justify-between gap-4">
          <div>
            <h3 className="text-sm font-medium text-text">审计链</h3>
            <p className="text-xs text-text-3 mt-1">每张日志表一条哈希链：记录被改、被删、链被动过，这里都对得出来。后台每 10 秒增量校验一次；从头校验要走完所有链行，大库上慢。</p>
          </div>
          <div className="flex gap-2 shrink-0">
            <Button size="small" loading={busy === 'inc'} disabled={busy !== null} onClick={() => void run('inc')} data-audit-verify="inc">
              校验新入链的行
            </Button>
            <Button size="small" loading={busy === 'full'} disabled={busy !== null} onClick={() => void run('full')} data-audit-verify="full">
              从头校验
            </Button>
          </div>
        </div>
        {s.checkedAt === null ? (
          <p className="text-sm text-text-3">还没校验过。</p>
        ) : (
          <p className="text-sm" data-audit-summary>
            上次校验 {relativeTime(s.checkedAt)} · {s.full ? '从头' : '增量'} ·{' '}
            {s.ok ? <span className="text-success font-medium">全部一致</span> : <span className="text-danger font-medium">发现 {total} 处断点</span>}
          </p>
        )}
        {s.error && <Alert type="error" showIcon message={`校验没跑完：${s.error}`} />}
        {s.chains.length > 0 && (
          <div className="overflow-x-auto">
            <table className="w-full text-xs">
              <thead>
                <tr className="text-left text-text-3">
                  <th className="py-1.5 pr-3 font-normal">链</th>
                  <th className="py-1.5 pr-3 font-normal text-right">入链</th>
                  <th className="py-1.5 pr-3 font-normal text-right">已校验到</th>
                  <th className="py-1.5 pr-3 font-normal text-right">正常</th>
                  <th className="py-1.5 pr-3 font-normal text-right">按期清理</th>
                  <th className="py-1.5 pr-3 font-normal text-right">已释放</th>
                  <th className="py-1.5 pr-3 font-normal text-right">断点</th>
                  <th className="py-1.5 font-normal text-right">游离</th>
                </tr>
              </thead>
              <tbody>
                {s.chains.map((c) => {
                  const bad = c.brokenTotal > 0 || c.unlinked > 0 || c.seq !== c.verifiedSeq;
                  return (
                    <tr key={c.chain} className={cn('border-t border-border', bad && 'text-danger')} data-audit-chain={c.chain}>
                      <td className="py-1.5 pr-3">
                        <span className="text-text">{chainLabel(c.chain)}</span>
                        <span className="text-text-3 ml-1.5">{c.chain}</span>
                      </td>
                      <td className="py-1.5 pr-3 text-right tabular-nums">{c.seq}</td>
                      <td className="py-1.5 pr-3 text-right tabular-nums" title={c.verifiedHead}>{c.verifiedSeq}</td>
                      <td className={cn('py-1.5 pr-3 text-right tabular-nums', !bad && 'text-text-2')}>{c.ok}</td>
                      <td className={cn('py-1.5 pr-3 text-right tabular-nums', !bad && 'text-text-2')}>{c.purged}</td>
                      <td className={cn('py-1.5 pr-3 text-right tabular-nums', !bad && 'text-text-2')}>{c.released}</td>
                      <td className="py-1.5 pr-3 text-right tabular-nums">{c.brokenTotal}</td>
                      <td className="py-1.5 text-right tabular-nums">{c.unlinked}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
        {s.chains.some((c) => c.broken.length > 0) && (
          <ul className="flex flex-col gap-1 text-xs" data-audit-broken-list>
            {s.chains.flatMap((c) => c.broken.map((b) => (
              <li key={`${c.chain}:${b.seq}`} className="text-danger" data-audit-broken={b.seq}>
                {chainLabel(c.chain)} · 第 {b.seq} 条 · {reasonLabel(b.reason)}
                {b.rowId && <span className="text-text-3 ml-1.5">行 {b.rowId}</span>}
              </li>
            )))}
          </ul>
        )}
        <p className="text-[11px] text-text-3">
          按期清理 = 行到了保留期被删（黄）；已释放 = 回收站彻底删除前登记过（灰）；游离 = 日志表里有、链里没有的行；断点 = 链或行对不上的地方。只记数、不改数据。
        </p>
      </section>
      <AnchorHealthCard s={s} busy={busy} onExternal={() => void run('ext')} />
      <ReconcileCard s={s} />
      <AnchorsCard />
      <AuditLogPanel />
    </div>
  );
}

/** 锚点状况：最新锚点、有没有欠着、写到哪儿了、从数据库之外读回来对不对得上 */
function AnchorHealthCard({ s, busy, onExternal }: { s: AuditStatus; busy: Busy; onExternal: () => void }) {
  const a = s.anchor;
  const targets = a.sinks.map(sinkLabel).join('、');
  return (
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-3" data-audit-anchor-health>
      <div className="flex items-start justify-between gap-4">
        <div>
          <h3 className="text-sm font-medium text-text">锚点</h3>
          <p className="text-xs text-text-3 mt-1">所有链头打包成一行哈希，写到数据库之外（对象存储 Object Lock、钉钉审计群）。数据库整个被换掉也能对出来。</p>
        </div>
        <Button size="small" className="shrink-0" loading={busy === 'ext'} disabled={busy !== null} onClick={onExternal} data-audit-verify="ext">
          核对外部锚点
        </Button>
      </div>
      <p className="text-sm text-text-2" data-audit-anchor-summary>
        {a.latestAt === null
          ? '还没有锚点。'
          : <>最新锚点 #{a.latestSeq} · {relativeTime(a.latestAt)}{a.pending && <span className="text-warning"> · 链头已变化，等下一个节拍</span>}</>}
      </p>
      {a.sinks.length === 0 && (
        <Alert type="warning" showIcon message="没有启用任何锚点目标" description="数据库之外没有副本，整库被换掉时对不出来。在下面的表单里开 Object Lock 或钉钉。" />
      )}
      {a.overdue && (
        <Alert type="error" showIcon data-audit-anchor-overdue message="链头已经变化，但超过告警时长还没有写出新锚点" description="检查 worker 是否在跑、锚点目标的配置是否正确。" />
      )}
      {a.unpublished > 0 && <Alert type="warning" showIcon message={`有 ${a.unpublished} 个锚点还没写到 ${targets}`} />}
      {a.error && <Alert type="error" showIcon message={`写锚点失败：${a.error}`} />}
      {s.anchorVerification && !s.anchorVerification.ok && (
        <Alert type="error" showIcon message="锚点校验发现异常"
          description={[
            ...s.anchorVerification.broken.map((seq) => `锚点 #${seq} 的哈希或前身不一致`),
            ...s.anchorVerification.headMismatches.map((chain) => `${chain} 与锚点记录的链头不一致`),
          ].join('，')} />
      )}
      <ExternalResult e={s.external} />
    </section>
  );
}

function ReconcileCard({ s }: { s: AuditStatus }) {
  const r = s.reconcile ?? null;
  return (
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-3" data-audit-reconcile>
      <div>
        <h3 className="text-sm font-medium text-text">对账</h3>
        <p className="text-xs text-text-3 mt-1">链只保证「进了历史的那行没被动过」；对账再看另一头：每条记录改过几次（version），历史里就该有几行。每 10 分钟一次，只看保留期内建的记录。</p>
      </div>
      {r === null ? (
        <p className="text-xs text-text-3" data-audit-reconcile="none">还没对过账（worker 启动后第一次校验时跑）。</p>
      ) : r.error !== null ? (
        <Alert type="error" showIcon data-audit-reconcile="error" message={`对账失败：${r.error}`} />
      ) : r.gapTotal === 0 ? (
        <p className="text-xs text-success" data-audit-reconcile="ok">
          看了 {r.records} 条记录，version 和历史全部对得上 · {relativeTime(r.checkedAt)}
        </p>
      ) : (
        <Alert
          type="error"
          showIcon
          data-audit-reconcile="gaps"
          message={`${r.records} 条记录里有 ${r.gapTotal} 条对不上：有修改没进历史`}
          description={r.gaps
            .slice(0, 5)
            .map((g) => `${g.tableName} · ${g.recordId.slice(0, 8)} · version ${g.version}，历史 ${g.revisions} 行`)
            .join('；')}
        />
      )}
    </section>
  );
}

function ExternalResult({ e }: { e: ExternalCheck | null }) {
  if (!e) return <p className="text-xs text-text-3">还没从数据库之外核对过。点「核对外部锚点」把最新的锚点从桶里读回来比对。</p>;
  if (e.ok) {
    return (
      <p className="text-xs text-success" data-audit-external="ok">
        从数据库之外读回 {e.compared} 个锚点，全部一致 · {relativeTime(e.checkedAt)}
      </p>
    );
  }
  return (
    <div className="text-xs text-danger flex flex-col gap-0.5" data-audit-external="failed">
      <p>{e.error ?? '外部锚点对不上'}</p>
      {e.mismatched.length > 0 && <p>内容：{e.mismatched.map((n) => `#${n}`).join('、')}</p>}
      {e.missing.length > 0 && <p>库里有、桶里没有：{e.missing.map((n) => `#${n}`).join('、')}</p>}
      {e.extra.length > 0 && <p>桶里有、库里没有（库里的锚点被删了）：{e.extra.map((n) => `#${n}`).join('、')}</p>}
    </div>
  );
}

function AnchorsCard() {
  const out = useResource(() => listAuditAnchors(), []);
  if (out.error) return <LoadError message={out.error} onRetry={() => void out.reload()} />;
  const page: AuditAnchorPage | null = out.data;
  const more = async () => {
    if (!page?.nextCursor) return;
    const next = await listAuditAnchors(50, page.nextCursor);
    out.setData({ anchors: [...page.anchors, ...next.anchors], nextCursor: next.nextCursor });
  };
  return (
    <section className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-2" data-audit-anchors>
      <h3 className="text-sm font-medium text-text">锚点列表</h3>
      <p className="text-xs text-text-3">每个锚点记着当时所有链的头；它自己的前身哈希也在里面，锚点本身也是一条链。</p>
      {!page ? (
        <Loading />
      ) : page.anchors.length === 0 ? (
        <p className="text-xs text-text-3">还没有锚点。</p>
      ) : (
        <ul className="flex flex-col gap-1.5">
          {page.anchors.map((a) => (
            <li key={a.seq} className="text-xs text-text-2 flex flex-wrap gap-x-3" data-audit-anchor={a.seq}>
              <span className="text-text">#{a.seq}</span>
              <span>{relativeTime(a.createdAt)}</span>
              <span className="font-mono" title={a.hash}>{shortHash(a.hash)}</span>
              <span className="text-text-3">
                {a.published.length > 0
                  ? `已发布：${a.published.map((p) => `${sinkLabel(p.sink)}（${relativeTime(p.at)}）`).join('、')}`
                  : '还没发布出去'}
              </span>
            </li>
          ))}
        </ul>
      )}
      {page && page.nextCursor && (
        <div>
          <Button size="small" onClick={() => void more()}>
            更早的锚点
          </Button>
        </div>
      )}
    </section>
  );
}

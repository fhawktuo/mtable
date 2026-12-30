import { useEffect, useMemo, useState } from 'react';
import { CopyOutlined, EyeOutlined, LinkOutlined, PlusOutlined, ReloadOutlined, StopOutlined } from '@ant-design/icons';
import { App, Button, Checkbox, Input, Modal, Popconfirm, Select, Tag } from 'antd';
import dayjs from 'dayjs';
import type { Field, PublicLinkCreated, PublicLinkInfo, Table, View } from '@/api';
import { ApiError, errorMessage } from '@/api/client';
import { createPublicLink, listPublicLinks, publicShareUrl, revokePublicLink, rotatePublicLink } from '@/api/publicShares';
import { PUBLISHABLE_TYPES } from '@/api/publicShares';
import { TypeIcon } from '@/components/TypeIcon';
import { FIELD_TYPE_LABELS } from '@/shared/fieldMeta';

type Expiry = '1d' | '7d' | '30d' | 'never';
const EXPIRY_OPTIONS: { value: Expiry; label: string }[] = [
  { value: '1d', label: '1 天' },
  { value: '7d', label: '7 天' },
  { value: '30d', label: '30 天' },
  { value: 'never', label: '长期有效' },
];

function expiresAtOf(expiry: Expiry): string | null {
  if (expiry === 'never') return null;
  const days = Number(expiry.slice(0, -1));
  return dayjs().add(days, 'day').toISOString();
}

/** 关联仅公开标签，附件下载由访客接口逐次验证。 */
export function publishableFields(table: Table): Field[] {
  return table.fields.filter((f) => PUBLISHABLE_TYPES.has(f.type) || f.type === 'link' || f.type === 'attachment');
}

function describeExpiry(iso: string | null): string {
  if (!iso) return '长期有效';
  const at = dayjs(iso);
  return `${at.isAfter(dayjs()) ? '有效至' : '已过期于'} ${at.format('YYYY-MM-DD HH:mm')}`;
}

function isExpired(link: PublicLinkInfo): boolean {
  return link.expiresAt !== null && !dayjs(link.expiresAt).isAfter(dayjs());
}

/**
 * 视图的公开链接管理：列表（轮换 / 撤销）+ 新建（勾选公开字段、可选密码与有效期）。
 * token 原文只在创建 / 轮换后的那一次展示里出现，之后只显示「有链接」。
 */
export function PublicLinksModal({ table, view, open, onClose }: { table: Table; view: View; open: boolean; onClose: () => void }) {
  const { message } = App.useApp();
  const [links, setLinks] = useState<PublicLinkInfo[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [mode, setMode] = useState<'list' | 'create'>('list');
  const [picked, setPicked] = useState<string[]>([]);
  const [usePassword, setUsePassword] = useState(false);
  const [password, setPassword] = useState('');
  const [expiry, setExpiry] = useState<Expiry>('7d');
  const [busy, setBusy] = useState(false);
  /** 刚创建 / 轮换出来的 token：只显示这一次 */
  const [fresh, setFresh] = useState<PublicLinkCreated | null>(null);

  const fields = useMemo(() => {
    const hidden = view.type === 'grid' ? view.config?.hiddenFieldIds ?? [] : [];
    return publishableFields(table).filter((field) =>
      !hidden.includes(field.id) && (view.type !== 'calendar' || PUBLISHABLE_TYPES.has(field.type)));
  }, [table, view]);
  const nameOf = useMemo(() => new Map(table.fields.map((f) => [f.id, f.name])), [table]);

  const refresh = async () => {
    setLoading(true);
    try {
      const res = await listPublicLinks(view.id);
      setLinks(res.items);
    } catch (err) {
      message.error(`读取公开链接失败：${errorMessage(err)}`);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (!open) return;
    setFresh(null);
    setMode('list');
    setPicked(fields.filter((field) => PUBLISHABLE_TYPES.has(field.type)).map((f) => f.id));
    setUsePassword(false);
    setPassword('');
    setExpiry('7d');
    void refresh();
    // 只在打开时读一次；之后的增删改由本组件自己维护
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, view.id]);

  const freshUrl = fresh ? publicShareUrl(window.location.origin, fresh.token) : null;

  const copy = async () => {
    if (!freshUrl) return;
    try {
      await navigator.clipboard.writeText(freshUrl);
      message.success('链接已复制');
    } catch {
      message.info('浏览器不允许自动复制，请手动选中链接复制');
    }
  };

  const submit = async () => {
    if (picked.length === 0) {
      message.warning('至少勾选一个字段');
      return;
    }
    if (usePassword && password.length < 4) {
      message.warning('密码至少 4 个字符');
      return;
    }
    setBusy(true);
    try {
      const created = await createPublicLink(view.id, {
        fieldIds: picked,
        password: usePassword ? password : null,
        expiresAt: expiresAtOf(expiry),
      });
      setFresh(created);
      setLinks((old) => [created, ...(old ?? [])]);
      message.success('公开链接已创建');
    } catch (err) {
      message.error(`创建失败：${errorMessage(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const rotate = async (link: PublicLinkInfo) => {
    if (isExpired(link)) {
      message.warning('链接已过期，请新建一条链接');
      return;
    }
    setBusy(true);
    try {
      const res = await rotatePublicLink(link.id);
      setFresh({ ...link, version: res.version, token: res.token, updatedAt: new Date().toISOString() });
      setLinks((old) => (old ?? []).map((l) => (l.id === link.id ? { ...l, version: res.version } : l)));
      message.success('已轮换，旧链接与旧授权立即失效');
    } catch (err) {
      message.error(`轮换失败：${errorMessage(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const revoke = async (link: PublicLinkInfo) => {
    setBusy(true);
    try {
      await revokePublicLink(link.id);
      setLinks((old) => (old ?? []).filter((l) => l.id !== link.id));
      if (fresh?.id === link.id) setFresh(null);
      message.success('已撤销');
    } catch (err) {
      if (ApiError.is(err) && err.status === 404) setLinks((old) => (old ?? []).filter((l) => l.id !== link.id));
      else message.error(`撤销失败：${errorMessage(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const toggle = (id: string, on: boolean) =>
    setPicked((old) => (on ? Array.from(new Set([...old, id])) : old.filter((x) => x !== id)));

  return (
    <Modal
      open={open}
      title={<>公开链接 · {view.name}</>}
      footer={null}
      onCancel={onClose}
      width={640}
      destroyOnHidden
      data-public-links-modal
    >
      {fresh && freshUrl ? (
        <div className="flex flex-col gap-3" data-public-link-fresh>
          <div className="rounded-lg bg-primary-weak text-primary px-3 py-2 text-sm">
            链接已生成，<b>只显示这一次</b>；关掉后可以轮换得到新链接。
          </div>
          <Input readOnly value={freshUrl} data-public-link-url />
          <div className="flex flex-wrap gap-2">
            <Button type="primary" icon={<CopyOutlined />} onClick={() => void copy()} data-public-link-copy>复制链接</Button>
            <Button icon={<EyeOutlined />} onClick={() => window.open(freshUrl, '_blank', 'noopener')} data-public-link-preview>在新标签页预览</Button>
            <span className="self-center text-xs text-text-3">新标签页与当前浏览器共用登录态，只用来预览版式；真实访客看不到登录后的东西</span>
            <Button onClick={() => { setFresh(null); setMode('list'); }} data-public-link-done>完成</Button>
          </div>
          <div className="text-xs text-text-3">
            公开字段：{fresh.fieldIds.map((id) => nameOf.get(id) ?? id).join('、')}
            {fresh.hasPassword ? '；需要密码' : ''}；{describeExpiry(fresh.expiresAt)}
          </div>
        </div>
      ) : mode === 'create' ? (
        <div className="flex flex-col gap-4" data-public-link-create>
          <div>
            <div className="text-sm text-text-2 mb-1.5">公开的字段（访客只能看到勾选的列）</div>
            <div className="grid grid-cols-2 gap-x-4 gap-y-1 max-h-56 overflow-y-auto rounded-md border border-border p-3">
              {fields.map((f) => (
                <Checkbox key={f.id} checked={picked.includes(f.id)} onChange={(e) => toggle(f.id, e.target.checked)} data-public-link-field={f.id}>
                  <TypeIcon type={f.type} className="mr-1" />
                  {f.name}
                  <span className="ml-1 text-xs text-text-3">{FIELD_TYPE_LABELS[f.type]}</span>
                </Checkbox>
              ))}
              {fields.length === 0 ? <div className="text-xs text-text-3">这张表没有可公开的字段</div> : null}
            </div>
            {table.fields.length > fields.length ? (
              <div className="text-xs text-text-3 mt-1">选择关联后访客可查看有权公开的标签。选择附件后访客可下载文件。</div>
            ) : null}
          </div>
          <div className="flex items-center gap-3">
            <Checkbox checked={usePassword} onChange={(e) => setUsePassword(e.target.checked)} data-public-link-password-toggle>需要密码</Checkbox>
            {usePassword ? (
              <Input.Password
                placeholder="4–64 个字符"
                value={password}
                maxLength={64}
                onChange={(e) => setPassword(e.target.value)}
                className="flex-1"
                data-public-link-password
              />
            ) : null}
          </div>
          <div className="flex items-center gap-3">
            <span className="text-sm text-text-2">有效期</span>
            <Select<Expiry>
              value={expiry}
              options={EXPIRY_OPTIONS}
              onChange={setExpiry}
              className="w-40"
              data-public-link-expiry
            />
          </div>
          <div className="text-xs text-text-3">
            范围 = 这个视图已保存的筛选 ∧ 你此刻的行列权限；之后权限收紧、字段隐藏，旧链接会立刻少看见。
            含「当前用户」条件的视图不能公开。
          </div>
          <div className="flex justify-end gap-2">
            <Button onClick={() => setMode('list')}>返回</Button>
            <Button type="primary" loading={busy} disabled={fields.length === 0} onClick={() => void submit()} data-public-link-submit>
              创建并显示链接
            </Button>
          </div>
        </div>
      ) : (
        <div className="flex flex-col gap-3" data-public-link-list>
          <div className="flex items-center justify-between">
            <span className="text-sm text-text-2">
              {loading ? '读取中…' : links && links.length > 0 ? `${links.length} 条未撤销链接` : '还没有公开链接'}
            </span>
            <Button type="primary" size="small" icon={<PlusOutlined />} onClick={() => setMode('create')} disabled={fields.length === 0} data-public-link-new>
              新建公开链接
            </Button>
          </div>
          {(links ?? []).map((link) => (
            <div key={link.id} className="rounded-md border border-border px-3 py-2 flex flex-col gap-1.5" data-public-link-item={link.id}>
              <div className="flex items-center gap-2 text-sm">
                <LinkOutlined className="text-text-3" />
                <span className="font-medium">版本 {link.version}</span>
                <Tag className="m-0">{describeExpiry(link.expiresAt)}</Tag>
                {link.hasPassword ? <Tag className="m-0">密码</Tag> : null}
              </div>
              <div className="text-xs text-text-2 truncate">
                字段：{link.fieldIds.map((id) => nameOf.get(id) ?? id).join('、')}
              </div>
              <div className="text-xs text-text-3">
                {link.createdBy.name} 创建于 {dayjs(link.createdAt).format('YYYY-MM-DD HH:mm')}
              </div>
              <div className="flex gap-2 justify-end">
                <Popconfirm
                  title="轮换这条链接？"
                  description="会生成新链接；旧链接和已打开页面的授权立即失效，拿到旧链接的人会打不开。"
                  okText="轮换"
                  cancelText="取消"
                  onConfirm={() => void rotate(link)}
                >
                  <Button
                    size="small"
                    icon={<ReloadOutlined />}
                    loading={busy}
                    disabled={isExpired(link)}
                    title={isExpired(link) ? '链接已过期，请新建一条链接' : undefined}
                    data-public-link-rotate
                  >
                    轮换
                  </Button>
                </Popconfirm>
                <Popconfirm
                  title="撤销这条链接？"
                  description="撤销后持链接的人立刻打不开，且不能恢复；需要时再新建一条。"
                  okText="撤销"
                  cancelText="取消"
                  okButtonProps={{ danger: true }}
                  onConfirm={() => void revoke(link)}
                >
                  <Button size="small" danger icon={<StopOutlined />} loading={busy} data-public-link-revoke>
                    撤销
                  </Button>
                </Popconfirm>
              </div>
            </div>
          ))}
        </div>
      )}
    </Modal>
  );
}

import { useRef, useState } from 'react';
import { Link } from 'react-router';
import { Alert, App, Button, Input, Popconfirm, Select, Table, Tag } from 'antd';
import { CopyOutlined, ReloadOutlined, SearchOutlined } from '@ant-design/icons';
import { createInvite, listInvites, listMembers, removeMember, revokeInvite, rotateInvite, setMemberRole, type Invite, type Member } from '@/api';
import { useResource } from '@/app/useResource';
import { LoadError, Loading } from '@/components/LoadState';
import { NotificationBell } from '@/features/notification/NotificationBell';
import { AccountMenu, Avatar } from '@/features/auth/AccountMenu';
import { ROLE_LABEL, type Role } from '@/api/auth';
import { useAuthStore } from '@/store/auth';
import { ApiError } from '@/api/client';
import { canManageMember, DEFAULT_INVITE_DAYS, INVITE_DAYS, expiryText, inviteRoleOptions, inviteWho, roleOptions, withoutWorkspace } from './membersModel';

/** 管理页共用的一列 */
const field = 'flex flex-col gap-1 text-sm text-text-2';

/**
 * 成员与邀请（合同 API-M4 §2）。空间里的人都能看成员；管理角色、发邀请要管理员。
 * 邀请链接只在生成的那一刻显示，关掉就看不到了——要再给人就换一条。
 */
export function MembersPage() {
  const { message } = App.useApp();
  const me = useAuthStore((s) => s.me);
  const setMe = useAuthStore((s) => s.setMe);
  const myRole = me?.workspace?.role;
  const isAdmin = myRole === 'admin' || myRole === 'owner';
  const myId = me?.user.id;

  const members = useResource(() => listMembers(), []);
  const invites = useResource(() => listInvites(), []);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [role, setRole] = useState<Role>('editor');
  const [memberSearch, setMemberSearch] = useState('');
  const [memberRole, setFilterMemberRole] = useState<Role>();
  const [email, setEmail] = useState('');
  const [days, setDays] = useState<number>(DEFAULT_INVITE_DAYS);
  const [creating, setCreating] = useState(false);
  const creatingRef = useRef(false);
  const [fresh, setFresh] = useState<Invite | null>(null);

  const list = members.data?.members ?? [];

  const changeRole = async (m: Member, next: Role) => {
    if (next === m.role) return;
    setBusyId(m.userId);
    try {
      await setMemberRole(m.userId, next);
      members.setData((d) => (d ? { members: d.members.map((x) => (x.userId === m.userId ? { ...x, role: next } : x)) } : d));
      message.success(`已把 ${m.name} 改成${ROLE_LABEL[next]}`);
    } catch (err) {
      message.error(`改不了：${(err as Error).message}`);
    } finally {
      setBusyId(null);
    }
  };

  const leave = async (m: Member) => {
    setBusyId(m.userId);
    try {
      await removeMember(m.userId);
      if (me) setMe(withoutWorkspace(me));
    } catch (err) {
      message.error(`退出失败：${(err as Error).message}`);
      setBusyId(null);
    }
  };

  const remove = async (m: Member) => {
    setBusyId(m.userId);
    try {
      await removeMember(m.userId);
      members.setData((d) => (d ? { members: d.members.filter((x) => x.userId !== m.userId) } : d));
      message.success(`已把 ${m.name} 移出空间`);
    } catch (err) {
      message.error(`移出失败：${(err as Error).message}`);
    } finally {
      setBusyId(null);
    }
  };

  const create = async () => {
    if (creatingRef.current) return;
    creatingRef.current = true;
    setCreating(true);
    setFresh(null);
    try {
      setFresh(await createInvite({ role, email: email.trim() || null, expiresInDays: days }));
      setEmail('');
      void invites.reload();
    } catch (err) {
      message.error(`生成失败：${(err as Error).message}`);
    } finally {
      creatingRef.current = false;
      setCreating(false);
    }
  };

  const rotate = async (inv: Invite) => {
    setBusyId(inv.id);
    try {
      setFresh(await rotateInvite(inv.id));
      void invites.reload();
    } catch (err) {
      if (err instanceof ApiError && err.status === 404) void invites.reload();
      message.error(`换不了：${(err as Error).message}`);
    } finally {
      setBusyId(null);
    }
  };

  const revoke = async (inv: Invite) => {
    setBusyId(inv.id);
    try {
      await revokeInvite(inv.id);
      message.success('链接已撤销');
      if (fresh?.id === inv.id) setFresh(null);
      void invites.reload();
    } catch (err) {
      message.error(`撤销失败：${(err as Error).message}`);
    } finally {
      setBusyId(null);
    }
  };

  const copy = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      message.success('已复制');
    } catch {
      message.error('复制失败，请手动选中链接复制');
    }
  };

  const search = memberSearch.trim().toLocaleLowerCase();
  const rows = list
    .filter((m) => (!memberRole || m.role === memberRole) && (!search || `${m.name} ${m.email ?? ''}`.toLocaleLowerCase().includes(search)))
    .map((m) => ({ ...m, isSelf: m.userId === myId }));
  const roleCol = (m: Member & { isSelf: boolean }) =>
    canManageMember(myRole, m.role) && !m.isSelf ? (
      <Select
        size="small"
        value={m.role}
        options={roleOptions(inviteRoleOptions(myRole))}
        loading={busyId === m.userId}
        aria-label={`${m.name} 的角色`}
        onChange={(next: Role) => void changeRole(m, next)}
        className="w-[116px]"
      />
    ) : (
      <Tag className="m-0">{ROLE_LABEL[m.role]}</Tag>
    );

  return (
    <div className="h-full flex flex-col bg-bg">
      <header className="h-[var(--mt-topbar-h)] shrink-0 flex items-center justify-between px-5 bg-panel border-b border-border">
        <Link to="/" className="flex items-center gap-2.5 text-text">
          <span className="size-6 rounded-md bg-primary text-on-color text-sm font-bold flex items-center justify-center">m</span>
          <span className="font-semibold text-md">mtable</span>
          <span className="text-border-2 mx-1">/</span>
          <span className="text-text-2">成员与邀请</span>
        </Link>
        <div className="flex items-center gap-3">
          <NotificationBell placement="bottomRight" />
          <AccountMenu />
        </div>
      </header>
      <main className="flex-1 overflow-auto p-6">
        <div className="max-w-[1120px] mx-auto flex flex-col gap-8">
          <section>
            <h1 className="mt-page-title mb-1">成员</h1>
            <p className="text-sm text-text-3 mb-4">
              「{me?.workspace?.name}」里现在有 {list.length || '…'} 个人。只读成员只能看，评论者能评论，编辑者能改表和数据，管理员还能管成员。
            </p>
            <div className="mb-3 flex flex-wrap items-center gap-2">
              <Input prefix={<SearchOutlined />} allowClear placeholder="搜索姓名或邮箱" aria-label="搜索成员"
                value={memberSearch} onChange={(e) => setMemberSearch(e.target.value)} style={{ width: 208, maxWidth: '100%' }} />
              <Select<Role> allowClear placeholder="全部角色" aria-label="筛选成员角色" value={memberRole} onChange={setFilterMemberRole}
                options={roleOptions(['viewer', 'commenter', 'editor', 'admin', 'owner'])} className="w-32" />
              {(memberSearch || memberRole) && <Button type="text" onClick={() => { setMemberSearch(''); setFilterMemberRole(undefined); }}>清除筛选</Button>}
              <Button icon={<ReloadOutlined />} loading={members.loading && !!members.data} onClick={() => void members.reload()} aria-label="刷新成员" />
              {members.data && <span className="text-xs text-text-3">显示 {rows.length} / {list.length} 人</span>}
            </div>
            {members.loading && !members.data ? (
              <Loading />
            ) : members.error ? (
              <LoadError message={members.error} onRetry={() => void members.reload()} />
            ) : (
              <div className="rounded-xl border border-border bg-panel overflow-hidden" data-members>
                <Table<Member & { isSelf: boolean }>
                  rowKey="userId"
                  size="small"
                  pagination={false}
                  scroll={{ x: 560 }}
                  locale={{ emptyText: memberSearch || memberRole ? '没有符合筛选条件的成员' : '还没有成员' }}
                  dataSource={rows}
                  onRow={(m) => ({ className: 'group', 'data-member-row': '', 'data-user-id': m.userId, 'data-role': m.role })}
                  columns={[
                    {
                      title: '成员',
                      dataIndex: 'name',
                      render: (_, m) => (
                        <div className="flex items-center gap-2.5 min-w-0">
                          <Avatar name={m.name} email={m.email} size={28} />
                          <div className="min-w-0">
                            <div className="text-text truncate">
                              {m.name}
                              {m.isSelf && <span className="text-text-3 ml-1.5">（你）</span>}
                            </div>
                            <div className="text-xs text-text-3 truncate" data-member-email>
                              {m.email ?? (isAdmin ? '没留邮箱' : '邮箱只有管理员能看')}
                            </div>
                          </div>
                        </div>
                      ),
                    },
                    { title: '角色', width: 150, render: (_, m) => <div data-member-role={m.role}>{roleCol(m)}</div> },
                    {
                      title: '加入时间',
                      dataIndex: 'joinedAt',
                      width: 130,
                      render: (v: string) => <span className="text-text-3">{v.slice(0, 10)}</span>,
                    },
                    {
                      title: '',
                      width: 110,
                      render: (_, m) => {
                        if (m.isSelf) {
                          if (m.role === 'owner') return null;
                          return (
                            <Popconfirm title="退出空间" description="退出后将无法访问该工作空间中的数据空间。重新加入需要管理员邀请。" okText="退出" onConfirm={() => void leave(m)}>
                              <Button size="small" type="text" loading={busyId === m.userId} data-member-leave>
                                退出空间
                              </Button>
                            </Popconfirm>
                          );
                        }
                        if (!canManageMember(myRole, m.role)) return null;
                        return (
                          <Popconfirm title={`把 ${m.name} 移出空间？`} description="TA 写过的记录都还在，只是不能再进来。" okText="移出" okButtonProps={{ danger: true }} onConfirm={() => void remove(m)}>
                            <Button size="small" type="text" danger loading={busyId === m.userId} data-member-remove>
                              移出
                            </Button>
                          </Popconfirm>
                        );
                      },
                    },
                  ]}
                />
              </div>
            )}
          </section>

          {isAdmin && (
            <section data-invites>
              <h2 className="text-lg font-semibold text-text mb-1">邀请链接</h2>
              <p className="text-sm text-text-3 mb-4">生成一条链接发给对方，打开就能以指定的角色加入。每条链接只能用一次，默认 7 天后过期。</p>
              <div className="rounded-xl border border-border bg-panel p-4 flex flex-col gap-4">
                <div className="flex flex-wrap items-end gap-3" data-invite-form>
                  <label className={field}>
                    角色
                    <Select disabled={creating} value={role} options={roleOptions(inviteRoleOptions(myRole))} onChange={setRole} className="w-[132px]" data-invite-role />
                  </label>
                  <label className={field + ' flex-1 min-w-[220px]'}>
                    只给这个邮箱用（可不填）
                    <Input
                      type="email"
                      disabled={creating}
                      value={email}
                      onChange={(e) => setEmail(e.target.value)}
                      onPressEnter={() => void create()}
                      placeholder="谁拿到链接都能用"
                      data-invite-email
                    />
                  </label>
                  <label className={field}>
                    有效期
                    <Select disabled={creating} value={days} options={INVITE_DAYS.map((d) => ({ value: d, label: d + ' 天' }))} onChange={setDays} className="w-[96px]" data-invite-days />
                  </label>
                  <Button type="primary" loading={creating} onClick={() => void create()} data-invite-create>
                    生成链接
                  </Button>
                </div>

                {fresh && (
                  <Alert
                    type="success"
                    showIcon
                    data-invite-fresh
                    message="链接生成好了，只显示这一次"
                    description={
                      <div className="flex items-center gap-2 min-w-0">
                        <code className="flex-1 min-w-0 break-all text-xs" data-invite-url>
                          {fresh.url}
                        </code>
                        <Button size="small" icon={<CopyOutlined />} onClick={() => void copy(fresh.url ?? '')} data-invite-copy>
                          复制
                        </Button>
                      </div>
                    }
                  />
                )}

                {invites.loading && !invites.data ? (
                  <Loading />
                ) : invites.error ? (
                  <LoadError message={invites.error} onRetry={() => void invites.reload()} />
                ) : (invites.data?.items.length ?? 0) === 0 ? (
                  <p className="text-sm text-text-3" data-invites-empty>
                    还没有能用的邀请链接。
                  </p>
                ) : (
                  <ul className="flex flex-col divide-y divide-border" data-invite-list>
                    {invites.data?.items.map((inv) => (
                      <li key={inv.id} className="flex flex-wrap items-center gap-3 py-2.5" data-invite-row data-invite-id={inv.id}>
                        <div className="flex-1 min-w-0 max-sm:basis-full">
                          <div className="text-text text-sm">
                            {ROLE_LABEL[inv.role]}
                            <span className="text-text-3 mx-1.5">·</span>
                            <span className="break-all" data-invite-who>
                              {inviteWho(inv.email)}
                            </span>
                          </div>
                          <div className="text-xs text-text-3">{expiryText(inv.expiresAt)}</div>
                        </div>
                        <Button size="small" type="text" icon={<ReloadOutlined />} loading={busyId === inv.id} onClick={() => void rotate(inv)} data-invite-rotate>
                          换一条
                        </Button>
                        <Popconfirm title="撤销这条链接？" description="对方手里的链接会立刻打不开。" okText="撤销" okButtonProps={{ danger: true }} onConfirm={() => void revoke(inv)}>
                          <Button size="small" type="text" danger loading={busyId === inv.id} data-invite-revoke>
                            撤销
                          </Button>
                        </Popconfirm>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            </section>
          )}
        </div>
      </main>
    </div>
  );
}

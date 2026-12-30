import { describe, expect, it } from 'vitest';
import type { Me } from '@/api/auth';
import { avatarColorKey, avatarText, redirectAfterLogin } from './authFlow';

const me = (workspace: Me['workspace']): Me => ({
  user: { id: 'u1', name: '张三', email: 'a@b.c', createdAt: '', source: 'local' },
  workspace,
  via: 'session',
});
const ws = { id: 'w1', name: '我的空间', slug: 'default', role: 'owner' as const };

describe('redirectAfterLogin', () => {
  it('不在空间里、没有回跳地址 → 未加入空间页；有站内地址就回去（例如回到邀请链接加入）', () => {
    expect(redirectAfterLogin(me(null), undefined)).toBe('/no-workspace');
    expect(redirectAfterLogin(me(null), '/invite/abc')).toBe('/invite/abc');
    expect(redirectAfterLogin(me(null), 'https://evil.example')).toBe('/no-workspace');
  });
  it('有回跳地址就回去', () => {
    expect(redirectAfterLogin(me(ws), '/bases/1?record=x')).toBe('/bases/1?record=x');
  });
  it('回跳地址不能是站外地址，也不能在登录 / 设置页之间打转', () => {
    expect(redirectAfterLogin(me(ws), 'https://evil.example')).toBe('/');
    expect(redirectAfterLogin(me(ws), '//evil.example')).toBe('/');
    expect(redirectAfterLogin(me(ws), '/login')).toBe('/');
    expect(redirectAfterLogin(me(ws), '/setup?x=1')).toBe('/');
    expect(redirectAfterLogin(me(ws), null)).toBe('/');
  });
});

describe('头像', () => {
  it('同一个人总是同一个颜色', () => {
    expect(avatarColorKey('张三')).toBe(avatarColorKey('张三'));
    expect(avatarColorKey('张三')).not.toBe(avatarColorKey('李四'));
  });
  it('取名字首字，没有名字用邮箱', () => {
    expect(avatarText('张三', 'a@b.c')).toBe('张');
    expect(avatarText('', 'ab@c.d')).toBe('A');
    expect(avatarText('', null)).toBe('?');
  });
});

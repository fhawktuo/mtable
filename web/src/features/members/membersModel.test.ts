import { describe, expect, it } from 'vitest';
import dayjs from 'dayjs';
import { canManageMember, expiryText, inviteRoleOptions, inviteSummary, inviteWho, roleAtLeast } from './membersModel';

const now = dayjs('2026-12-11T10:00:00');

describe('成员与邀请的纯逻辑', () => {
  it('角色高低按 viewer < commenter < editor < admin < owner', () => {
    expect(roleAtLeast('viewer', 'editor')).toBe(false);
    expect(roleAtLeast('editor', 'editor')).toBe(true);
    expect(roleAtLeast('owner', 'admin')).toBe(true);
    expect(roleAtLeast(null, 'viewer')).toBe(false);
  });

  it('至少管理员才能管人，谁都动不了所有者', () => {
    expect(canManageMember('editor', 'viewer')).toBe(false);
    expect(canManageMember('admin', 'admin')).toBe(true);
    expect(canManageMember('admin', 'owner')).toBe(false);
    expect(canManageMember('owner', 'admin')).toBe(true);
    expect(canManageMember('owner', 'owner')).toBe(false);
  });

  it('管理员发不了所有者的邀请，所有者都能发；其他人发不了', () => {
    expect(inviteRoleOptions('admin')).toEqual(['viewer', 'commenter', 'editor', 'admin']);
    expect(inviteRoleOptions('owner')).toEqual(['viewer', 'commenter', 'editor', 'admin', 'owner']);
    expect(inviteRoleOptions(null)).toEqual([]);
  });

  it('邀请的一句话说明', () => {
    expect(inviteWho(null)).toBe('任何人');
    expect(expiryText('2026-12-11T09:59:00', now)).toBe('已过期');
    expect(expiryText('2026-12-18T10:00:00', now)).toBe('到 2026-12-18 10:00 过期');
    expect(inviteSummary({ role: 'editor', email: 'a@b.c', expiresAt: '2026-12-18T10:00:00' }, now)).toBe('编辑者 · a@b.c · 到 2026-12-18 10:00 过期');
    expect(inviteSummary({ role: 'viewer', email: null, expiresAt: '2026-12-01T10:00:00' }, now)).toBe('只读成员 · 任何人 · 已过期');
  });
});

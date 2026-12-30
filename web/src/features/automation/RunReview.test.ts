import { describe, expect, it } from 'vitest';
import type { FlowPreviewRow } from '@/api/automations';
import { groupIssues } from './FlowReviewModal';
import { describeRunError } from './RunDrawer';

const row = (number: number, status: FlowPreviewRow['status'], issue?: Partial<NonNullable<FlowPreviewRow['issue']>> | null): FlowPreviewRow => ({
  number, cells: {}, data: {}, action: 'create', status, reason: issue?.message ?? null,
  issue: issue ? { step: '', stepName: '', column: '', message: '', ...issue } : null,
  plannedLinks: [],
});

describe('核对页按节点汇总报错', () => {
  it('同一节点同一原因的行合成一条，只看待核对的行', () => {
    const groups = groupIssues([
      row(1, 'ready'),
      row(2, 'review', { step: 'classify', stepName: '一级分类', column: '分类', message: '规则未命中：「摘要 包含 滴滴」不成立' }),
      row(3, 'skip'),
      row(4, 'review', { step: 'classify', stepName: '一级分类', column: '分类', message: '规则未命中：「摘要 包含 滴滴」不成立' }),
      row(5, 'review', { step: 'p6', stepName: '收入账户', column: '收入账户', message: '规则未命中：「交易对方 包含 支付宝小荷包」不成立' }),
    ]);
    expect(groups).toEqual([
      { step: 'classify', stepName: '一级分类', message: '规则未命中：「摘要 包含 滴滴」不成立', numbers: [2, 4] },
      { step: 'p6', stepName: '收入账户', message: '规则未命中：「交易对方 包含 支付宝小荷包」不成立', numbers: [5] },
    ]);
  });
  it('老数据没有节点信息时退回到行上的原因', () => {
    expect(groupIssues([row(1, 'review', null)])[0]).toMatchObject({ step: '', stepName: '', message: '', numbers: [1] });
    const legacy = { ...row(2, 'review'), reason: '分类没有命中，请核对', issue: null };
    expect(groupIssues([legacy])[0]).toMatchObject({ message: '分类没有命中，请核对', numbers: [2] });
  });
});

describe('运行失败的提示写明节点', () => {
  it('有节点名用节点名，没有就用节点 key', () => {
    expect(describeRunError({ step: 'p6', stepName: '收入账户', message: '规则未命中' })).toBe('节点「收入账户」：规则未命中');
    expect(describeRunError({ step: 'p6', message: '规则未命中' })).toBe('节点「p6」：规则未命中');
  });
  it('还没跑到节点就是触发阶段', () => {
    expect(describeRunError({ step: '', message: '变量「项目」没有值（运行时未填写，触发器里也没设默认值）' }))
      .toBe('触发阶段：变量「项目」没有值（运行时未填写，触发器里也没设默认值）');
  });
});

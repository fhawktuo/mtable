import { describe, expect, it } from 'vitest';
import type { ProcessingStep } from '@/api/importPlans';
import { fieldFormula, formatRuleFormula, parseRuleFormula } from './ruleFormula';

type RulesStep = Extract<ProcessingStep, { type: 'rules' }>;

describe('规则公式', () => {
  it('保留嵌套分组、顺序、全部运算符、转义和变量', () => {
    const step: RulesStep = {
      id: 'classify', type: 'rules', output: '分类', fallback: '其他',
      rules: [
        { value: '优先 "处理"', conditions: { any: false, rules: [
          { field: '类型', op: 'equals', value: '售后' },
          { field: '有]括号', op: 'not_equals', value: '第一行\n第二行' },
          { field: '金额', op: 'greater', value: '{{vars.阈值}}' },
          { field: '金额', op: 'less', value: '100' },
        ], groups: [{ any: true, rules: [
          { field: '摘要', op: 'contains', value: '退款' },
          { field: '摘要', op: 'not_contains', value: '完成' },
          { field: '摘要', op: 'starts_with', value: '工单' },
          { field: '摘要', op: 'regex', value: '^\\d+$' },
          { field: '负责人', op: 'empty', value: '' },
          { field: '负责人', op: 'not_empty', value: '' },
        ], groups: [{ any: false, rules: [{ field: '状态', op: 'equals', value: '待处理' }] }] }] } },
        { value: '咨询', conditions: { any: true, rules: [{ field: '类型', op: 'equals', value: '售前' }] } },
      ],
    };
    const source = formatRuleFormula(step);
    expect(source).toContain('FIELD("有]括号")');
    expect(parseRuleFormula(source)).toEqual({ rules: step.rules, fallback: step.fallback });
    expect(fieldFormula('普通字段')).toBe('[普通字段]');
  });

  it('解析简写条件、数字和 IF 后备分支', () => {
    expect(parseRuleFormula('IF(AND([金额] > 100, OR(EMPTY([负责人]), [状态] != "完成")), "紧急", IF(CONTAINS([摘要], "退款"), "退款", NULL))'))
      .toEqual({ rules: [
        { value: '紧急', conditions: { any: false, rules: [{ field: '金额', op: 'greater', value: '100' }],
          groups: [{ any: true, rules: [{ field: '负责人', op: 'empty', value: '' }, { field: '状态', op: 'not_equals', value: '完成' }] }] } },
        { value: '退款', conditions: { any: false, rules: [{ field: '摘要', op: 'contains', value: '退款' }] } },
      ], fallback: null });
  });

  it.each([
    ['IF(', '需要条件'],
    ['IF([字段] = "值", "", NULL)', '分类不能为空'],
    ['IF(OR(), "分类", NULL)', '至少需要一个条件'],
    ['IF([字段] = "值", "分类", RUN("x"))', '后备值'],
    ['IF(EXEC([字段]), "分类", NULL)', '需要比较条件'],
    ['IF([字段] >= 3, "分类", NULL)', '需要条件'],
    ['IF([字段 = "值", "分类", NULL)', '缺少 ]'],
    ['IF([字段] = "未结束', '双引号'],
    ['IF([] = "值", "分类", NULL)', '有效的'],
  ])('报告无效公式 %s', (source, message) => {
    const result = parseRuleFormula(source);
    expect(result.rules).toBeUndefined();
    expect(result.error).toContain(message);
    expect(result.error).toContain('第 1 行');
  });

  it('按后端限制拒绝过深和过大的条件', () => {
    const nested = 'AND('.repeat(6) + '[字段] = "值"' + ')'.repeat(6);
    expect(parseRuleFormula(`IF(${nested}, "分类", NULL)`).error).toContain('嵌套');
    const many = Array.from({ length: 51 }, () => '[字段] = "值"').join(',');
    expect(parseRuleFormula(`IF(AND(${many}), "分类", NULL)`).error).toContain('数量');
    expect(parseRuleFormula(`IF([字段] = ${JSON.stringify('字'.repeat(700))}, "分类", NULL)`).error).toContain('2000');
  });
});

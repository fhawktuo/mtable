// @vitest-environment jsdom
import { useState } from 'react';
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { FORMULA_FUNCTION_CATEGORIES, FORMULA_THIS_MONTH_SAMPLE } from './formulaFunctions';
import { FormulaFunctionReference } from './FormulaFunctionReference';

afterEach(cleanup);

// 与 FieldDrawer 一样：受控文本框 + 函数参考，文本框的 id 固定为 formula-expression
function Harness({ initial = '' }: { initial?: string }) {
  const [expression, setExpression] = useState(initial);
  return (
    <>
      <textarea id="formula-expression" value={expression} onChange={(e) => setExpression(e.target.value)} />
      <FormulaFunctionReference expression={expression} onExpressionChange={setExpression} />
    </>
  );
}

const textarea = () => document.getElementById('formula-expression') as HTMLTextAreaElement;
const category = (value: string) => document.querySelector(`[data-formula-category="${value}"]`) as HTMLButtonElement;
// 签名按钮（示例文本与 TODAY() 的签名同文，按 data 属性找）
const fnButton = (name: string) => document.querySelector(`[data-formula-function="${name}"]`) as HTMLButtonElement;

describe('公式函数参考', () => {
  it('默认收起，列出全部分类与本月样例；点分类展开后能看到签名、说明和示例', () => {
    render(<Harness />);
    expect(FORMULA_FUNCTION_CATEGORIES.map((c) => category(c.value).textContent?.trim())).toEqual([
      '逻辑函数（4）', '字符串函数（9）', '数学函数（11）', '日期函数（8）', '空值函数（2）',
    ]);
    for (const c of FORMULA_FUNCTION_CATEGORIES) expect(category(c.value).getAttribute('aria-expanded')).toBe('false');
    expect(screen.getByText(FORMULA_THIS_MONTH_SAMPLE)).toBeTruthy();
    expect(document.querySelector('[data-formula-function]')).toBeNull();

    fireEvent.click(category('date'));
    expect(category('date').getAttribute('aria-expanded')).toBe('true');
    expect(fnButton('YEAR').textContent).toBe('YEAR(日期)');
    expect(fnButton('WEEKDAY').textContent).toBe('WEEKDAY(日期)');
    expect(screen.getByText('星期几：周一 = 1 … 周日 = 7')).toBeTruthy();
    expect(screen.getByText('DATEADD([起租日], 1, "year")')).toBeTruthy();
    expect(category('text').getAttribute('aria-expanded')).toBe('false');

    fireEvent.click(screen.getByText('展开全部'));
    expect(document.querySelectorAll('[data-formula-function]')).toHaveLength(34);
    fireEvent.click(screen.getByText('收起全部'));
    expect(document.querySelector('[data-formula-function]')).toBeNull();
  });

  it('点函数名插到文本框光标处，光标落在括号里；文本框没聚焦时追加到末尾', async () => {
    render(<Harness initial="[日期] + " />);
    fireEvent.click(category('date'));

    // 没聚焦：追加到末尾，光标落在括号里（"[日期] + " 7 个字符 + "WEEKDAY(" 8 个字符）
    fireEvent.click(fnButton('WEEKDAY'));
    await waitFor(() => expect(textarea().value).toBe('[日期] + WEEKDAY()'));
    await waitFor(() => expect(document.activeElement).toBe(textarea()));
    expect(textarea().selectionStart).toBe(15);

    // 聚焦并把光标放到开头：插在光标处，之后光标在括号里
    textarea().setSelectionRange(0, 0);
    fireEvent.click(fnButton('YEAR'));
    await waitFor(() => expect(textarea().value).toBe('YEAR()[日期] + WEEKDAY()'));
    await waitFor(() => expect(textarea().selectionStart).toBe(5));
    expect(textarea().selectionEnd).toBe(5);

    // 没有参数的函数光标在括号后
    textarea().setSelectionRange(textarea().value.length, textarea().value.length);
    fireEvent.click(fnButton('TODAY'));
    await waitFor(() => expect(textarea().value).toBe('YEAR()[日期] + WEEKDAY()TODAY()'));
    await waitFor(() => expect(textarea().selectionStart).toBe(textarea().value.length));
  });

  it('选中一段再点函数名，选中的内容被替换；「插入」把本月样例放到光标处', async () => {
    render(<Harness initial="[a] + [b]" />);
    fireEvent.click(category('null'));
    textarea().focus();
    textarea().setSelectionRange(6, 9);
    fireEvent.click(fnButton('ISBLANK'));
    await waitFor(() => expect(textarea().value).toBe('[a] + ISBLANK()'));
    // 光标在括号里（"[a] + " 6 个字符 + "ISBLANK(" 8 个字符）：样例落在括号内
    await waitFor(() => expect(textarea().selectionStart).toBe(14));
    fireEvent.click(screen.getByText('插入'));
    const inside = `[a] + ISBLANK(${FORMULA_THIS_MONTH_SAMPLE})`;
    await waitFor(() => expect(textarea().value).toBe(inside));
    // 挪到末尾再插一次：追加在公式后面
    textarea().setSelectionRange(inside.length, inside.length);
    fireEvent.click(screen.getByText('插入'));
    await waitFor(() => expect(textarea().value).toBe(`${inside}${FORMULA_THIS_MONTH_SAMPLE}`));
  });
});

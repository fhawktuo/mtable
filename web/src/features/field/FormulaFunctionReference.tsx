import { useEffect, useState } from 'react';
import { Button } from 'antd';
import { DownOutlined, RightOutlined } from '@ant-design/icons';
import {
  FORMULA_FUNCTION_CATEGORIES, FORMULA_THIS_MONTH_SAMPLE,
  formulaFunctionsIn, formulaInsertion, type FormulaFunction, type FormulaFunctionCategory,
} from './formulaFunctions';

/** 公式文本框的 id（FieldDrawer 里的 Input.TextArea）：插入函数时按它找光标。 */
const TEXTAREA_ID = 'formula-expression';

interface Props {
  expression: string;
  onExpressionChange: (next: string) => void;
}

/**
 * 公式区块的函数参考：按分类折叠，每项给出签名、说明与示例；点签名把 `函数()` 插到公式文本框的光标处
 * （有参数的函数光标落在括号里）。全部内联展开，不用悬浮层，窄屏（375px）下也不遮挡。
 */
export function FormulaFunctionReference({ expression, onExpressionChange }: Props) {
  const [open, setOpen] = useState<ReadonlySet<FormulaFunctionCategory>>(() => new Set());
  // 插入后要把光标放回文本框：等文本框拿到新值（父组件重渲染）再设
  const [pendingCaret, setPendingCaret] = useState<number | null>(null);
  useEffect(() => {
    if (pendingCaret === null) return;
    const el = document.getElementById(TEXTAREA_ID) as HTMLTextAreaElement | null;
    if (el) {
      el.focus();
      el.setSelectionRange(pendingCaret, pendingCaret);
    }
    setPendingCaret(null);
  }, [pendingCaret, expression]);

  /** 插到光标处（选中的内容被替换）；文本框没聚焦时追加到末尾。 */
  const insert = (text: string, caret?: number) => {
    const el = document.getElementById(TEXTAREA_ID) as HTMLTextAreaElement | null;
    const focused = el !== null && document.activeElement === el;
    const start = focused ? el.selectionStart : expression.length;
    const end = focused ? el.selectionEnd : start;
    setPendingCaret(start + (caret ?? text.length));
    onExpressionChange(expression.slice(0, start) + text + expression.slice(end));
  };
  const insertFunction = (fn: FormulaFunction) => {
    const { text, caret } = formulaInsertion(fn);
    insert(text, caret);
  };
  const toggle = (category: FormulaFunctionCategory) => setOpen((old) => {
    const next = new Set(old);
    if (next.has(category)) next.delete(category); else next.add(category);
    return next;
  });
  const allOpen = open.size === FORMULA_FUNCTION_CATEGORIES.length;

  return (
    <div className="flex flex-col gap-1 text-xs text-text-3 leading-5" data-formula-functions>
      <div className="flex flex-wrap items-center justify-between gap-1">
        <span className="font-medium text-text">函数参考</span>
        <Button type="link" size="small" className="px-0" data-formula-functions-toggle-all onClick={() =>
          setOpen(allOpen ? new Set() : new Set(FORMULA_FUNCTION_CATEGORIES.map((c) => c.value)))}>
          {allOpen ? '收起全部' : '展开全部'}
        </Button>
      </div>
      <div className="flex flex-wrap items-center gap-1">
        <span>本月样例：</span>
        <code className="break-all font-mono text-text" data-formula-sample>{FORMULA_THIS_MONTH_SAMPLE}</code>
        <Button type="link" size="small" className="px-0 h-auto" data-formula-sample-insert
          onClick={() => insert(FORMULA_THIS_MONTH_SAMPLE)}>插入</Button>
      </div>
      {FORMULA_FUNCTION_CATEGORIES.map((category) => {
        const items = formulaFunctionsIn(category.value);
        const expanded = open.has(category.value);
        return (
          <div key={category.value} className="flex flex-col gap-1">
            <Button type="text" size="small" className="px-0 self-start" data-formula-category={category.value}
              aria-expanded={expanded} icon={expanded ? <DownOutlined /> : <RightOutlined />}
              onClick={() => toggle(category.value)}>
              {category.label}函数（{items.length}）
            </Button>
            {expanded && (
              <ul className="mt-0.5 pl-2 flex flex-col gap-2 border-l border-border">
                {items.map((fn) => (
                  <li key={fn.name} className="flex flex-col">
                    <button type="button" data-formula-function={fn.name} title={`插入 ${fn.name}()`}
                      className="self-start max-w-full text-left font-mono text-text break-all hover:underline cursor-pointer"
                      onClick={() => insertFunction(fn)}>
                      {fn.signature}
                    </button>
                    <span className="break-all">{fn.description}</span>
                    <code className="break-all font-mono text-text-3">{fn.example}</code>
                  </li>
                ))}
              </ul>
            )}
          </div>
        );
      })}
    </div>
  );
}

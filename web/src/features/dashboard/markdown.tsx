import type { ReactNode } from 'react';
import { Link } from 'react-router';

/**
 * 够用就行的 markdown 渲染器（组件类型 text 用）：标题 / 粗体 / 斜体 / 行内代码 / 链接 /
 * 有序无序列表 / 引用 / 分隔线 / 代码块 / 段落内换行。输出 React 元素而不是 innerHTML，天然没有注入问题；
 * 链接只放行 http(s) / mailto / 站内路径，其余按纯文字显示。
 */

const SAFE_HREF = /^(https?:\/\/|mailto:|\/|#)/i;

function safeHref(href: string): string | null {
  const h = href.trim();
  return SAFE_HREF.test(h) ? h : null;
}

const INLINE = /(\*\*[^*]+\*\*|\x60[^\x60]+\x60|\[[^\]]+\]\([^)\s]+\)|\*[^*\s][^*]*\*|_[^_\s][^_]*_)/g;
const LINK = /^\[([^\]]+)\]\(([^)]+)\)$/;
const HEADING = /^(#{1,6})\s+(.*?)\s*#*$/;
const HR = /^\s*(-{3,}|\*{3,})\s*$/;
const QUOTE = /^\s*>\s?/;
const LIST_ITEM = /^\s*([-*+]|\d+[.)])\s+(.*)$/;

export function renderInline(text: string, keyPrefix: string): ReactNode[] {
  const out: ReactNode[] = [];
  let last = 0;
  let k = 0;
  INLINE.lastIndex = 0;
  let m: RegExpExecArray | null = INLINE.exec(text);
  while (m) {
    if (m.index > last) out.push(text.slice(last, m.index));
    const tok = m[0];
    const key = keyPrefix + '-i' + k;
    k += 1;
    if (tok.startsWith('**')) out.push(<strong key={key}>{tok.slice(2, -2)}</strong>);
    else if (tok.startsWith('\x60')) out.push(<code key={key}>{tok.slice(1, -1)}</code>);
    else if (tok.startsWith('[')) {
      const mm = LINK.exec(tok);
      const href = mm ? safeHref(mm[2]!) : null;
      if (mm && href) {
        const label = mm[1];
        out.push(href.startsWith('/') ? (
          <Link key={key} to={href} className="text-primary underline underline-offset-2">{label}</Link>
        ) : (
          <a key={key} href={href} target="_blank" rel="noreferrer" className="text-primary underline underline-offset-2">{label}</a>
        ));
      } else out.push(<span key={key}>{tok}</span>);
    } else out.push(<em key={key}>{tok.slice(1, -1)}</em>);
    last = m.index + tok.length;
    m = INLINE.exec(text);
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

export type MarkdownBlock =
  | { kind: 'heading'; level: number; text: string }
  | { kind: 'para'; lines: string[] }
  | { kind: 'ul' | 'ol'; items: string[] }
  | { kind: 'quote'; lines: string[] }
  | { kind: 'hr' }
  | { kind: 'code'; text: string };

/** 先把文本切成块，再逐块渲染；缩进的嵌套列表按平铺处理（说明文字用不到那么深） */
export function parseBlocks(text: string): MarkdownBlock[] {
  const blocks: MarkdownBlock[] = [];
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  let i = 0;
  let para: string[] = [];
  const flush = () => {
    if (para.length) {
      blocks.push({ kind: 'para', lines: para });
      para = [];
    }
  };
  while (i < lines.length) {
    const line = lines[i]!;
    if (/^\x60{3}/.test(line)) {
      flush();
      const buf: string[] = [];
      i += 1;
      while (i < lines.length && !/^\x60{3}/.test(lines[i]!)) {
        buf.push(lines[i]!);
        i += 1;
      }
      i += 1;
      blocks.push({ kind: 'code', text: buf.join('\n') });
      continue;
    }
    const h = HEADING.exec(line);
    if (h) {
      flush();
      blocks.push({ kind: 'heading', level: h[1]!.length, text: h[2]! });
      i += 1;
      continue;
    }
    if (HR.test(line)) {
      flush();
      blocks.push({ kind: 'hr' });
      i += 1;
      continue;
    }
    if (QUOTE.test(line)) {
      flush();
      const buf: string[] = [];
      while (i < lines.length && QUOTE.test(lines[i]!)) {
        buf.push(lines[i]!.replace(QUOTE, ''));
        i += 1;
      }
      blocks.push({ kind: 'quote', lines: buf });
      continue;
    }
    const li = LIST_ITEM.exec(line);
    if (li) {
      flush();
      const kind = /^\d/.test(li[1]!) ? 'ol' : 'ul';
      const items: string[] = [];
      while (i < lines.length) {
        const cur = LIST_ITEM.exec(lines[i]!);
        if (!cur || (/^\d/.test(cur[1]!) ? 'ol' : 'ul') !== kind) break;
        items.push(cur[2]!);
        i += 1;
      }
      blocks.push({ kind, items });
      continue;
    }
    if (!line.trim()) {
      flush();
      i += 1;
      continue;
    }
    para.push(line);
    i += 1;
  }
  flush();
  return blocks;
}

const withBreaks = (lines: string[], key: string) => lines.map((ln, li) => (
  <span key={key + '-l' + li}>
    {li > 0 ? <br /> : null}
    {renderInline(ln, key + '-l' + li)}
  </span>
));

export function renderMarkdown(text: string): ReactNode[] {
  return parseBlocks(text).map((b, bi) => {
    const key = 'md' + bi;
    switch (b.kind) {
      case 'heading':
        return (
          <div key={key} className={b.level <= 2 ? 'text-md font-semibold text-text' : 'text-sm font-semibold text-text'}>
            {renderInline(b.text, key)}
          </div>
        );
      case 'para':
        return <p key={key}>{withBreaks(b.lines, key)}</p>;
      case 'ul':
        return (
          <ul key={key} className="list-disc pl-5 space-y-1">
            {b.items.map((it, ii) => <li key={ii}>{renderInline(it, key + '-' + ii)}</li>)}
          </ul>
        );
      case 'ol':
        return (
          <ol key={key} className="list-decimal pl-5 space-y-1">
            {b.items.map((it, ii) => <li key={ii}>{renderInline(it, key + '-' + ii)}</li>)}
          </ol>
        );
      case 'quote':
        return <blockquote key={key} className="border-l-2 border-border-2 pl-3 text-text-2">{withBreaks(b.lines, key)}</blockquote>;
      case 'hr':
        return <hr key={key} className="border-border" />;
      case 'code':
        return (
          <pre key={key} className="font-mono text-xs bg-panel-2 rounded-md p-2 overflow-auto">
            <code>{b.text}</code>
          </pre>
        );
    }
  });
}

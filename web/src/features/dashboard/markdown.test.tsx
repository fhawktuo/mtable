
import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { MemoryRouter } from 'react-router';
import { parseBlocks, renderMarkdown } from './markdown';

const html = (text: string) => renderToStaticMarkup(<MemoryRouter>{renderMarkdown(text)}</MemoryRouter>);
const BT = String.fromCharCode(96);

describe('markdown 渲染器', () => {
  it('标题 / 粗体 / 斜体 / 行内代码 / 链接 / 列表 / 引用 / 分隔线 / 代码块', () => {
    const out = html([
      '# 标题一',
      '',
      '段落 **粗体** 和 *斜体* 以及 ' + BT + 'code' + BT + ' 还有 [外链](https://example.com/a) 与 [站内](/bases/b1)',
      '',
      '- 一',
      '- 二',
      '',
      '1. 甲',
      '2. 乙',
      '',
      '> 引用',
      '',
      '---',
      '',
      BT + BT + BT,
      'let a = 1;',
      BT + BT + BT,
    ].join('\n'));
    expect(out).toContain('<div class="text-md font-semibold text-text">标题一</div>');
    expect(out).toContain('<strong>粗体</strong>');
    expect(out).toContain('<em>斜体</em>');
    expect(out).toContain('<code>code</code>');
    expect(out).toContain('<a href="https://example.com/a" target="_blank" rel="noreferrer"');
    expect(out).toContain('href="/bases/b1"');
    expect(out).toContain('<ul class="list-disc pl-5 space-y-1"><li>一</li><li>二</li></ul>');
    expect(out).toContain('<ol class="list-decimal pl-5 space-y-1"><li>甲</li><li>乙</li></ol>');
    expect(out).toContain('<blockquote');
    expect(out).toContain('<hr class="border-border"/>');
    expect(out).toContain('let a = 1;');
  });
  it('段落内换行变成 <br>，空行分段', () => {
    const out = html('第一行\n第二行\n\n第二段');
    expect(out).toBe('<p><span>第一行</span><span><br/>第二行</span></p><p><span>第二段</span></p>');
  });
  it('不安全的链接按纯文字显示；HTML 标签不会被解释', () => {
    const out = html('[坏链](javascript:alert(1)) 与 <img src=x onerror=1> 与 [相对](#锚点)');
    expect(out).not.toContain('href="javascript:');
    expect(out).toContain('[坏链](javascript:alert(1)');
    expect(out).toContain('&lt;img src=x onerror=1&gt;');
    expect(out).toContain('href="#锚点"');
  });
  it('块解析', () => {
    const blocks = parseBlocks('# A\n\n## B \n\ntext').map((b) => b.kind + (b.kind === 'heading' ? b.level : ''));
    expect(blocks).toEqual(['heading1', 'heading2', 'para']);
  });
});
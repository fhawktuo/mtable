import type { TextSource } from '@/api/types-m2-dash';
import { renderMarkdown } from './markdown';

/** 文本块：markdown 渲染（标题 / 列表 / 链接 / 粗斜体 / 换行） */
export function TextWidget({ source }: { source: TextSource }) {
  return (
    <div className="h-full overflow-auto text-sm text-text-2 leading-relaxed space-y-2 [&_code]:font-mono [&_code]:text-xs [&_code]:bg-panel-2 [&_code]:px-1 [&_code]:rounded-sm">
      {renderMarkdown(source.text)}
    </div>
  );
}

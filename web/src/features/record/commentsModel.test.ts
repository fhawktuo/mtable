import { describe, expect, it } from 'vitest';
import { cellKey, insertMention, marksByKey, mentionedIds, snippet, splitMentions } from './commentsModel';

describe('commentsModel', () => {
  it('角标键：整条记录的评论 fieldId 为空', () => {
    expect(cellKey('r1', null)).toBe('r1|');
    expect(cellKey('r1', 'f1')).toBe('r1|f1');
    const map = marksByKey([
      { recordId: 'r1', fieldId: null, count: 2 },
      { recordId: 'r1', fieldId: 'f1', count: 1 },
    ]);
    expect(map.get('r1|')).toBe(2);
    expect(map.get('r1|f1')).toBe(1);
    expect(map.get('r2|')).toBeUndefined();
  });

  it('在光标处插入 @名字，前面不是空格时补空格', () => {
    expect(insertMention('这笔对不上', 5, '小王')).toEqual({ text: '这笔对不上 @小王 ', caret: 10 });
    expect(insertMention('', 0, '小王')).toEqual({ text: '@小王 ', caret: 4 });
    expect(insertMention('hi ', 3, '小王')).toEqual({ text: 'hi @小王 ', caret: 7 });
  });

  it('摘要按字符截，不切坏表情', () => {
    expect(snippet('abc', 2)).toBe('ab…');
    expect(snippet('👍👍👍', 2)).toBe('👍👍…');
  });

  it('正文里出现过的 @名字 也算提及', () => {
    const members = [
      { userId: 'u1', name: '小王' },
      { userId: 'u2', name: '李四' },
    ];
    expect(mentionedIds('@李四 看看', members, ['u1']).sort()).toEqual(['u1', 'u2']);
    expect(mentionedIds('没有提及', members, [])).toEqual([]);
  });
});

describe('splitMentions', () => {
  it('命中的成员名字高亮，其它原样；没 @ 就是一整段', () => {
    expect(splitMentions('@小北 这笔是 280，@阿明 看下', ['阿明', '小北'])).toEqual([
      { text: '@小北', mention: true },
      { text: ' 这笔是 280，', mention: false },
      { text: '@阿明', mention: true },
      { text: ' 看下', mention: false },
    ]);
    expect(splitMentions('没有提及', ['阿明'])).toEqual([{ text: '没有提及', mention: false }]);
    expect(splitMentions('@不是成员 的话', ['阿明'])).toEqual([{ text: '@不是成员 的话', mention: false }]);
  });
});

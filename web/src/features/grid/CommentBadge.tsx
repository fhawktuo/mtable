import { MessageOutlined } from '@ant-design/icons';
import { useRecordDrawer } from '@/features/record/RecordDrawerProvider';
import { cn } from '@/shared/cn';
import { useCommentCount } from './commentMarks';

/** 单元格角上的评论角标（合同 API-M4 §5）：几个还没解决的讨论；点它打开记录抽屉的「评论」页签 */
export function CommentBadge({ tableId, recordId, fieldId }: { tableId: string; recordId: string; fieldId: string | null }) {
  const count = useCommentCount(tableId, recordId, fieldId);
  const drawer = useRecordDrawer();
  if (count <= 0) return null;
  return (
    <button
      type="button"
      aria-label={`${count} 条讨论`}
      data-comment-count={count}
      className={cn(
        'pointer-events-auto absolute right-0.5 bottom-0.5 z-10 h-4 min-w-4 px-1 rounded-full bg-panel text-[10px] leading-none text-text-3 border border-line',
        'hover:text-primary hover:border-primary cursor-pointer flex items-center gap-0.5',
      )}
      onClick={(e) => {
        e.stopPropagation();
        drawer.open(recordId, 'comments', { fieldId });
      }}
      onMouseDown={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
    >
      <MessageOutlined />
      <span>{count}</span>
    </button>
  );
}

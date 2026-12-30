import { useEffect, useState } from 'react';
import { Image } from 'antd';
import { AppstoreOutlined, FileImageOutlined, PlusOutlined } from '@ant-design/icons';
import type { Field, FilterGroup, GalleryView, RecordItem, SortItem, Table } from '@/api';
import { LoadError, Loading } from '@/components/LoadState';
import { ExportMenu } from '@/features/export/ExportMenu';
import { ImportButton } from '@/features/import/ImportButton';
import { useRecordDrawer } from '@/features/record/RecordDrawerProvider';
import { FilterDropdown } from '@/features/filter/FilterDropdown';
import { SortDropdown } from '@/features/filter/SortDropdown';
import { useRecords } from '@/features/grid/useRecords';
import { ToolbarChecks, ToolbarSelect, ViewToolbar } from '@/features/view/ViewToolbar';
import { type SetTable, useViewPatch } from '@/features/view/useViewPatch';
import { fileUrl } from '@/api/files';
import { AttachmentChips } from '@/features/attachment/AttachmentChips';
import { asFileRefs, fileKind } from '@/features/attachment/attachmentModel';
import { CardBody } from '@/features/kanban/KanbanBoard';
import { cn } from '@/shared/cn';

type Props = { table: Table; view: GalleryView; setTable: SetTable; reloadTable: () => void; liveSeq?: number };

/** 记录画册：封面只读取配置的附件字段，卡片其余字段严格来自当前可见 schema。 */
export function GalleryBoard({ table, view, setTable, reloadTable, liveSeq = 0 }: Props) {
  const drawer = useRecordDrawer();
  const { view: current, patchView, saving } = useViewPatch(view, setTable);
  const config = current.config;
  const primary = table.fields.find((f) => f.isPrimary) ?? table.fields[0];
  const cover = table.fields.find((f) => f.id === config.coverFieldId && f.type === 'attachment') ?? null;
  const cardIds = config.cardFieldIds ?? [];
  const cardFields = cardIds
    .map((id) => table.fields.find((f) => f.id === id))
    .filter((f): f is Field => !!f && f.id !== primary?.id && f.id !== cover?.id);

  const [adhoc, setAdhoc] = useState<{ filter: FilterGroup | null; sort: SortItem[] }>(() => ({ filter: config.filter, sort: config.sort }));
  const [filterOpen, setFilterOpen] = useState(false);
  const [sortOpen, setSortOpen] = useState(false);
  const records = useRecords(current.id, adhoc.filter, adhoc.sort);

  useEffect(() => {
    setAdhoc({ filter: config.filter, sort: config.sort });
    // The selected view is the reset boundary; filter and sort edits stay in this page until saved.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [current.id]);
  useEffect(() => {
    if (liveSeq > 0) void records.reloadKeeping();
    // useRecords keeps reloadKeeping stable for this view id.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [liveSeq]);
  useEffect(() => drawer.subscribe(() => { void records.reloadKeeping(); }), [drawer, records.reloadKeeping, reloadTable]);

  const saveFilter = async () => { await patchView({ config: { filter: adhoc.filter } }); };
  const saveSort = async () => { await patchView({ config: { sort: adhoc.sort } }); };
  const saveConfig = (patch: Partial<GalleryView['config']>) => { void patchView({ config: patch }); };

  return (
    <div className="flex-1 min-h-0 flex flex-col" data-gallery>
      <ViewToolbar right={
        <>
          {table.allowImport !== false && <ImportButton baseId={table.baseId} tableId={table.id} />}
          {table.allowExport !== false && <ExportMenu source={{ baseId: table.baseId, viewId: current.id, filter: adhoc.filter, sort: adhoc.sort }} />}
          <button type="button" className="h-7 px-2 rounded-md flex items-center gap-1.5 text-sm text-text-2 hover:bg-panel-3 hover:text-text cursor-pointer" onClick={() => drawer.openNew()} data-gallery-new>
            <PlusOutlined className="text-text-3" />新建记录
          </button>
        </>
      }>
        <FilterDropdown
          fields={table.fields} value={adhoc.filter} saved={config.filter}
          onChange={(filter) => setAdhoc((q) => ({ ...q, filter }))} onSave={() => void saveFilter()}
          processing={saving} locked={current.lock?.mode === 'locked'} open={filterOpen}
          onOpenChange={(open) => { setFilterOpen(open); if (open) setSortOpen(false); }}
        />
        <SortDropdown
          fields={table.fields} value={adhoc.sort} saved={config.sort}
          onChange={(sort) => setAdhoc((q) => ({ ...q, sort }))} onSave={() => void saveSort()}
          processing={saving} locked={current.lock?.mode === 'locked'} open={sortOpen}
          onOpenChange={(open) => { setSortOpen(open); if (open) setFilterOpen(false); }}
        />
        <ToolbarSelect
          icon={<FileImageOutlined />} label="封面" text={cover?.name ?? '主字段'}
          options={[
            { value: null, label: '主字段', selected: !cover },
            ...table.fields.filter((f) => f.type === 'attachment').map((f) => ({ value: f.id, label: f.name, selected: f.id === cover?.id })),
          ]}
          onPick={(id) => saveConfig({ coverFieldId: id })}
          emptyText="没有附件字段，卡片显示主字段"
          testId="gallery-cover"
        />
        <ToolbarChecks
          icon={<AppstoreOutlined />} label="卡片字段"
          options={table.fields.filter((f) => f.id !== primary?.id && f.id !== cover?.id).map((f) => ({ value: f.id, label: f.name }))}
          selected={cardIds.filter((id) => table.fields.some((f) => f.id === id && f.id !== primary?.id && f.id !== cover?.id))}
          max={10} onChange={(ids) => saveConfig({ cardFieldIds: ids })}
          emptyText="没有其他字段"
        />
      </ViewToolbar>

      <div className="flex-1 min-h-0 overflow-auto bg-bg p-3 sm:p-4" data-gallery-content>
        {records.error ? <LoadError message={records.error} onRetry={() => void records.reload()} /> : records.loading ? <Loading /> : (
          <>
            {records.records.length === 0 ? (
              <div className="min-h-40 flex items-center justify-center text-sm text-text-3">没有匹配的记录</div>
            ) : (
              <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 2xl:grid-cols-4 gap-3 sm:gap-4" data-gallery-cards>
                {records.records.map((record) => (
                  <GalleryCard key={record.id} record={record} primary={primary} cover={cover} fields={cardFields} onOpen={() => drawer.open(record.id)} />
                ))}
              </div>
            )}
            {records.hasMore && (
              <div className="py-4 flex justify-center">
                <button type="button" onClick={records.loadMore} disabled={records.loadingMore} className="h-8 px-4 rounded-md border border-border text-sm text-text-2 hover:bg-panel-2 disabled:opacity-60 cursor-pointer" data-gallery-more>
                  {records.loadingMore ? '加载中…' : '加载更多'}
                </button>
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
}

export function GalleryCard({ record, primary, cover, fields, onOpen }: { record: RecordItem; primary?: Field; cover: Field | null; fields: Field[]; onOpen: () => void }) {
  const refs = cover ? asFileRefs(record.data[cover.id]) ?? [] : [];
  const image = refs.find((file) => fileKind(file) === 'image');
  return (
    <article
      role="button" tabIndex={0} aria-label={`打开记录：${primary ? String(record.data[primary.id] ?? '（空）') : '（空）'}`}
      onClick={onOpen}
      onKeyDown={(event) => {
        if (event.target !== event.currentTarget) return;
        if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); onOpen(); }
      }}
      className="group min-w-0 overflow-hidden rounded-xl border border-border bg-panel-2 shadow-sm hover:shadow-pop hover:border-primary/40 focus-visible:outline-2 focus-visible:outline-primary cursor-pointer"
      data-gallery-card={record.id}
    >
      <div className="aspect-[4/3] bg-panel-3 overflow-hidden flex items-center justify-center" data-gallery-cover>
        {image ? (
          <Image
            src={fileUrl(image.id)} alt={image.name} preview={{ mask: '查看图片' }}
            className="h-full w-full object-cover transition-transform duration-200 group-hover:scale-[1.02]"
            style={{ width: '100%', height: '100%', objectFit: 'cover' }}
            onClick={(event) => event.stopPropagation()}
            fallback="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='24' height='24' viewBox='0 0 24 24'%3E%3Cpath fill='%23999' d='M21 19V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2M8.5 13.5l2.5 3.01L14.5 12l4.5 6H5z'/%3E%3C/svg%3E"
          />
        ) : (
          <div className="flex flex-col items-center gap-2 text-text-4" aria-label="无封面图片">
            <FileImageOutlined className="text-3xl" />
            <span className="text-xs">{cover ? '无封面图片' : '主字段封面'}</span>
          </div>
        )}
      </div>
      <div className="p-3">
        <div className="text-sm font-semibold text-text line-clamp-2 min-h-10" data-gallery-title>
          {primary ? String(record.data[primary.id] ?? '').trim() || '（空）' : '（空）'}
        </div>
        {fields.length > 0 && (
          <div className={cn('mt-2 border-t border-border/70 pt-2')} onClick={(event) => event.stopPropagation()} onKeyDown={(event) => event.stopPropagation()} data-gallery-fields>
            <CardBody record={record} fields={fields} hideTitle />
          </div>
        )}
        {cover && refs.length > 1 && <span className="sr-only">{refs.length} 个附件</span>}
        {cover && refs.length > 0 && !image && (
          <div className="mt-2" onClick={(event) => event.stopPropagation()} onKeyDown={(event) => event.stopPropagation()}>
            <AttachmentChips items={refs} size="sm" max={3} />
          </div>
        )}
      </div>
    </article>
  );
}

import { useEffect, useRef, useState } from 'react';
import { DndContext, KeyboardSensor, PointerSensor, closestCenter, useSensor, useSensors, type DragEndEvent } from '@dnd-kit/core';
import { SortableContext, arrayMove, useSortable, verticalListSortingStrategy } from '@dnd-kit/sortable';
import { CSS } from '@dnd-kit/utilities';
import { CopyOutlined, DeleteOutlined, HolderOutlined, LinkOutlined, PictureOutlined, ReloadOutlined, ShareAltOutlined, StopOutlined, UploadOutlined } from '@ant-design/icons';
import { App, Button, Checkbox, DatePicker, Input, Popconfirm, Select, Switch } from 'antd';
import dayjs from 'dayjs';
import type { Field, FormView, Table, ViewFormConfig } from '@/api';
import type { FormGroupField } from '@/api/types-m2-views';
import { errorMessage } from '@/api/client';
import { fileUrl, uploadFile } from '@/api/files';
import { listMembers, type Member } from '@/api/members';
import { getView, revokeFormShare, rotateFormShare, shareForm } from '@/api/views';
import { TypeIcon } from '@/components/TypeIcon';
import { type SetTable, useViewPatch } from '@/features/view/useViewPatch';
import { ToolbarPopup, ViewToolbar } from '@/features/view/ViewToolbar';
import { cn } from '@/shared/cn';
import { isFormWritable } from '@/shared/fieldMeta';
import { useElementWidth } from '@/shared/useElementWidth';
import { FormShell } from './FormShell';
import { useFormDraft } from './useFormDraft';
import { MAX_FORM_NOTIFY_MEMBERS, brandImageProblem, receiptCandidates, redirectUrlProblem, reorderGroupFields, shellFieldsOf, updateGroupField, withGroupField, withoutGroupField } from './formModel';

type BoardProps = { table: Table; view: FormView; setTable: SetTable; reloadTable: () => void };

export function FormViewEditor(props: BoardProps) {
  return <FormEditor key={props.view.id} {...props} />;
}

function FormEditor({ table, view, setTable }: BoardProps) {
  const { ref: layoutRef, width } = useElementWidth<HTMLDivElement>();
  const wide = width >= 850;
  const [panel, setPanel] = useState<'config' | 'preview'>('config');
  const { message } = App.useApp();
  const patch = useViewPatch(view, setTable);
  const { view: current } = patch;
  const { draft, save: saveDraft, flush, discard, locked, dirty, saving, failed } = useFormDraft(patch);
  // 附件和系统/派生只读字段不进表单；关联字段可在表单里选择并提交。
  const writable = table.fields.filter(isFormWritable);
  const save = (next: ViewFormConfig) => {
    saveDraft({
      ...next,
      fields: next.fields.filter((group) => writable.some((field) => field.id === group.fieldId)).map((group) => (
        writable.some((field) => field.id === group.fieldId && field.isRequired)
          ? { ...group, required: true }
          : group
      )),
    });
  };

  const selected = draft.fields
    .map((g) => writable.find((f) => f.id === g.fieldId))
    .filter((f): f is Field => !!f);
  const unselected = writable.filter((f) => !draft.fields.some((g) => g.fieldId === f.id));
  const groupOf = (fieldId: string) => draft.fields.find((g) => g.fieldId === fieldId) ?? null;
  // X2：回执只能发给表单里邮箱格式的字段；点名通知的成员来自成员列表
  const receiptFields = receiptCandidates(draft, writable);
  const [members, setMembers] = useState<Member[]>([]);
  // X2：跳转地址先本地预检，合法才发 PATCH——每键防抖下中间态 h / ht / https 必 400；不合法就地提示
  const [redirectInput, setRedirectInput] = useState(draft.redirectUrl ?? '');
  const redirectProblem = redirectUrlProblem(redirectInput);
  // 聚焦期间保留正在输入的文本；未聚焦时跟随服务端回来的最新值（外部重载后不会显示旧地址）
  const redirectFocused = useRef(false);
  useEffect(() => {
    if (!redirectFocused.current) setRedirectInput(draft.redirectUrl ?? '');
  }, [draft.redirectUrl]);
  useEffect(() => {
    let alive = true;
    listMembers()
      .then((list) => {
        if (alive) setMembers(list.members);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, []);

  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor),
  );
  const onDragEnd = ({ active, over }: DragEndEvent) => {
    if (!over || active.id === over.id) return;
    const ids = selected.map((f) => f.id);
    const from = ids.indexOf(String(active.id));
    const to = ids.indexOf(String(over.id));
    if (from < 0 || to < 0) return;
    save(reorderGroupFields(draft, arrayMove(ids, from, to)));
  };

  // ---- 分享 ----
  const [shareToken, setShareToken] = useState<string | null>(view.shareToken ?? null);
  const token = shareToken;
  const [shareReady, setShareReady] = useState(false);
  const shareRequest = useRef(0);
  const sharing = useRef(false);
  useEffect(() => {
    if (sharing.current) return;
    let alive = true;
    const seq = ++shareRequest.current;
    setShareReady(false);
    void getView(view.id)
      .then((latest) => {
        if (alive && seq === shareRequest.current) {
          setShareToken(latest.type === 'form' ? latest.shareToken ?? null : null);
        }
      })
      .catch(() => {})
      .finally(() => {
        if (alive && seq === shareRequest.current) setShareReady(true);
      });
    return () => {
      alive = false;
      if (shareRequest.current === seq) shareRequest.current += 1;
    };
  }, [table, view.id]);
  const shareUrl = token ? `${window.location.origin}/f/${token}` : null;
  const [shareBusy, setShareBusy] = useState(false);
  const runShare = async (action: () => Promise<{ token: string } | null>, done: string) => {
    if (locked || sharing.current) return;
    sharing.current = true;
    const seq = ++shareRequest.current;
    setShareBusy(true);
    try {
      if (!await flush()) return;
      const res = await action();
      const nextToken = res ? res.token : null;
      if (seq === shareRequest.current) {
        setShareToken(nextToken);
        setShareReady(true);
      }
      message.success(done);
    } catch (err) {
      message.error(`操作失败：${errorMessage(err)}`);
    } finally {
      sharing.current = false;
      setShareBusy(false);
    }
  };
  const copyLink = async () => {
    if (!shareUrl) return;
    try {
      await navigator.clipboard.writeText(shareUrl);
      message.success('链接已复制');
    } catch {
      // 非安全上下文（http）下剪贴板不可用：把链接填进输入框让用户自己复制
      message.info('浏览器不允许自动复制，请手动选中链接复制');
    }
  };

  const status = locked ? '仅本页预览' : failed ? '保存失败，草稿已保留' : saving ? '保存中…' : dirty ? '未保存' : '已保存';

  return (
    <div className="flex-1 min-h-0 flex flex-col" data-form-editor>
      <ViewToolbar
        right={
          <>
            <span className="mr-2 text-xs text-text-3 flex items-center gap-1" data-form-save-status={locked ? 'preview' : failed ? 'failed' : saving ? 'saving' : dirty ? 'dirty' : 'saved'}>
              {locked || dirty ? null : <span className="size-1.5 rounded-full bg-success" />}
              {status}
              {!locked && failed && <>
                <Button size="small" type="link" onClick={() => void flush()}>重试保存</Button>
                <Popconfirm title="放弃未保存的改动？" onConfirm={discard}>
                  <Button size="small" type="link">放弃草稿</Button>
                </Popconfirm>
              </>}
            </span>
            <ToolbarPopup
              icon={<ShareAltOutlined />}
              label={<>分享：<span className="text-text">{!shareReady ? '读取中…' : token ? '已生成链接' : '未生成'}</span></>}
              width={360}
              panel={
                <div className="p-3 flex flex-col gap-2" data-form-share>
                  {!shareReady ? (
                    <div className="text-sm text-text-2">正在读取分享状态…</div>
                  ) : shareUrl ? (
                    <>
                      <Input readOnly value={shareUrl} data-form-share-url />
                      <div className="flex flex-wrap gap-2">
                        <Button size="small" icon={<CopyOutlined />} onClick={() => void copyLink()} disabled={shareBusy}>复制</Button>
                        <Button size="small" icon={<LinkOutlined />} href={shareUrl} target="_blank">打开</Button>
                        <Button size="small" icon={<ReloadOutlined />} disabled={locked} loading={shareBusy} onClick={() => void runShare(() => rotateFormShare(current.id), '已轮换，旧链接失效')}>轮换</Button>
                        <Button size="small" danger icon={<StopOutlined />} disabled={locked || shareBusy} onClick={() => void runShare(async () => { await revokeFormShare(current.id); return null; }, '已撤销链接')}>撤销</Button>
                      </div>
                      <div className="text-xs text-text-3">轮换后旧链接立即失效；撤销后公开页显示「表单不存在或链接已撤销」。</div>
                    </>
                  ) : (
                    <>
                      <div className="text-sm text-text-2">生成链接后，任何人无需登录就能通过 /f/… 打开并提交这张表单。</div>
                      <Button type="primary" size="small" icon={<LinkOutlined />} disabled={locked} loading={shareBusy} onClick={() => void runShare(() => shareForm(current.id), '已生成链接')} data-form-share-create>
                        生成链接
                      </Button>
                    </>
                  )}
                </div>
              }
            />
          </>
        }
      >
        <span className="text-sm text-text-3">{locked ? '视图已锁定，修改不会发布到公开表单' : (wide ? '左边是实时预览，右边改配置（改动自动保存）' : '切换查看预览和配置（改动自动保存）')}</span>
      </ViewToolbar>

      <div ref={layoutRef} className="flex-1 min-h-0 flex flex-col" data-form-layout={wide ? 'split' : 'tabs'}>
        {!wide && <div className="flex shrink-0 gap-2 border-b border-border bg-panel px-4 py-2">
          <Button data-form-panel="config" aria-pressed={panel === 'config'} type={panel === 'config' ? 'primary' : 'default'} onClick={() => setPanel('config')}>配置</Button>
          <Button data-form-panel="preview" aria-pressed={panel === 'preview'} type={panel === 'preview' ? 'primary' : 'default'} onClick={() => setPanel('preview')}>预览</Button>
        </div>}
        <div className="flex flex-1 min-h-0">
          {/* 预览 */}
          <div className={cn('flex-1 min-w-0 overflow-auto bg-bg p-3 sm:p-6', !wide && panel !== 'preview' && 'hidden')} data-form-preview>
            <div className="max-w-[640px] mx-auto bg-panel rounded-xl shadow-card p-6">
              <FormShell
                idPrefix="preview"
                title={draft.title}
                description={draft.description}
                logoUrl={draft.logoAssetId ? fileUrl(draft.logoAssetId) : null}
                bannerUrl={draft.bannerAssetId ? fileUrl(draft.bannerAssetId) : null}
                fields={shellFieldsOf(draft, writable, true)}
                values={{}}
                onChange={() => {}}
                size="middle"
              />
            </div>
          </div>

          {/* 配置 */}
          <div className={cn('shrink-0 bg-panel overflow-auto p-4 flex flex-col gap-6', wide ? 'w-[380px] border-l border-border' : 'w-full', !wide && panel !== 'config' && 'hidden')} data-form-config>
            <section className="flex flex-col gap-2">
              <h3 className="text-sm font-medium text-text">标题与说明</h3>
              <Input
                maxLength={200}
                value={draft.title}
                placeholder="表单标题"
                onChange={(e) => save({ ...draft, title: e.target.value })}
                data-form-title
              />
              <Input.TextArea
                rows={3}
                maxLength={2000}
                value={draft.description ?? ''}
                placeholder="说明（可选）：告诉填写人这张表是干什么的"
                onChange={(e) => save({ ...draft, description: e.target.value || null })}
                data-form-description
              />
            </section>

            <section className="flex flex-col gap-2">
              <h3 className="text-sm font-medium text-text">字段</h3>
              <div className="text-xs text-text-3">勾选要显示的字段，拖动调整顺序；标签、提示留空就用字段自己的名字和描述。</div>
              <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={onDragEnd}>
                <SortableContext items={selected.map((f) => f.id)} strategy={verticalListSortingStrategy}>
                  <div className="flex flex-col gap-2">
                    {selected.map((field) => (
                      <FieldRow
                        key={field.id}
                        field={field}
                        group={groupOf(field.id)}
                        draggable
                        onToggle={(on) => save(on ? withGroupField(draft, field) : withoutGroupField(draft, field.id))}
                        onUpdate={(patch) => save(updateGroupField(draft, field.id, patch))}
                      />
                    ))}
                  </div>
                </SortableContext>
              </DndContext>
              {unselected.length ? (
                <>
                  <div className="text-xs text-text-3 mt-2">未加入表单</div>
                  <div className="flex flex-col gap-2">
                    {unselected.map((field) => (
                      <FieldRow
                        key={field.id}
                        field={field}
                        group={null}
                        draggable={false}
                        onToggle={(on) => save(on ? withGroupField(draft, field) : withoutGroupField(draft, field.id))}
                        onUpdate={(patch) => save(updateGroupField(draft, field.id, patch))}
                      />
                    ))}
                  </div>
                </>
              ) : null}
            </section>

            <section className="flex flex-col gap-3" data-form-branding>
              <h3 className="text-sm font-medium text-text">品牌图、跳转与回执</h3>
              <BrandSlot kind="logo" label="Logo" tableId={table.id} assetId={draft.logoAssetId ?? null} onSet={(id) => save({ ...draft, logoAssetId: id })} onClear={() => save({ ...draft, logoAssetId: null })} />
              <BrandSlot kind="banner" label="横幅" tableId={table.id} assetId={draft.bannerAssetId ?? null} onSet={(id) => save({ ...draft, bannerAssetId: id })} onClear={() => save({ ...draft, bannerAssetId: null })} />
              <label className="flex flex-col gap-1.5">
                <span className="text-xs text-text-2">提交成功后跳转到（留空 = 留在成功页）</span>
                <Input
                  maxLength={2048}
                  value={redirectInput}
                  status={redirectProblem ? 'error' : undefined}
                  placeholder="/thanks 或 https://partner.example.com/thanks"
                  onFocus={() => {
                    redirectFocused.current = true;
                  }}
                  onBlur={() => {
                    redirectFocused.current = false;
                    // 合法的输入已在保存路上，对齐到配置值；不合法的保留原文让人改
                    if (redirectUrlProblem(redirectInput) === null) setRedirectInput(draft.redirectUrl ?? '');
                  }}
                  onChange={(e) => {
                    const raw = e.target.value;
                    setRedirectInput(raw);
                    if (redirectUrlProblem(raw) === null) save({ ...draft, redirectUrl: raw.trim() || null });
                  }}
                  data-form-redirect
                />
                {redirectProblem ? (
                  <span className="text-xs text-danger" role="alert" data-form-redirect-error>
                    {redirectProblem}
                  </span>
                ) : null}
                <span className="text-xs text-text-3">只能是站内路径（以 / 开头）或管理员允许名单里的 https:// 域名；成功页会显示目标并倒计时，填写人可以取消。</span>
              </label>
              <label className="flex flex-col gap-1.5">
                <span className="text-xs text-text-2">给填写人发确认邮件（回执）</span>
                <Select
                  allowClear
                  showSearch
                  optionFilterProp="label"
                  className="w-full"
                  placeholder={receiptFields.length ? '选一个邮箱字段' : '先把邮箱格式的单行文本字段放进表单'}
                  disabled={!receiptFields.length}
                  value={draft.receiptEmailFieldId && receiptFields.some((f) => f.id === draft.receiptEmailFieldId) ? draft.receiptEmailFieldId : undefined}
                  options={receiptFields.map((f) => ({ value: f.id, label: f.name }))}
                  onChange={(v) => save({ ...draft, receiptEmailFieldId: v ?? null })}
                  data-form-receipt
                />
                <span className="text-xs text-text-3">提交成功后往该字段填的邮箱发一封固定文案的确认邮件，不带提交内容；每张表单每小时最多 30 封。</span>
              </label>
              <label className="flex flex-col gap-1.5">
                <span className="text-xs text-text-2">有新提交时通知</span>
                <Select
                  mode="multiple"
                  showSearch
                  optionFilterProp="label"
                  maxTagCount="responsive"
                  className="w-full"
                  placeholder="选成员（创建者总会收到）"
                  value={draft.notifyMemberIds ?? []}
                  options={members.map((m) => ({ value: m.userId, label: m.email ? `${m.name}（${m.email}）` : m.name }))}
                  onChange={(v) => save({ ...draft, notifyMemberIds: v.slice(0, MAX_FORM_NOTIFY_MEMBERS) })}
                  data-form-notify
                />
              </label>
            </section>

            <section className="flex flex-col gap-3">
              <h3 className="text-sm font-medium text-text">设置</h3>
              <label className="flex flex-col gap-1.5">
                <span className="text-xs text-text-2">提交成功后的提示（留空用默认）</span>
                <Input maxLength={200} value={draft.successMessage ?? ''} placeholder="已收到，谢谢！" onChange={(e) => save({ ...draft, successMessage: e.target.value || null })} data-form-success />
              </label>
              <div className="flex items-center justify-between gap-3">
                <span className="text-sm text-text">提交后允许再填一份</span>
                <Switch size="small" checked={draft.submitAnother} onChange={(v) => save({ ...draft, submitAnother: v })} data-form-submit-another />
              </div>
              <div className="flex items-center justify-between gap-3">
                <span className="text-sm text-text">停止接收新提交</span>
                <Switch size="small" checked={draft.closed} onChange={(v) => save({ ...draft, closed: v })} data-form-closed />
              </div>
              <label className="flex flex-col gap-1.5">
                <span className="text-xs text-text-2">截止时间（过了就停收）</span>
                <DatePicker
                  showTime={{ format: 'HH:mm' }}
                  format="YYYY-MM-DD HH:mm"
                  className="w-full"
                  value={draft.expiresAt ? dayjs(draft.expiresAt) : null}
                  onChange={(d) => save({ ...draft, expiresAt: d ? d.toISOString() : null })}
                  placeholder="不截止"
                  data-form-expires
                />
              </label>
            </section>
          </div>
        </div>
      </div>
    </div>
  );
}

/** 品牌图一格：就地上传（前端先查类型和体积），预览用同一张图 */
function BrandSlot({
  kind,
  label,
  tableId,
  assetId,
  onSet,
  onClear,
}: {
  kind: 'logo' | 'banner';
  label: string;
  tableId: string;
  assetId: string | null;
  onSet: (id: string) => void;
  onClear: () => void;
}) {
  const { message } = App.useApp();
  const [busy, setBusy] = useState(false);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const pick = async (file: File) => {
    const problem = brandImageProblem(file);
    if (problem) {
      message.error(problem);
      return;
    }
    setBusy(true);
    try {
      const ref = await uploadFile(tableId, file);
      onSet(ref.id);
    } catch (err) {
      message.error(`上传失败：${errorMessage(err)}`);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="flex items-center gap-3" data-form-brand={kind}>
      {assetId ? (
        <img src={fileUrl(assetId)} alt="" className={kind === 'logo' ? 'h-12 w-12 object-contain rounded border border-border' : 'h-12 w-36 object-cover rounded border border-border'} />
      ) : (
        <span className="h-12 w-12 rounded border border-dashed border-border flex items-center justify-center text-text-4"><PictureOutlined /></span>
      )}
      <div className="flex flex-col gap-1 min-w-0">
        <span className="text-xs text-text-2">{label}（PNG / JPEG / WebP / GIF，≤ 2 MB）</span>
        <div className="flex gap-2">
          <Button size="small" icon={<UploadOutlined />} loading={busy} onClick={() => inputRef.current?.click()} data-form-brand-upload={kind}>
            {assetId ? '更换' : '上传'}
          </Button>
          {assetId ? (
            <Button size="small" danger icon={<DeleteOutlined />} onClick={onClear} data-form-brand-remove={kind}>
              移除
            </Button>
          ) : null}
        </div>
      </div>
      <input
        ref={inputRef}
        type="file"
        accept="image/png,image/jpeg,image/webp,image/gif"
        className="hidden"
        data-form-brand-input={kind}
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = '';
          if (file) void pick(file);
        }}
      />
    </div>
  );
}

function FieldRow({
  field, group, draggable, onToggle, onUpdate,
}: {
  field: Field;
  group: FormGroupField | null;
  draggable: boolean;
  onToggle: (on: boolean) => void;
  onUpdate: (patch: Partial<Omit<FormGroupField, 'fieldId'>>) => void;
}) {
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({ id: field.id, disabled: !draggable });
  return (
    <div
      ref={setNodeRef}
      style={{ transform: CSS.Transform.toString(transform), transition }}
      className={cn('rounded-lg border border-border bg-panel p-3 flex flex-col gap-2', isDragging && 'opacity-60 shadow-pop relative z-10')}
      data-form-field-row={field.id}
      data-checked={group ? '1' : undefined}
    >
      <div className="flex items-center gap-2">
        <button
          type="button"
          className={cn('size-6 flex items-center justify-center rounded text-text-4 hover:text-text hover:bg-panel-3', draggable ? 'cursor-grab touch-none' : 'cursor-not-allowed opacity-40')}
          aria-label={draggable ? '拖动排序' : '未加入表单，不能排序'}
          disabled={!draggable}
          {...attributes}
          {...listeners}
        >
          <HolderOutlined />
        </button>
        <Checkbox
          checked={!!group}
          disabled={field.isRequired && !!group}
          onChange={(e) => {
            if (!e.target.checked && field.isRequired) return;
            onToggle(e.target.checked);
          }}
          aria-label={`${field.name} 显示在表单里`}
        />
        <TypeIcon type={field.type} className="text-text-3" />
        <span className="text-sm text-text flex-1 truncate">{field.name}</span>
        {field.isRequired ? <span className="text-xs text-warning shrink-0">字段必填</span> : null}
      </div>
      {group ? (
        <div className="pl-8 flex flex-col gap-2">
          <label className="text-xs text-text-3 flex flex-col gap-1">显示名称
            <Input size="small" maxLength={100} placeholder={field.name} value={group.label ?? ''} onChange={(e) => onUpdate({ label: e.target.value || null })} />
          </label>
          <label className="text-xs text-text-3 flex flex-col gap-1">填写提示
            <Input size="small" maxLength={200} placeholder="可选" value={group.help ?? ''} onChange={(e) => onUpdate({ help: e.target.value || null })} />
          </label>
          {field.type === 'link' ? <div className="text-xs text-warning">公开分享后，填写者可以搜索并看到目标记录的主字段。</div> : null}
          <Checkbox checked={field.isRequired || group.required} disabled={field.isRequired} onChange={(e) => onUpdate({ required: e.target.checked })}>
            必填{field.isRequired ? '（字段本身必填，不能取消）' : ''}
          </Checkbox>
        </div>
      ) : null}
    </div>
  );
}

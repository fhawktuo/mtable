# 参考实现调研：NocoDB（后端 + 数据模型）

> 源码：nocodb （monorepo，Node/NestJS + Nuxt3）
> 许可：Sustainable Use License —— **仅允许自用/非商业**，不可对外提供商业服务，衍生作品必须显著声明"已修改"。**不能直接搬代码**。
> 调研日期：2026-12-09。只读，未修改源码。

## 1. 字段类型（packages/nocodb-sdk/src/lib/UITypes.ts:17-64）

枚举 48 项。另有 4 个"仅显示名"的 meta 变体：RichText / SmartText / AIButton / AIPrompt。

| 分类 | 类型 | 关键配置项 |
|---|---|---|
| 文本标量 | SingleLineText / LongText / Email / URL / PhoneNumber / JSON / UUID / Geometry / GeoData / SpecificDBType | LongText: meta.richMode 富文本、meta.smartMode、meta.ai；SpecificDBType 直通原生 DB 类型 |
| 数值度量 | Number / Decimal / Percent / Currency / Duration / Rating / Year | Number{separator,abbreviate}；Decimal{precision 1..8}；Currency{currency_code,currency_locale,precision}；Percent{precision,is_progress,shape}；Duration{duration 0..9}；Rating{max,iconIdx,icon,color} |
| 枚举选择 | SingleSelect / MultiSelect / Checkbox / Colour | 选项存 SelectOption 表；Checkbox{icon,color}；Colour{displayFormat: swatch_hex|swatch_only|hex_only} |
| 时间 | Date / DateTime / Time / Year | meta: date_format / time_format / is12hrFormat |
| 附件 | Attachment | 值 = {id:FileReference,title,mimetype,size,path,url} 数组 |
| 关系 | LinkToAnotherRecord / Links(V1,V2) / Lookup / Rollup / Count | LTAR 支持 6 种关系 hm/bt/mm/oo/om/mo，可跨 base；Links V2 多两个 Order 列做"每条父/子内排序"；Lookup{fk_relation_column_id,fk_lookup_column_id}；Rollup{rollup_function: count/countAll/min/max/avg/countDistinct/sumDistinct/avgDistinct/sum/formula}；Count 枚举存在但已从 isVirtualCol 剔除 |
| 系统 | CreatedTime / LastModifiedTime / CreatedBy / LastModifiedBy | LastModified* 支持按字段追踪（meta.fields_mode + LmtTrackedField 表） |
| 特殊 | AutoNumber / Barcode / QrCode / Button / Order / Deleted / Meta | ButtonColumn{type: webhook|url|ai|script|workflow, label, theme, color, icon, filters, output_column_ids}；Formula{formula_raw, formula, parsed_tree, error} + meta.display_type 借用另一列渲染器 |

判据函数：isVirtualCol / isReadOnlyColumn / numericUITypes / FORM_HIDDEN_UI_TYPES / getEquivalentUIType（用 parsed_tree.dataType 反推公式结果等效类型，供筛选/聚合/格式化复用）。

## 2. 视图（globals.ts:44-54 + src/models/*View*.ts）

ViewTypes: FORM=1, GALLERY=2, GRID=3, KANBAN=4, MAP=5, CALENDAR=6, LIST=7, TIMELINE=8, GANTT=9。

View 主干：id, fk_model_id, title, description, type, order, show, show_system_fields, lock_type, meta(JSON), uuid, password(bcrypt), row_coloring_mode。
ViewLockType: personal | locked | collaborative（locked 只有 creator 能解锁）。

| 视图 | 专属配置 |
|---|---|
| GRID | row_height(0..3)；meta.frozen_column_count、hide_empty_groups；GridViewColumn{show,order,width:'200px',group_by,group_by_order,group_by_sort,group_by_enabled,aggregation} |
| KANBAN | fk_grp_col_id（堆叠字段）、fk_cover_image_col_id、summary_fn/fk_summary_col_id/summary_label/summary_colors |
| CALENDAR | calendar_range[]{fk_from_column_id,fk_to_column_id,label}（可多段）、fk_cover_image_col_id；列可 bold/italic/underline |
| TIMELINE | timeline_range{fk_from_column_id,fk_to_column_id} |
| GANTT | 独立表 DateDependency：fk_start_date_field_id/fk_end_date_field_id/fk_duration_field_id/fk_dependency_linkrow_field_id、dependency_linkrow_role(predecessors|successors)、dependency_connection_type(4 种)、dependency_buffer_type(flexible|fixed|none)+days、include_weekends、is_active |
| MAP | fk_geo_data_col_id |
| GALLERY | fk_cover_image_col_id、cover_image_idx、restrict_number/size/types、next_enabled/prev_enabled |
| FORM | heading/subheading/success_msg/redirect_url/redirect_after_secs/email/banner_image_url/logo_url/starts_at/expires_at/submit_another_form/show_blank_form/save_draft_to_browser；FormViewColumn{label,help,description,required,enable_scanner,show,order} |
| LIST | CE 下是空桩（ListView.ts 21 行），完整配置未确认 |

视图复制可勾选 8 个维度（packages/nocodb-sdk/src/lib/viewUtils.ts:47-163）：字段可见性/顺序、列宽、行高、筛选、分组、排序、行色。

## 3. 过滤 / 排序 / 分组

Filter 模型（src/models/Filter.ts）：**一张 nc_filter_exp 表服务 7 种宿主**（视图/Webhook/行色/关系限条/RLS/按钮/Widget），字段 fk_view_id|fk_hook_id|fk_row_color_condition_id|fk_link_col_id|fk_rls_policy_id|fk_button_col_id|fk_widget_id|fk_level_id + fk_column_id + comparison_op + comparison_sub_op + value + logical_op(and|or|not) + **is_group + children[]** + fk_parent_id + order + enabled。
→ **嵌套条件组 = is_group + logical_op + children**，UI 上限 MAX_NESTED_LEVEL = 5（nc-gui/utils/filterUtils.ts:33）。

运算符全集（lib/parser/queryFilter/query-filter-ops.ts，32 个）：
eq neq ieq nieq not like nlike empty notempty null notnull checked notchecked blank notblank allof anyof nallof nanyof gt lt gte lte ge le in is isnot isWithin btw nbtw
日期子算子（comparisonSubOpList，filterUtils.ts:620+）：today/tomorrow/yesterday/oneWeekAgo/oneWeekFromNow/oneMonthAgo/oneMonthFromNow/pastWeek/pastMonth/pastYear/nextWeek/nextMonth/nextYear/nextNumberOfDays/pastNumberOfDays/nextNumberOfHours/pastNumberOfHours/nextNumberOfMinutes/pastNumberOfMinutes/daysAgo/daysFromNow/hoursAgo/hoursFromNow/minutesAgo/minutesFromNow/dateRange/thisCalendarWeek/... 共 30 余个。

按类型可用集（lib/filter/filterUtils.ts 的 comparisonOpList()，千行显式表）：
- checked/notchecked 仅 Checkbox
- eq/neq 排除 Checkbox/MultiSelect/Attachment/User/CreatedBy/LastModifiedBy
- ieq/nieq 仅文本类（含 Formula）
- like/nlike 排除选择/日期/数值/人员/颜色/时间
- allof/anyof/nallof/nanyof 仅 MultiSelect/Attachment/Link/Lookup
- gt/lt/gte/lte 仅数值与日期
- isWithin 仅日期
- blank/notblank 面向附件/关系/人员

Sort（src/models/Sort.ts）：direction = asc|desc|**count-asc|count-desc**（分组内按记录数）、order_by = alphabetical|option_order、fk_lookup_col_id、fk_level_id、enabled、order。

分组：GROUP_BY_MAX_LEVELS = 5（globals.ts:83）；SPLIT_GROUP_MAX_COMBINATIONS = 10000；配置不落独立表，而是 GridViewColumn.group_by/group_by_order/group_by_sort/group_by_enabled；hide_empty_groups 在 view.meta。

聚合（lib/aggregationHelper.ts）：Common(count/count_empty/count_filled/count_unique/percent_*) + Numerical(sum/min/max/avg/median/std_dev/range) + Boolean + Date(earliest/latest/date_range/month_range) + Attachment(size)。同一套函数跨四处复用：列 footer、group by、kanban 堆叠汇总、dashboard widget。

## 4. 权限

| 枚举（lib/enums.ts） | 取值 |
|---|---|
| OrgUserRoles | super, org-level-creator, org-level-viewer（后两者 deprecated） |
| EnterpriseOrgUserRoles | cloud-org-level-owner(ADMIN)/creator/viewer |
| WorkspaceUserRoles | workspace-level-{owner,creator,inherit,editor,commenter,viewer,no-access} |
| ProjectRoles | owner, creator, inherit, editor, commenter, viewer, no-access, app-user |
| InterfaceRoles | interface-{editor,commenter,viewer,no-access} |

ACL（src/utils/acl.ts，1240 行）：roleScopes + permissionScopes 按角色逐条列举操作白名单（baseCreate/tableCreate/dataList/dataInsert/viewCreate/viewColumnUpdate/dataExport…），角色间按 include 继承，OWNER include 为空 = 全量。NON_SEAT_ROLES 决定谁不占席位。

新细粒度模型（lib/permission/index.ts）：Permission{entity, entity_id, permission, granted_type, granted_role, subjects[], enforce_for_form, enforce_for_automation}；entity = table|field|document|dashboard|app|chat_artifact|vault|interface_page；PermissionKey 15 项（TABLE_VISIBILITY / TABLE_RECORD_ADD/DELETE / TABLE_DATA_DOWNLOAD / **RECORD_FIELD_EDIT** / DOCUMENT_* / DASHBOARD_* / ROUTINE_INVOKE / APP_USE / VAULT_REFERENCE / INTERFACE_PAGE_CSV_*）；PermissionRole 5 级带权重 owner6/creator5/editor4/commenter3/viewer2；选项 creators_and_up / editors_and_up(默认) / viewers_and_up / specific_users / everyone / nobody。
**CE 下 Permission.list() 返回 []、isAllowed() 恒 true**（src/models/Permission.ts:33-58 显式 placeholder）——这套在社区版不生效。

RLS：nc_rls_policies{fk_model_id,title,enabled,is_default,default_behavior: show_all|deny_all|condition,order,meta} + nc_rls_policy_subjects{subject_type: user|team|role}，**行级条件直接复用 nc_filter_exp**（加 fk_rls_policy_id 列）→ "策略 = 主体集合 + 一棵 Filter 树 + 默认行为"。

## 5. 其他能力

- 共享：View.uuid + password(bcrypt)；匿名端 /api/v{1,2}/public/shared-view/:uuid/{meta,rows,count,aggregate,groupby,group/:colId,nested/:colId,downloadAttachment}；共享 base 走 Base.uuid + Base.is_snapshot；NcAccessSource = user|shared-base|shared-view|shared-form|shared-doc|shared-interface|shared-dashboard。
- 评论：Comment{fk_model_id,fk_doc_id,row_id,fk_column_id(空=整条记录),anchor_id,comment,parent_comment_id,resolved_by,attachments[],meta} + CommentReaction{comment_id,row_id,reaction}；通知偏好 CommentNotificationPreference: all|mentions。
- 审计：Audit{user,fk_user_id,ip,user_agent,fk_model_id,row_id,op_type,details{old_data,data,column_meta},version,fk_parent_id}；AuditV1OperationTypes 3000+ 行覆盖 USER_*/WORKSPACE_*/TABLE_*/FIELD_*/DATA_*；按 column_meta 渲染逐字段 diff。
- 撤销：nc_operation_logs{seq,tab_id,forward_op,inverse_op,entity_type/id/title,scope_type: base|table|view|dashboard|workflow|script,status: active|undone|errored} —— 设计成**每 tab 的 undo/redo 栈**；CE 的 useUndoRedo 是空实现。
- Webhook/自动化：Hook{fk_model_id,title,type,event: record|manual,operation:[insert,update,delete],condition+HookFilter,payload,headers,url,retries,retry_interval,timeout,active,version: v1|v2|v3,trigger_fields,comment_config}；v3 通知四类 URL|Email|Script|Messaging(Slack/Discord/Telegram/Whatsapp/Twilio) 支持 Handlebars 模板；HookLog 记录 payload/conditions/response/error_code/execution_time。AutomationTypes = SCRIPT | WORKFLOW。
- API Token：ApiToken{fk_user_id,base_id,description,permissions,expiry,enabled,ip_allowlist} + nc_api_token_scopes{resource_type: base|workspace|all(用 '*')} × permission_category(records,tables,fields,views,base,comments,webhooks,users,workflows,agents,scripts,integrations,environments,apps,workspaces) × level(none|read|write|delete)；OpenAPI 按 base 生成 /api/v{1,2,3}/meta/.../swagger.json。
- 导入导出：ExportTypes = excel|csv|json|ics，异步任务 POST /api/v2/export/:viewId/:exportAs（带 filenameTimeZone、sortArrJson、filterArrJson）；导入 data-import / at-import（Airtable 迁移）/ export-import（duplicate、migrate、public-shared-base-export）。
- 附件：FileReference{storage,file_url,file_size,fk_user_id,fk_model_id,fk_column_id,fk_row_id,fk_doc_id,fk_comment_id,fk_revision_id,is_external,deleted,soft_deleted}；存储插件 13 种（s3/minio/gcs/azureBlob/r2/spaces/backblaze/scaleway/upcloud/vultr/linode/ovhCloud/GenericS3）；job: thumbnail-generator / attachment-clean-up / attachment-url-upload。
- 多数据源：Source{type,is_meta,is_local,config,inflection_column/table,order} 挂在 base 下；一个 base 多个 source；关系列支持跨 base（fk_related_base_id/fk_related_source_id）；SyncSource + nc_sync 做外部库元数据同步。
- 仪表盘：DashboardType + WidgetTypes = chart|metric|gauge|text|table|iframe|pivot；ChartTypes = bar|line|pie|donut|scatter|treemap；widget dataSource: view|model|filter；CE 侧 Dashboard.ts/Widget.ts 是桩。
- 回收站：Model.trash_disabled / trash_retention_days、nc_trash 表、审计 DATA_SOFT_DELETE/DATA_RESTORE/DATA_PERMANENT_DELETE；CE 的 isTrashEnabled 恒 false。
- 快照：Base.is_snapshot + lib/snapshotSchedule.ts（daily|weekly|monthly|cron）。

## 6. 后端 API 形状

| 版本 | 路由 | 职责 |
|---|---|---|
| v1 | /api/v1/db/meta/*（121 路由） | 全部元数据 CRUD |
| | /api/v1/db/data/:orgs/:baseName/:tableName[/views/:viewName] | 面向表名/视图名的数据 API |
| | /api/v1/db/public/shared-view/:uuid/* , /api/v1/db/storage/* | 匿名共享视图、附件 |
| v2 | /api/v2/meta/*（133 路由，与 v1 双挂） | 改名升级版，新增 bases/:id/{shared,info,has-empty-or-null-filters}、extensions、integrations、invite-links |
| | /api/v2/tables/:modelId/records[/:rowId][/links/:columnId/...] | 纯表级 REST，不带视图上下文；含 count/aggregate/bulk |
| | /api/v2/internal/:workspaceId/:baseId | **批量操作网关**：一次 POST 打包多个 op（operationScopes 逐 op 声明作用域），UI 打开一张表靠它一次拿全视图配置/列/筛选/排序/行色 |
| v3 | /api/v3/meta/bases/:baseId/{tables,...} 与 /api/v3/data/:baseName/:modelId/* | 精简、以 baseId 为根 |

**meta / data 分离要点**：过滤/排序/视图列等"视图态"全在 meta 侧（Filter/Sort/ViewColumn 表，绑 fk_view_id）；data 侧读记录以 viewId 为入口，按该视图的 filter/sort/可见字段拼 SQL。查询参数：opt=false、getHiddenColumns、includeSortAndFilterColumns、include_row_color、include_button_filter_columns、nested、shuffle。

## 7. 存储模型（最重要的架构事实）

NocoDB 是**物理真表**模式：每个用户创建的"数据表"在目标数据库里对应一张**真实表**，字段 = 真实列，系统列 nc_order 等。类型映射由 db/sql-client/lib/{pg,mysql,sqlite} 的 typeCast/generatedColumn/numericShape 处理。
→ 优点：可被 BI/SQL 直查、可接已有库、百万行性能好、事务强。
→ 缺点：DDL 迁移重、字段类型受 DB 限制、多租户隔离难、协同/版本几乎无法做（无事件流）。

## 8. 空桩清单（判断"产品已实现"时的陷阱）

ListView / GanttView / TimelineView / Dashboard / Widget / Interface 是空实现；Permission.list/isAllowed 是 placeholder；PolicyList.vue、RecordTrash.vue 为隐藏组件；useUndoRedo 空实现；isTrashEnabled 恒 false。→ **读到的 schema 是真的，但功能未必在 CE 生效**。

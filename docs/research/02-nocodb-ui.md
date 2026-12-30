# 参考实现调研：NocoDB 前端（nc-gui 界面结构与交互）

> 源码：nocodb/packages/nc-gui （Nuxt 3 + Vue 3 + ant-design-vue + UnoCSS）
> 规模：components 1037 个 .vue（smartsheet 286 / nc 112 / cell 106 / dashboard 84 / dlg 66）、pages 117、composables 208、lang 41 个 json（en.json 10432 条）。

## 1. 路由与三级骨架

| 文件 | 职责 |
|---|---|
| pages/index.vue(183) | 布局分派：onboarding→empty；isSharedView→shared-view；工作区首页→dashboard；否则 DashboardSidebar |
| pages/index/[typeOrId]/[baseId]/index.vue(162) | loadProject() + provide(ProjectInj)；**base 设置是 ?settings={slug} 的覆盖层** → LazyProjectSettingsShell |
| …/index/index/index.vue(195) | base 概览；空表显示 Overview 否则 openTable(activeTables[0])；支持拖文件快速导入 |
| …/index/index/[viewId]/[[viewTitle]].vue(34) | watch viewId → getMeta() → TabsSmartsheet |

三级结构落点：
1. 最外层竖条 components/dashboard/MiniSidebarV2/（54px，--mini-sidebar-width: 3.375rem）
2. 左二级栏 Dashboard/Sidebar.vue → TreeView：TreeView/Table/List.vue(300，按 source 分节) + TreeView/Views/List.vue(555) + 底部 user/version
3. 主内容 components/tabs/Smartsheet.vue(518) = SmartsheetTopbar(191) + SmartsheetToolbar(321) + Splitpanes(左=视图主体，右=ExpandedFormPanel/ActionsPane/ExtensionsPane) + SmartsheetDetails

**核心复用模式：Shell 五件套** components/shell/（Rail / Header / SaveBar / Actions / Close）+ useShell()。
契约 = ShellRail(左导航，ShellRailGroup{label,items,collapsible,divider}，带搜索、折叠记忆) + ShellHeader(标题/描述/Docs/右侧按钮) + 正文 + ShellSaveBar(仅当脏数据时出现)。
**路由驱动**：rail 只改 ?settings= 或 openedViewsTab，底层视图保持挂载，关闭不刷新。
→ 被 3 处复用：project/SettingsShell.vue(516)、workspace/SettingsShell.vue、smartsheet/Details.vue。**抄它等于一次拿到 8 个二级界面的骨架**。

## 2. 网格视图

总调度 components/smartsheet/grid/index.vue(1118) 三选一（:937/:959）：
- 非分组且未开无限滚动 → grid/Table.vue(3264，分页 DOM 表)
- 无限滚动 + canvas → grid/canvas/index.vue(≈4900，主力)
- 其余 → grid/InfiniteTable.vue(3905，DOM 虚拟滚动)
- 分组 → grid/GroupBy.vue(612)

canvas 渲染器结构：wrapperRef → textarea.nc-grid-ime-proxy（隐藏输入代理，处理中文 IME）→ Scroller → sticky 内层 → Teleport 的 Tooltip/字段描述浮层/评论锚点 → NcDropdown(trigger=contextmenu) 包 canvas.nc-grid-canvas，overlay 是右键菜单 canvas/context/Cell.vue(≈1150)。
**canvas 只画像素；可编辑 DOM 永远只有一个**：v-if="editEnabled.row" 的绝对定位 .nc-canvas-table-editable-cell-wrapper 内放一个 SmartsheetCell。

| 交互 | 行为 | 位置 |
|---|---|---|
| 进入编辑 | canvas 单击=只选中，event.detail===2 才 makeCellEditable；例外：SingleSelect/MultiSelect/User/Checkbox/Rating 单击即进；LongText/Links 单击正文也进；DOM 表 @dblclick；移动端单击直接开展开表单 | canvas/cells/index.ts:527、cells/SingleSelect.ts:89 |
| 键盘 | Enter 进/退编辑并下移；方向键移格；Shift+方向扩选；Cmd+方向跳极值；Tab 末格→addEmptyRow()；Space 开记录展开；Esc 撤回(revertEdit 写回 originalValue)；Delete 清空；Alt+M 单元格评论；Alt+←/→ 上下一条；Cmd+C；**打印字符直接进入编辑**(e.key.length===1) | canvas/composables/useKeyboardNavigation.ts(530+) |
| 列宽 | 命中列右边界拖拽 → onResize；mouseup 落库；AUTO_FIT_MAX_WIDTH=500 | useColumnResize.ts |
| 列固定 | 拖冻结分隔线，按 frozen_column_count 吸附 freezeSnapPoints | useFreezeDivider.ts |
| 列重排 | 拖列头；拖到"显示值槽"弹改主字段框 | useColumnReorder.ts |
| 行高 | view.row_height 0..3 → 1/2/4/6 行 | toolbar/RowHeight.vue(184) |
| 分组折叠 | 组头 click toggleExpand，右键 GroupHeaderMenu | canvas/index.vue |
| 汇总行 | 列头右键 → Aggregation.vue → getAggregations(columnObj) | canvas/context/Aggregation.vue |
| 批量选择 | MAX_SELECTED_ROWS=100，行首 checkbox + Shift 扩选 | useMouseSelection.ts |
| 无限滚动 | CHUNK_SIZE=50；MAX_ROW_POSITION_LOOKUP_ROWS=200_000 | constants.ts |
| 新增行 | 底部 nc-grid-add-new-row，新增后自动 expandForm(newRow,...,true) | canvas/index.vue:3416 |
| 右键菜单 | Copy ID / Insert row above|below / Duplicate / Paste / Clear cell(s) / Comment on cell(Alt+M) / Ask AI / Delete Row(s) / Bulk update（每项用 PermissionsTooltip 包） | canvas/context/Cell.vue |

**可直接照抄的栅格尺寸常量**（canvas/utils/constants.ts）：
COLUMN_HEADER_HEIGHT_IN_PX=32、ROW_META_COLUMN_WIDTH=80、GROUP_HEADER_HEIGHT=48、AGGREGATION_HEIGHT=36、CHUNK_SIZE=50、GROUP_CHUNK_SIZE=100、EDIT_INTERACTABLE=[SingleSelect,MultiSelect,User,Links]、FROZEN_AREA_MAX_WIDTH_RATIO=3/4。

## 3. 单元格编辑器

三层壳：
1. smartsheet/Cell.vue(476) 可编辑外壳，provide 6 个 inject key（ColumnInj/EditModeInj/ActiveCellInj/ReadonlyInj/IsAllowedInj/FormFieldAutocompleteInj）。保存策略：isAutoSaved → 500ms debounce(maxWait 2000)；RLS 开启改 blur 存；PK/unique 列 500ms 轮询。
2. CellShell.vue(79) 纯样式壳（div.nc-cell）。
3. CellDisplay.vue(214) 只读展示（卡片/看板/画册用），localStorage['nc-cell-display']='legacy' 可整站退回旧渲染。

类型分发：utils/cellRenderUtils.ts getCellRenderType() 返回 25 种 CellRenderType + 14 种 VirtualCellRenderType。
组件：components/cell/ 106 个，绝大多数是 **index.vue + Editor.vue + Readonly.vue 三件套**；components/virtual-cell/ 23 个（Links.vue 305 行最重，simple/classic 两形态）。

内联 vs 展开：
- 长文本 cell/TextArea.vue(1223)：内联 textarea + hover 出 AI/展开两个按钮；展开用 a-modal（mask 不可关、标题栏可拖动、尺寸存 localStorage['nc-long-text-expanded-modal-size']）；Shift+Space 也能展开。
- 附件 cell/attachment/index.vue(732)：栅格内渲染 maxVisibleCards 张缩略卡（useSortable 拖动排序），点空位开 Modal + UploadProviders/{Local,Camera,Url}；展开表单内切成纵向 AttachFile 列表。
- 关联记录 virtual-cell/Links.vue：内联只显示 chips，点击开 LinkRecordDropdown（搜索/跳转/新建关联记录）。

## 4. 视图配置 UI

工具栏 components/smartsheet/toolbar/（39 项），从左到右：
FieldsMenu → ColumnFilterMenu → GroupByMenu → SortListMenu → RowColorFilterDropdown → BulkAction → RowHeight → Export → OpenedViewAction → PinnedFilters → SearchData → TableTools → FullScreen。
宽度 <768 或存在 pinned filter 时切 isToolbarIconMode（只留图标）。

- FieldsMenu.vue(1162)：NcDropDrawer + 320px overlay = 可选 cover-image + 图片适配下拉 + 搜索 + "全部显示"开关 + Draggable 字段行（拖动柄/类型图标/名/AddLookupsDropdown 二级/calendar·timeline·gantt 的 bold·italic·underline/隐藏计数 badge）+ hide-all/show-all + 系统字段折叠。
- ColumnFilter.vue(2371)：最重；嵌套 and/or，MAX_NESTED_LEVEL=5；子件 Filter/{FilterGroup,FilterGroupRow,FilterRow,InputLite,DateRangeInput,TimezoneAbbreviation}.vue。
- GroupByMenu.vue(781)：可拖字段行 + 每行独立排序方向 + "添加子分组"(最多 5 层) + 隐藏空组。
- ViewActionMenu.vue(823)：Copy view ID → Rename/Description/Icon → Duplicate → Copy config from another view → Upload/Download CSV → Print → View mode(lock_type) → Reassign/Assign personal → Show/Hide field header → Delete。

视图侧边栏 Dashboard/TreeView/Views/{List.vue,Node.vue} + CreateViewBtn.vue(382)：新建菜单列 9 种视图；拖拽排序用 **Sortable.js**（animation:150、revertOnSpill、scrollSensitivity:50），onEnd 后重算 is_default_view + forceRerender() 清孤儿节点。

字段配置抽屉 smartsheet/column/EditOrAdd.vue(1914) 结构：
[字段类型选择器(搜索/图标/New-Deprecated 徽标)] [AI 建字段] / [Title] / [Description] / **[按 uidt 渲染的 *Options.vue（30+ 个）]** / [默认值] / [高级] / [sticky 保存取消]
宽 416px（Links 500 / Lookup 600），EditOrAddProvider 提供 shouldKeepModalOpen 防子弹窗误关父下拉。

## 5. 记录展开表单

components/smartsheet/expanded-form/ 38 个 vue。
- 容器 index.vue(1301)：isMobileMode ? Drawer : NcModal；宽 min(70vw,768px)（模板 min(65vw,700px)；开评论抽屉 min(80vw,1280px)），高 85vh；移动端 bottom-drawer + translateY>50 手势关闭。
- 头部分三段：左=上/下一条箭头(Alt+←/→)；中=table chip + 主字段值；右=Presence + **ViewModeSelector 三 tab(Fields/File/Discussion)** + Save(Alt+S) + MoreOptionsMenu + 关闭。
- 主体 presentors/Fields/index.vue(104)：Columns/ColumnList.vue + 右侧 .nc-comments-drawer（宽 useExpandedRecordSidebarWidth：MIN 240 / DEFAULT 280 / MAX 600，存 localStorage['nc-expanded-record-sidebar-width']，左缘可拖）。
- 字段行：flex-row（lt-lg 变 flex-col），左 13px 字段名+必填星+字段评论数，右挂单元格编辑器；底部可折叠 hidden fields。
- 侧栏 Sidebar/index.vue(282)：feed 下拉（Fields / Revision history / Comments and revisions + 评论筛选 all·record·onAttachments·withAttachments·mentions·unread + Show resolved）+ Comments.vue（线程树/@提及/ReactionPicker/TypingIndicator）+ Audits.vue（逐字段 diff）。
- 键盘：Alt+S 保存、Alt+N 新建下一条（脏检查）、Esc 关闭（DiscardChangesModal）。
- 状态：useExpandedFormStore.ts + useExpandedFormPanel.ts（**dock 式右面板** isOpen/activeRowId/activePath/rowNavigator{getRow,totalRows,findIndexByRowId}/panelWidth，移动端禁用）→ grid/ExpandedFormPanel.vue(1220)。

## 6. 其他界面

| 界面 | 位置 |
|---|---|
| 登录/注册 | pages/signin.vue(192) AuthShell + 第三方登录(OIDC，"上次使用"徽标)；signup/forgot-password/reset/invite |
| 工作区首页 | pages/index/[typeOrId]/index.vue + components/workspace/{View,HomePane,ViewTopbar,BaseList/*}；顶栏搜索框后缀 nc-kbd-chip 提示 Cmd+K |
| base 概览 | components/project/{View.vue(140),Overview.vue(207)}；拖文件即 DlgQuickImport |
| 表管理 | Dashboard/TreeView/Table/Node.vue 右键菜单（Copy ID/Rename/Duplicate/hideNewFieldsInAllViews/Description/Permissions/RLS/Date dependency/Delete）+ dlg/Table/{Create,Delete,Duplicate}.vue + dlg/{AirtableImport,NocoDbImport,QuickImport}.vue |
| 共享视图 | layouts/shared-view.vue(203，?disableTopbar=true + postMessage 同步 location)；pages/.../view/[viewId].vue 用 definePageMeta({public:true,requiresAuth:false,pageType:'shared-view'})；403 → AskPassword |
| 表单视图 | smartsheet/Form.vue(3008) 封面 + max-w-[max(33%,688px)]；form-builder/index.vue(916) 24 栅格 gridColumn: span N + 可折叠分组 |
| 仪表盘 | **CE 空壳**：store/dashboard.ts、store/widget.ts 返回 [] |
| 管理后台 | pages/admin/index.vue(336) 左 NcMenu（dashboard/workspaces/bases/users/abuse/auth/setup/integrations/settings/license） |
| 命令面板 | **app.vue 里 capture 阶段全局监听 Cmd+K/L/J**；components/cmd-k/index.vue(1174)+Shell(399)+command-score.ts；注册制 useCommandProvider(id,level,read)，11 个 use*Commands.ts |
| 分享 | dlg/share-and-collaborate/{View(760),SharePage(977),ShareBase,ChangeViewPassword,CustomUrl}.vue |

## 7. 样式与基础组件

- uno.config.ts(311)：presetWind3 + presetTypography + presetForms(strategy:class) + 5 个自写 preset + transformers[ncAmpersandGuard, ncApplyTransformer, transformerDirectives, transformerVariantGroup]。ncApplyTransformer 把 **5500 处 @apply 改写成 --at-apply** 再交 sass（WindiCSS→UnoCSS 迁移补丁）。
- 断点非标：sm480/md820/lg1024/xl1280/2xl1780/3xl1920/4xl2560/5xl3200，另有反向 xs:(max-width:480px)。
- 字号语义化 tiny 11/14、small 13/16、small1 13/18；fontWeight 有 Inter 专用偏移表(550→450,650→550)；boxShadow 语义化 default/hover/selected/error/focus。
- 颜色三层：assets/css/variables.css(1103) --color-* → 语义层 --nc-bg-*/--nc-content-*/--nc-border-*/--nc-fill-* → utils/colorsUtils.ts(1291) theme/themeV2/themeV3/themeV4 → uno theme.colors 展开成 bg-nc-*/text-nc-*。
- 布局变量 assets/style.scss(1652)：--mini-sidebar-width:3.375rem、--toolbar-height:2.75rem、--topbar-height:3rem、--footer-height:2.125rem、--sidebar-bottom-height:8.5rem、--new-header-height:3.5rem。
- **自建基础组件库 components/nc/：59 个顶层项 / 112 文件**：Button(394)/Select(169)/Dropdown(201)/Drawer(355)/DropDrawer(132)/Modal(240)/Popover(210)/Tooltip(374)/DatePicker(180)/Switch(237)/Table(551)/Tabs(73)/Menu/*/List/*(13 个 Selector)/Pagination(V2)/Segmented/Badge/Icon/EditableText/PageHeader…
  **粒度定性：几乎全是 ant-design-vue 的语义化再封装**（透传 props/slots + 统一 class + type: primary|secondary|text|danger + size: xxsmall…large）+ assets/css/ant-design-components/ant-*.scss 覆盖。**没有重写控件行为，只重写了一层皮。**

## 8. 国际化

lang/ 41 个 locale；en.json 11224 行 / 10432 叶子词条；20 个顶级命名空间：labels(3115)、general(403)、msg(328)、title(277)、activity(274)、tooltip(262)、upgrade(256)、placeholder(254)、objects(96)、roadmap(88)、datatype(52)、filterOperation(28)、trash(37)、aggregation(26)、payment、tour、connectAi、dashboards。
key 约定：域.驼峰短语（camelCase 不用 kebab）；成组出现 xxx / xxxSubtitle / xxxTooltip / xxxHelp；插值 {count} {field} {names}。例：objects.viewType.grid、msg.warning.hideRequiredField.hiddenBadge。
加载：plugins/a.i18n.ts createI18n + 动态 import；@intlify/unplugin-vue-i18n 预编译。

## 9. 最值得抄的 10 个模式

1. **shell/ 五件套 + useShell()** —— 字段管理/表权限/API 片段/Webhook/base 设置全塞进同一模态壳，路由驱动（改 query 不改路径），关掉回原视图不刷新。
2. **CellShell + Cell + CellDisplay 三层分离** —— 样式壳/可编辑壳/只读壳拆开，getCellRenderType 一张表分发。"同一份数据网格里可编辑、卡片里只读"免费拿到。
3. **useKeyboardNavigation.ts** —— 530 行把 Enter/Tab/Space/Esc/方向/Shift 扩选/Cmd 跳极值/打印字符直编辑/IME 代理全写一块，每个 cell 类型只实现 handleClick/handleKeyDown 两个钩子。
4. **constants.ts 栅格尺寸表** —— 32/48/36/50 一组数字直接是视觉规范。
5. **useColumnResize / useFreezeDivider / useColumnReorder 三件套** —— 列宽、冻结、拖拽各自独立 composable，互不纠缠。
6. **单 DOM 覆盖层编辑模式** —— canvas 画全部，只给当前编辑格挂一个绝对定位 div。
7. **FilterGroup/FilterRow 递归组件 + MAX_NESTED_LEVEL** —— 任何"高级筛选"都能套的范式。
8. **useCommandProvider 注册制命令面板** —— 面板本体不知道业务，加功能不用改面板。
9. **ColumnList 一字段一行 + 可折叠 hidden fields** + useExpandedRecordSidebarWidth 三档侧栏。
10. **nc/ ant 再封装策略 + ant-*.scss 覆盖** —— 不重写控件，只统一 type/size 语义并覆盖样式，成本收益比最高。

## 10. 抄起来代价最高的 5 处

1. **grid/canvas/index.vue ≈4900 行 + 12 个 composable**：虚拟滚动坐标、冻结偏移、分组嵌套 path[]、IME 代理、选区、复制粘贴、行重排。唯一"不建议自己写"的模块。
2. **ColumnFilter.vue 2371 行**：25 种字段 × 28 种操作符 × 时区/日期区间的笛卡尔积，还要和 URL、permissions、filterPerViewLimit 联动。
3. **EditOrAdd.vue 1914 行 + 30+ *Options.vue**：字段类型表单是"新类型加一个文件"的开放结构，抄结构容易、抄齐 30 种业务规则（Links/Rollup/Lookup 跨表校验）不可能。
4. **uno.config.ts + colorsUtils.ts(1291) + variables.css(1103) + 7 个 ant 覆盖 scss + ncApplyTransformer**：WindiCSS→UnoCSS 历史沉积，照抄会连历史债一起抄。
5. **i18n 10432 条 / 41 语言**：几十人月；只做中文应直接砍掉 useI18n 间接层。

工程判断：可抄资产是**"壳 + 分发 + composable"三层解耦**，不是那些 2000+ 行巨型 .vue。

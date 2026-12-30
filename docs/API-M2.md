# M2 接口合同 v1（2026-12-10）

前后端都以本文为准；**改合同先改本文**。范围 = 技术方案 §7 的「M2 能看」：
视图体系（网格 / 看板 / 画册 / 日历 / 甘特 / 表单的增删改与配置）、分组与汇总、表单公开面、仪表盘。

沿用 [API-M1.md](API-M1.md) 的部分不再重复：通用约定（§0）、Base / Table / Field / Record 的形状（§1）、
筛选与排序的形状和算子白名单（§3）、给前端的约定（§4）。本文只写 M2 新增或改动的内容。

## 0. M2 新增的错误码

| code | HTTP | 场景 |
|---|---|---|
| LAST_VIEW | 409 | 删除一张表的最后一个视图（每张表至少保留一个视图） |
| FORM_CLOSED | 403 | 表单已关闭（`closed` 为真）或已过截止时间（`expiresAt`） |
| RESOURCE_NOT_FOUND | 404 | 分享 token 不存在或已撤销 |
| VALIDATION_FAILED | 400 | 视图配置 / 组件数据源不合法，`details.field` 形如 `config.groupFieldId`、`source.tableId` |
| VIEW_LOCKED | 409 | 视图已锁定：改配置 / 改名 / 删除 / 移动 / 改分享 / 公开链接要先由管理员解锁（V4，§2.1.2） |
| VERSION_CONFLICT | 412 | `PATCH /views` 带的 `configVersion` 与库里不一致：配置已被别人改过或锁定，刷新后重试（V4，§2.1.2） |
| VIEW_SHARES_ACTIVE | 409 | 收紧视图可见角色前需确认撤销现有表单分享和公开链接（A3，§2.1.3） |

## 1. 视图（View）

M1 每张表只有一个网格视图。M2 起一张表可以有多个视图，**类型在建视图时定下、之后不能改**；
视图不是数据，删视图不删记录。

```json
{ "id": "…", "tableId": "…", "type": "kanban", "name": "按状态", "position": 2048,
  "config": { "…见下…" }, "lock": { "mode": "collaborative" }, "configVersion": 1,
  "visibleRoles": null,
  "createdAt": "…", "updatedAt": "…" }
```

`visibleRoles` 是 A3 的顶层键：`null` 表示沿用表权限；数组限制为列出的有效角色。未设置限制的旧视图可省略该键。

### 1.1 六种视图与各自的配置键

`config` 是一个对象，键的含义按视图类型区分。**PATCH 是顶层键的部分合并**：只替换请求里出现的键；
嵌套对象（目前只有 `form`）整体替换。

| 键 | 用于 | 取值 |
|---|---|---|
| `filter` / `sort` | 全部 | 同 M1：`null` / `[]` 表示没有 |
| `fieldOrder` / `hiddenFieldIds` / `columnWidth` | 网格 | 同 M1 |
| `rowHeight` | 网格 | 行高 px：`36`（默认）/ `56` / `88` |
| `groupFieldId` | 网格、看板 | 分组字段。网格 = 行分组；看板 = 分列。`null` = 不分组 |
| `summaries` | 网格 | 列底汇总 `{ "<fieldId>": "fn" }`，fn 见 §2.2 |
| `cardFieldIds` | 看板 | 卡片上显示的字段（主字段永远显示，不必列；最多 10 个）。缺省时只显示主字段 |
| `coverFieldId` | 画册 | 封面附件字段；`null` / 缺省时卡片展示主字段。字段必须是本表 `attachment` |
| `cardFieldIds` | 画册 | 卡片上显示的附加字段（主字段始终显示，不必列；最多 10 个） |
| `stackFieldId` + `stackFn` | 看板 | 列底汇总的字段与函数（两个都传才生效） |
| `hideEmptyStacks` | 看板 | 是否收起空列，默认 `false` |
| `startFieldId` / `endFieldId` | 日历、甘特 | **共用同一套「日期区间」**：开始字段必填，结束字段可空（空 = 单日） |
| `displayFieldId` | 日历、甘特 | 事件标题取哪个字段；`null` = 主字段 |
| `titleFieldIds` / `titleSeparator` | 日历、甘特 | 按顺序组合最多 10 个字段。未配置或为空时使用 `displayFieldId`，分隔符默认 ` · `，最多 20 字 |
| `dailySummaries` | 日历 | 每日统计，最多 5 项。示例 `[{"fn":"count"},{"fn":"sum","fieldId":"…"}]`，支持 `count`、`sum`、`avg` |
| `includeWeekends` | 甘特 | 是否画周末列，默认 `true` |
| `predecessorFieldId` | 甘特 | 前置字段：同表、多条、单向的 link，值是前置记录 id 数组，用来画依赖线并提示冲突；`null` = 不画。规则见 [M7 §1.7](API-M7.md#17-甘特依赖字段与边属性v2已落地) |
| `form` | 表单 | 见 §1.3 |

**各类型对字段类型的硬性要求**（不满足 → 400 `VALIDATION_FAILED`）：

| 视图 | 键 | 允许的字段类型 |
|---|---|---|
| 网格 | `groupFieldId` | 任意 |
| 看板 | `groupFieldId`（必填） | `singleSelect` / `multiSelect` / `checkbox` |
| 日历、甘特 | `startFieldId`（必填）、`endFieldId` | `date` / `dateTime` / `createdAt` / `updatedAt` |
| 日历、甘特 | `displayFieldId` | 任意 |
| 日历、甘特 | `titleFieldIds` | 本表字段，按数组顺序展示 |
| 甘特 | `predecessorFieldId` | 本表的 `link` 字段，且 `multiple: true`、`bidirectional: false`、未失效；设为前置时既有边不能成环（自环或循环 → 400 `DEPENDENCY_CYCLE`） |
| 日历 | `dailySummaries[].fieldId` | `sum` / `avg` 需要数值字段，也支持数值公式、汇总和条件汇总。`count` 统计记录数，无需字段 |
| 表单 | `form.fields[].fieldId` | 可写类型；附件、自动编号、创建/更新时间、按钮和汇总派生字段不能放进表单。关联字段可以填写 |

### 1.2 默认配置

建视图时没传的键由服务端补默认值，并把补全后的 `config` 原样返回：

- 网格：全部字段可见、按字段顺序；`rowHeight: 36`。
- 看板：`groupFieldId` = 表里第一个单选字段；没有可选分组字段 → 400。
- 画册：`coverFieldId` = 表里第一个附件字段；没有附件字段时为 `null`，仍可按主字段显示卡片；`cardFieldIds` 默认为 `[]`。
- 日历 / 甘特：`startFieldId` = 表里第一个日期类字段；没有 → 400。`endFieldId` / `displayFieldId` 为 `null`。
- 甘特的 `predecessorFieldId` 默认 `null`（不画依赖线）；字段被删、失效或改成不合规时自动置回 `null`。
- 表单：`fields` = 全部表单可写字段（按字段顺序；包括关联字段，不包括附件和只读字段），`title` = 视图名。

### 1.3 表单配置 `form`

```json
{
  "title": "报修登记",
  "description": "填完点提交，我们会尽快处理",
  "fields": [ { "fieldId": "…", "label": "报修内容", "help": "写清楚位置和现象", "required": true } ],
  "successMessage": "已收到，谢谢！",
  "submitAnother": true,
  "closed": false,
  "expiresAt": null
}
```

- `fields` 的顺序就是填写顺序；`label` / `help` 为 `null` 时用字段自己的名字和描述。
- `required` 是对字段必填性的**覆盖**，只能收紧不能放宽：字段本身必填的，表单里必然必填。
- `expiresAt` 是 RFC3339 时刻或 `null`；过期后停止提交，`closed` 仍表示手动停收，方便界面显示具体原因。

### 1.4 字段被删除时

删字段时服务端顺手清理这张表所有视图里的引用：从 `fieldOrder` / `hiddenFieldIds` / `columnWidth` /
`summaries` / `cardFieldIds` / `titleFieldIds` / `dailySummaries` / `form.fields` 里移除；`groupFieldId` / `stackFieldId` / `startFieldId` /
`endFieldId` / `displayFieldId` / `predecessorFieldId` 置 `null`（前置字段被摘掉时它的边属性一并清掉）；筛选和排序里引用它的规则一并移除。

## 2. 端点

### 2.1 视图增删改

| 方法与路径 | 请求体 | 响应 |
|---|---|---|
| POST `/tables/:tableId/views` | `{"type","name","config"?}` | 201 View（排在最后） |
| GET `/views/:viewId` | — | View |
| PATCH `/views/:viewId` | `{"name"?,"config"?,"configVersion"?}` | View；已锁定 → 409 `VIEW_LOCKED`，`configVersion` 过期 → 412 `VERSION_CONFLICT`（§2.1.2） |
| DELETE `/views/:viewId` | — | 204；最后一个视图 → 409 `LAST_VIEW`；已锁定 → 409 `VIEW_LOCKED` |
| PUT `/tables/:tableId/views/order` | `{"viewIds":["…"]}` | `{"items":[View…]}`（新顺序）；锁定视图的位置变了 → 409 `VIEW_LOCKED` |
| PUT `/views/:viewId/lock` | `{"mode":"collaborative"|"locked"}` | `{"lock":{…},"canConfigure":bool}`（管理员会话，§2.1.2） |

`name` 1–100 字，同一表内可以重名（靠类型图标区分）。`viewIds` 必须恰好是这张表全部未删视图，否则 400。

#### 2.1.1 视图复制（V3）

同表复制一个视图：从该类型的默认配置起步，只按白名单复制勾选的维度，新视图排在表末（`position` = 当前最大 + 步长），是独立视图——改副本不影响源。不复制记录与历史、`shareToken`（S1 公开链接）、表单的 `logoAssetId` / `bannerAssetId` / `redirectUrl` / `receiptEmailFieldId` / `notifyMemberIds`（X2 投递）。

```
POST /api/v1/views/{viewId}/duplicate   { "name": "报名 副本", "parts": ["filter", "columnWidth"] }   → 201 View
```

- 权限：先检查源视图可见性；不存在、已删或调用方不可见 → 404 `RESOURCE_NOT_FOUND`。可见但无配置权限 → 403 `FORBIDDEN`。允许从锁定源复制（副本是不带锁的快照）；副本的 `visibleRoles` 原样继承源，不得扩大。
- `name` 必填、1–100 字（去首尾空白），缺或为空 → 400 `VALIDATION_FAILED`（field `name`）；同一表内可以重名。`parts` 可省略（= 只有类型，其余全回默认）；重复项去重保序；未知值、不适用当前类型的维度、非数组 → 400 `VALIDATION_FAILED`（field `parts`，不适用时消息「{类型}视图没有「{维度}」可复制」）。请求体里出现其它键 → 400。
- 维度与适用类型（「类型专属设置」只对非网格视图开放）：

| `parts` | 名称 | 网格 | 看板 | 画册 | 日历 | 甘特 | 表单 | 复制的键 |
|---|---|---|---|---|---|---|---|---|
| `fieldVisibility` | 字段显隐 | ✓ | | | | | | `hiddenFieldIds` |
| `fieldOrder` | 字段顺序 | ✓ | | | | | | `fieldOrder` |
| `columnWidth` | 列宽 | ✓ | | | | | | `columnWidth` |
| `rowHeight` | 行高 | ✓ | | | | | | `rowHeight` |
| `filter` | 筛选 | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | `filter` |
| `grouping` | 分组 | ✓ | ✓ | | | | | 网格 `groupFieldId` + `stackFieldId` / `stackFn` / `hideEmptyStacks`；看板同四键成套 |
| `sort` | 排序 | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | `sort` |
| `summaries` | 汇总 | ✓ | | | ✓ | | | 网格 `summaries`；日历 `dailySummaries` |
| `typeSpecific` | 类型专属设置 | | ✓ | ✓ | ✓ | ✓ | ✓ | 看板 `cardFieldIds`；画册 `coverFieldId` / `cardFieldIds`；日历 / 甘特 `startFieldId` / `endFieldId` / `displayFieldId` / `titleFieldIds` / `titleSeparator`（甘特另含 `includeWeekends` / `predecessorFieldId`）；表单 `form` 的 `title` / `description` / `fields` / `successMessage` / `submitAnother` / `closed` / `expiresAt` |

- 失效字段：筛选与排序里已删字段的规则摘掉（空组一并摘掉）；分组字段已删 → 整组不复制（回默认分组，`stack` 对清空）；日期起止字段已删 → 回默认起止；其余交给 normalize + validate。甘特复制前置字段时同样扫既有边，成环 → 400 `DEPENDENCY_CYCLE`。
- 审计 `targetType=view, action=create`，`after` 多带 `copiedFrom`（源 id）与 `parts`。mock（`web/mock/handlers-views.ts`）同一口径。

锁定源可以复制，副本是 `collaborative`、`configVersion` 1 的快照，不带锁。默认名「xxx 副本」由前端给出，服务端不自动补名。

#### 2.1.2 视图锁定 / 保护配置（V4）

锁定保护的是视图配置，不是数据：锁定后谁都改不了配置 / 改名 / 删除 / 移动 / 分享（管理员也一样，先解锁再改），记录的增删改、看板拖动、按钮、统计与导出不受影响。设计见 [07 #v4](实施方案/07-视图配置与可见性.md#v4)。

```
PUT /api/v1/views/{viewId}/lock   { "mode": "locked" }
  → { "lock": { "mode": "locked", "lockedBy": "…", "lockedAt": "…" }, "canConfigure": false }
```

- View 多两个顶层键：`lock`（`{ "mode": "collaborative" | "locked", "lockedBy"?, "lockedAt"? }`，协作中没有后两个键）与 `configVersion`（整数，建视图时为 1；PATCH 配置、锁变化、系统清理字段各 +1）。迁移 `0041` 给 `mt_meta.view_def` 增 `lock_mode` / `locked_by` / `locked_at` / `config_version`，存量视图默认 `collaborative`、版本 1。`lock` 不是 `ViewConfig` 的键，复制视图（§2.1.1）不复制它。
- `PUT /views/{id}/lock` 只认管理员会话（owner / admin；编辑器、viewer 403，API 令牌不行）。`mode` 只能是 `collaborative` 或 `locked`，其它 → 400 `VALIDATION_FAILED`；视图不存在 → 404。幂等：锁没变就不写库、不动 `configVersion`；变了 → `configVersion` +1，审计 `update view`（before / after 各带 `{ "lock": … }`），并广播 `meta_changed(view, update)`，开着这张表的页面据此重取视图拿到新的 `configVersion`。`canConfigure` = 当前没锁（能不能改配置仍取决于角色）。
- 锁定后的操作矩阵（锁检查先于版本检查，都在同一事务里锁行）：

| 操作 | 锁定后 |
|---|---|
| `PATCH /views/{id}` 改 `config` 或 `name` | 409 `VIEW_LOCKED`「视图「x」已锁定，请先解锁再修改」（管理员同样） |
| `DELETE /views/{id}` | 409 `VIEW_LOCKED` |
| `PUT /tables/{id}/views/order` | 锁定视图在新顺序里的下标必须与现在相同，否则 409；其它视图照常排 |
| 表单公开面 `POST /views/{id}/share`、`POST …/share/rotate`、`DELETE …/share` | 409 `VIEW_LOCKED` |
| 公开链接 `POST /views/{id}/public-links`、`POST /public-links/{id}/rotate`、`DELETE /public-links/{id}` | 409 `VIEW_LOCKED`；视图已删（在回收站）时不拦，链接照常可撤销 / 轮换（S1） |
| `POST /views/{id}/duplicate` | 允许：副本是不带锁的快照（`collaborative`、`configVersion` 1） |
| 记录增删改、看板拖动、按钮、统计 / 导出 / 事件 | 不受影响（仍按 A1 验权） |
| 删字段引起的视图清理、甘特前置字段降级 | 允许：锁定视图照常摘掉失效字段，`configVersion` +1，审计带 `reason: "field_deleted"` |
| 回收站恢复视图 | 保持原锁与版本 |

- 配置版本：`PATCH /views/{id}` 可带 `configVersion`（页面加载视图时拿到的值），与库里不一致 → 412 `VERSION_CONFLICT`「视图「x」的配置已被别人修改，请刷新后重试」，什么都不改；不带则不比对（旧客户端、脚本仍可用）。保存成功 → `configVersion` +1。页面在锁定期间的临时筛选 / 列宽 / 行高只进页面状态、不发请求，解锁或版本变化后回到服务端配置。
- mock（`web/mock/handlers-views.ts` 的 PATCH / DELETE / order / share / lock 与 `web/mock/handlers-shares.ts` 的公开链接）同一口径。

**实施偏差**　① 设计稿写「locked 状态阻止普通编辑者保存配置、改名、删除、移动受保护视图及更改分享设置」：实现为对所有人（含管理员）生效，管理员也是先解锁再改——锁的含义唯一（配置冻结），不会因角色不同而悄悄放行；删字段的系统清理放行并审计。② 设计稿没有说配置版本怎么传：定为 `PATCH` 可选的 `configVersion`，不带不比对。③ 设计稿写「表单编辑器、列宽和行高等自动保存入口也要切断写请求」：锁定期间所有配置类改动都只进页面状态（按 `configVersion` 键），刷新后回服务端配置，与「临时筛选写到页面状态」同一机制。

#### 2.1.3 视图可见角色（A3）

`visibleRoles` 控制视图是否可发现和使用。它与表权限、A1 行列权限和 V4 配置锁分开判定：能看到视图仍需通过表级及行列数据权限。角色按请求的有效角色精确匹配；admin / owner 会话保留恢复入口，个人令牌仍按令牌的有效角色（最高 editor）判定。

| 方法与路径 | 请求体 | 响应 |
|---|---|---|
| GET `/views/:viewId/visibility` | — | `{"visibleRoles": null | Role[]}` |
| PUT `/views/:viewId/visibility` | `{"visibleRoles": null | Role[], "revokePublic"?: boolean}` | View；若要收紧且仍有公开分享，未确认时 409 `VIEW_SHARES_ACTIVE` |

- 管理接口只接受 admin / owner 会话。`visibleRoles` 必须出现：`null` 清除限制；数组去重后保存，`[]` 表示普通角色都不可见，仅管理员 / 所有者可找回。读取列表、视图详情、记录搜索、统计、看板、事件、依赖、复制、导出任务与文件都在服务端检查；无权访问统一返回 404。表级导航会去掉无可见视图的入口；没有可见视图时页面显示空态。
- 有限制时阻止新建表单公开分享和 S1 公开链接。收紧限制前若表单 token 或活动公开链接仍有效，第一次 PUT 返回 409 `VIEW_SHARES_ACTIVE`，details 为 `formShare` 和 `publicLinkCount`。用户确认后重试传 `revokePublic: true`，同事务撤销旧 token 与活动公开链接，再更新 `visibleRoles`；放宽或清除限制不恢复已撤销链接。
- 视图复制保留原 `visibleRoles`；隐藏来源按 404 处理。重排请求只带调用方可见视图，服务端合并这些位置并保留隐藏视图，不返回隐藏项。
- 角色变更递增 `configVersion` 并广播 `meta_changed(view, update)`；正在查看的失权窗口重取后落到可见视图，若没有则显示无视图状态。mock（`web/mock/handlers-views.ts`、`handlers-shares.ts`、`handlers-jobs.ts`）同一口径。

### 2.2 分组与汇总：`POST /views/:viewId/stats`

列底汇总、分组标题、看板列底、仪表盘组件共用这一套。**M2 只支持一层分组**（数组长度 ≤ 1）。

请求体：

```json
{
  "groupBy": [ { "fieldId": "…", "granularity": "month" } ],
  "aggregates": [ { "fieldId": "…", "fn": "sum" } ],
  "filter": null,
  "timeZone": "Asia/Shanghai"
}
```

- `groupBy` 可省略或为 `[]`：不分组的总计，返回恰好一个组（`key` 为 `null`）。元素也可以直接写字段 id 字符串；数组多于一项 → 400（M2 只支持一层）。
- 记录查询的 `groupBy`（§2.3）另接受单个值（不套数组），两种形状等价。
- `granularity` 只对日期类字段有意义：`day`（默认）/ `week` / `month` / `quarter` / `year`；**周从周一开始**，季度键形如 `2026-Q1`，`dateTime` 按请求的时区划日界。
- `filter` 不传 → 用视图保存的；传 `null` → 明确不用（同 M1 查询）。
- `aggregates` 最多 20 项，结果按**下标**放进 `values`（键是下标的字符串）。

响应：

```json
{
  "groups": [
    { "key": "a1b2c3d4", "value": "a1b2c3d4", "label": "待办", "color": "green",
      "count": 12, "filter": { "fieldId": "…", "op": "eq", "value": "a1b2c3d4" },
      "values": { "0": 1200.5, "1": 12 } }
  ]
}
```

| 字段 | 含义 |
|---|---|
| `key` | 组的稳定标识（字符串），分组记录列表时用它对齐。空值组的 `key` 是 `null` |
| `value` | 组的原值：选项 id / `true`·`false` / 桶键（`2026-12`）/ 文本 / 数字；空值组为 `null` |
| `label` / `color` | 单选、多选：选项的名字和调色板键；复选框：`已勾选` / `未勾选`；其余与 `value` 相同（空值组为 `null`） |
| `count` | 组内记录数（多选按「含有该选项」计，一条记录可以同时出现在多组） |
| `filter` | **选中这一组记录的筛选规则**，下钻时直接拿去 AND 到查询上；空值组是 `is_empty`（复选框没有空值组） |
| `values` | 各汇总函数的结果：数字（JSON number）或 ISO 时间文本；该函数对空集无定义时为 `null` |

组的顺序：单选 / 多选按选项顺序，复选框先「已勾选」，日期桶与文本 / 数字按值升序；**空值组永远排最后**，且只在真有空值记录时出现（没有记录的选项会出现且 `count` 为 0）。
- 多选分组：一条记录在它选中的每个选项各出现一次；**没选任何值的记录落进空值组**，不会消失。

**汇总函数白名单**

| fn | 适用类型 | 含义 |
|---|---|---|
| `count` | 全部 | 非空值的个数 |
| `empty` | 全部 | 空值的个数 |
| `distinct` | 全部 | 去重后的非空值个数 |
| `sum` / `avg` / `min` / `max` | `number` / `autoNumber` | 数值汇总；`sum` 空集为 0，其余空集为 `null` |
| `median` / `std_dev` / `range` | `number` / `autoNumber`（结果类型为数字的公式、数值聚合的汇总 / 条件汇总同样开放） | 中位数 / **总体**标准差 / 极差（最大 − 最小），忽略 null；空集均为 `null`，单值的标准差与极差为 0；分组与总计都按明细重算，规则见 [M7 §2.4](API-M7.md#p4-agg-fns) |
| `checked` / `unchecked` | `checkbox` | 勾选 / 未勾选的个数 |
| `earliest` / `latest` | `date` / `dateTime` / `createdAt` / `updatedAt` | 最早 / 最晚，ISO 文本 |

### 2.3 分组的记录列表

M1 的记录查询（`POST` / `GET /views/:viewId/records…`）新增一个参数 `groupBy`。下面三种写法**完全等价**（前端统一发数组，手写与 cURL 时单值更省事）：

- 字段 id：`"groupBy": "a1b2c3d4-…"`
- §2.2 的对象：`"groupBy": { "fieldId": "a1b2c3d4-…", "granularity": "month" }`
- 只含一项的数组：`"groupBy": [ { "fieldId": "a1b2c3d4-…" } ]`；`"groupBy": []` 等于不分组

数组多于一项（M2 只支持一层分组）→ 400 `VALIDATION_FAILED`，不静默取第一项。

服务端把记录**按组排好再按排序规则排**，并在响应里多给一个与 `records` 等长、一一对应的 `recordGroups`。

```json
{ "records": [ "Record…" ], "recordGroups": [ "a1b2c3d4", "a1b2c3d4", "e5f6a7b8", null ],
  "page": { "limit": 50, "nextCursor": null, "total": 123 } }
```

- `recordGroups[i]` 是 `records[i]` 所在组的 `key`（§2.2）。前端遇到 key 变化就插一行组标题，标题里的计数与汇总取 `/stats` 的结果。
- 多选字段分组时，一条记录会**在每个含它的组里各出现一次**（所以 `total` 是记录数，列表长度可能大于它）。
- 游标绑定分组键、排序和生效时区。切换时区须从第一页开始，继续使用旧游标会返回 `CURSOR_STALE`。不传 `groupBy` 时没有 `recordGroups` 这个键。

另加一个不带视图默认值的入口（仪表盘下钻、记录选择器用）：`POST /tables/:tableId/records/search`，参数与响应同上。下钻时可在查询串中传 `widgetId`，服务端将以本表为数据源的已保存组件筛选与请求体的 `filter` 取交集。两者分别校验规则数和层数。传了 `widgetId` 时，可用 `filter` 传生效的全局条件，另用 `drill: { "conj": "and", "children": [分组规则…] }` 传点击位置的分组条件。按横轴、系列字段或透视行、列的顺序每维一条，双层环图内环只传横轴，不占用全局筛选额度。

### 2.3.1 相对天数筛选：未来 / 过去 N 天（Q1）

`filter` 里的 `is_within` 自第 5 批起另接受 `{"kind":"next_days","n":3}` / `{"kind":"past_days","n":3}`（未来 / 过去 N 个自然日，不含今天；`n` 为 1–1000 的整数）。取值、半开边界、日期列按日 / 时间戳列按 `timeZone` 的本地午夜、错误路径（`filter.is_within.value.kind` / `.value.n` / `.value`）与三处「是否含今天」对照见 [API-M1 第 5 批增补](API-M1.md#within-days)。

M2 里凡是带 `filter` 的端点都走同一套解析，同一条件命中的记录相同：§2.2 `stats`（`aggregates` 与 `groupBy` 都先过筛选）、§2.3 `records/search`（视图 / 表两个入口）、§2.4 看板、§2.5 日历 / 甘特 `events`、§2.7 仪表盘组件的 `source.filter` 与 `data`，以及导出（M5）、公开分享的行 / 列底统计（M11）和 MCP `query`。视图 `config.filter` 原样保存 `{kind,n}` 对象（不冻结成日期），每次读取按当时的 `timeZone` 与当前时间求区间；`timeZone` 缺省为系统设置的 `general.defaultTz`，浏览器应把自己的时区传进来。

### 2.4 看板：`POST /views/:viewId/kanban`

一次请求拿回全部列：列信息（含空列）+ 每列的第一页记录。

请求体：`{ "filter"?: 同上, "limit"?: 100, "timeZone"? }`，`limit` 是**每列**条数（默认 100，最大 500）。

响应：

```json
{
  "stacks": [
    { "key": "a1b2c3d4", "value": "a1b2c3d4", "label": "待办", "color": "green",
      "count": 12, "filter": { "fieldId": "…", "op": "eq", "value": "a1b2c3d4" }, "values": { "0": 1200 },
      "records": [ "Record…" ], "nextCursor": null }
  ]
}
```

- 列 = 视图 `groupFieldId` 的全部选项（**没记录的列也返回**，`count` 为 0）+ 末尾的空值列（`key: null`，与 §2.2 一样**只在真有空值记录时出现**）；复选框是「已勾选 / 未勾选」两列。`hideEmptyStacks` 控制客户端默认折叠空列，接口仍返回空列信息，用户可以单独展开并新增。
- `values` 只在视图配了 `stackFieldId` + `stackFn` 时有内容，否则为 `null`。
- 某列翻页仍请求 `POST /views/:viewId/kanban`，沿用原筛选和时区，增加 `"page": { "key": "a1b2c3d4", "cursor": "上一页的 nextCursor" }`。空值列的 `key` 为 `null`。仅返回对应列，分组条件由服务器添加，不占筛选规则数量和嵌套层数。
- 拖卡片换列 = `PATCH /records/:id?expectedVersion=` 把分组字段改成目标列的 `value`（多选是数组，自行增删一项）。

### 2.5 日历与甘特：`POST /views/:viewId/events`

两种视图共用同一套取数（说明书 §2.2 规则 8）。请求体：

```json
{ "from": "2026-12-01", "to": "2027-01-03", "filter": null, "limit": 1000, "timeZone": "Asia/Shanghai" }
```

- `from` / `to` 是闭区间 `[from, to]`，跨度最多 92 天（超出 → 400）。`limit` 默认 1000，最大 5000。
- `timeZone` 可选：`dateTime` 类字段按哪个时区划日界（落到哪一天），默认服务器的默认时区（系统设置 `general.defaultTz`，原 `MT_DEFAULT_TIME_ZONE`）。

响应：

```json
{
  "events": [
    { "recordId": "…", "version": 3, "start": "2026-12-10", "end": "2026-12-12", "allDay": true, "title": "交物业费" }
  ],
  "truncated": false
}
```

- 一条记录落进区间就返回：`start ≤ to` 且 `(end ?? start) ≥ from`。
- `start` / `end`：字段是 `date` 时是 `YYYY-MM-DD`，`allDay` 为 `true`；是 `dateTime` / `createdAt` / `updatedAt` 时是 RFC3339，`allDay` 为 `false`。
- `end` 在没配结束字段、或该记录结束日期为空时是 `null`（单日事件）。
- `title` 使用组合字段或 `displayFieldId`（没配就取主字段）的文本。关联字段的名称通过有权限的记录名称接口读取。
- `titleParts` 按顺序返回 `{fieldId, value}`，客户端可按字段类型展示。
- `dailySummaries` 按本地日期返回统计数组，例如 `{"2026-12-10":[2,30]}`。跨日记录计入覆盖的每一天，数值统计忽略空值。统计覆盖所有匹配记录，不受 `limit` 影响。
- `truncated` 为真表示区间内事件太多被截断，界面要提示「只显示前 N 条」。
- 拖拽改日期 = `PATCH /records/:id?expectedVersion=` 改开始 / 结束字段。
- 甘特视图配了 `predecessorFieldId` 时多出两个数组（没配则不出现这两个键）：`dependencies` 是两端都在本次窗口内的依赖线 `[{ fieldId, fromRecordId, toRecordId, kind: "FS"|"SS"|"FF"|"SF", lagDays, truncated }]`；`conflicts` 是违反关系的边 `[{ …同上, earliest, actual }]`（`earliest` = 前置锚点 + 缓冲，`actual` = 后继实际日期，均为 `YYYY-MM-DD`），**只提示不改期**。任一端对当前用户不可见（行级权限、字段隐藏）→ 整条不返回，名称和 id 都不出现；前置在窗口外但可见 → `truncated: "from"`，界面画到窗口边缘。缺日期的记录不参与冲突比较。规则与错误码见 [M7 §1.7](API-M7.md#17-甘特依赖字段与边属性v2已落地)。

<a id="251-甘特整表依赖与边属性v2"></a>

### 2.5.1 甘特整表依赖与边属性（V2）

甘特板按视图筛选一次渲染全部条形（不按 92 天窗口），依赖线改走整表端点，与条形同一集合：

```
POST /api/v1/views/{viewId}/dependencies        { "filter": null, "limit": 1000, "timeZone": "Asia/Shanghai" }   → { fieldId, dependencies, conflicts, truncated }
PUT  /api/v1/views/{viewId}/dependencies/{fromRecordId}/{toRecordId}   { "kind"?: "FS", "lagDays"?: 2 }   → 这条边
DELETE /api/v1/views/{viewId}/dependencies/{fromRecordId}/{toRecordId}   → 204（恢复默认 FS / 0）
```

- `filter` 缺省用视图自己的筛选，传了按请求的；叠加当前行列权限。`limit` 默认 1000、最大 5000，按开始日期排序取一页，超出 `truncated: true`。视图不是甘特 → 404 `RESOURCE_NOT_FOUND`。`fieldId` 是视图当前的前置字段；没配、或该字段对当前身份不可见时为 `null`（与 `GET /views` 同一口径，不泄漏隐藏字段的 id；只读字段仍返回 id），此时其余数组为空。
- `dependencies` / `conflicts` 形状同 §2.5。前置不在这一页（被筛掉、超上限）但可见 → `truncated: "from"`；不可见 → 不返回。
- 改边属性：`PUT` 部分合并（缺的键保留原值）；边不存在、方向反了、任一端不可见、前置字段对当前用户只读 → 404「这条前置关系不存在」；`kind` 非法或 `|lagDays| > 365` → 400 `VALIDATION_FAILED`（field `kind` / `lagDays`）。改前置本身仍走 `PATCH /records/:id`，成环 → 400 `DEPENDENCY_CYCLE`；成环消息里对当前身份不可见的记录以「（无权查看的记录）」占位、ID 不进 `details.records`。

**实施偏差**　设计稿写「滚动 / 缩放 / 虚拟行变化后重算可见线」：甘特目前列宽固定、没有缩放与虚拟行，连线画在随内容滚动的 SVG 层里，只有行集或列宽变化才重算，滚动不重算；验收里的「92 天窗口边缘」由整表端点替代（没有窗口，截断线只在前置被筛掉或超上限时出现）。设计稿写「跨窗口仅对授权节点给截断提示」→ 落地为 `truncated: "from"`（后继一定在页内，目前不会出现 `"to"`，类型保留）。设计稿写「按视图时区统一整日结束边界」→ 事件与依赖都按请求 `timeZone` 的日历日算，周末照常计入，不跳周末。

### 2.6 表单公开面

| 方法与路径 | 请求体 | 响应 |
|---|---|---|
| POST `/views/:viewId/share` | `{}`（仅表单视图） | 201 `{"token":"…"}`；重复调用返回同一个 token |
| POST `/views/:viewId/share/rotate` | — | 201 `{"token":"…"}`（旧 token 立即失效） |
| DELETE `/views/:viewId/share` | — | 204（撤销后链接 404） |
| GET `/public/forms/:token` | — | FormPublic（下），**不需要登录** |
| GET `/public/forms/:token/link-candidates?fieldId=&q=&limit=&cursor=` | — | 该表单已配置的关联字段候选，**不需要登录**；最多 50 条/页 |
| POST `/public/forms/:token/submit` | `{"data":{<fieldId>:值}}` | 201 `{"recordId":"…"}`，**不需要登录** |
| GET `/public/forms/:token/assets/:slot/:assetId` | — | 表单品牌图（X2，`slot` = `logo` \| `banner`），**不需要登录**；只认当前绑在这张表单上的那张，换图 / 撤销后 404 |

公开页的地址由前端拼：`/f/{token}`。`GET /views/:viewId` 对表单视图多返回一个 `shareToken`（没生成过或已收回时**没有这个键**）。

```json
{ "title": "报修登记", "description": "…",
  "fields": [ { "fieldId": "…", "name": "位置", "type": "singleSelect", "options": { }, "invalidated": false,
               "label": "报修位置", "help": null, "required": true } ],
  "successMessage": "已收到", "submitAnother": true, "closed": false, "expiresAt": null,
  "table": { "id": "…", "name": "报修" },
  "logoUrl": "/api/v1/public/forms/<token>/assets/logo/<assetId>", "bannerUrl": "/api/v1/public/forms/<token>/assets/banner/<assetId>",
  "redirectUrl": "/thanks", "receipt": true }
```

- 关闭或过期的表单：`GET` 照常返回；`closed` 表示手动停收，过期由 `expiresAt` 判断（界面分别显示停收 / 过期），`submit` → 403 `FORM_CLOSED`。
- `submit` 只写表单里列出的字段，其它键忽略；`data` 必须为对象，否则返回 400。缺省字段使用默认值，显式传入 null、空串、空白或空数组不会触发默认值。必填校验失败返回 422。
- `options` 原样带出（单选、多选的选项与颜色、数字精度），提交时值格式同 M1（选项类是选项 id）。
- 关联字段的候选端点只接受表单配置中出现的字段 id；填写者可以搜索并看到目标记录的主字段。表单编辑器会提示这项公开范围。
- 关联字段目标表已删除时，`invalidated` 为 `true`，字段显示为失效；候选查询不可用。
- X2 的 `logoUrl` / `bannerUrl` / `redirectUrl` / `receipt` 只在配了对应项时出现（见 §2.6.1）；没配任何新项的旧表单，响应里没有这些键。

#### 2.6.1 表单品牌 / 跳转 / 回执（X2）

管理面：`PATCH /views/:viewId` 的 `config.form` 整体替换，在原有键之外接受 5 个可选键，全部缺省为空（没配的旧表单，`GET /public/forms/:token` 与提交行为与以前完全一样）：

| 键 | 取值 | 校验（不满足 → 400 `VALIDATION_FAILED`，`details.field` 如下） |
|---|---|---|
| `logoAssetId` / `bannerAssetId` | 本表上传的文件 id | `config.form.logoAssetId` / `config.form.bannerAssetId`：文件必须存在、未删除、属于这张表（`POST /tables/:tableId/files`）、没有挂在任何记录上、PNG / JPEG / WebP / GIF、≤ 2 MB、边长 ≤ 4096 px、且没被另一张表单绑定。绑定后的文件不能再放进格子（记录写入 → 400 `FILE_IN_USE`）；表格的读取者都能通过 `GET /files/:id` 看到它 |
| `redirectUrl` | 站内路径或 https 绝对地址 | `config.form.redirectUrl`：以 `/` 开头且不以 `//` 开头；或 `https://host[:port]/…` 且 host 在系统设置 `general.formRedirectHosts`（环境变量 `MT_FORM_REDIRECT_HOSTS`，逗号分隔的裸域名，默认空 = 只允许站内；不匹配子域，大小写不敏感）。拒绝 `//host`、`http:`、`javascript:`、`data:`、`https:host`（无 `//`，浏览器解析器容忍、这里不容忍）、带用户名密码、含空白 / 控制字符 / 反斜杠、超过 2048 字符；保存时去掉首尾空白后入库（`"\thttps://… "` → `"https://…"`），中间的空白照拒 |
| `receiptEmailFieldId` | 表单里的一个字段 | `config.form.receiptEmailFieldId`：必须已放进 `fields`（隐藏的回执字段被拒），且是 `format=email` 的单行文本。字段被删除（或变成只读）时服务端自动解除回执（配置写回 `null`，不阻止变更）；表单编辑器把字段拿出表单时也会一并清掉回执，直接调接口把字段拿出却不解除 → 400 |
| `notifyMemberIds` | 成员 id 数组 | `config.form.notifyMemberIds`：最多 20 位、去重、必须是账号正常的空间成员；表单创建者总会收到，名单里重复出现也只发一条 |

匿名面只见到可展示的部分：`logoUrl` / `bannerUrl`（经本表单 token 的公开端点）、`redirectUrl`（host 不在允许名单时**不返回这个键**，配置仍保留）、`receipt: true`（配了才有）；回执字段 id、点名成员、`notifyMemberIds` 一律不出现在公开响应里。

- **品牌图端点**：`GET /public/forms/:token/assets/:slot/:assetId` 要 token 有效（表单存在且分享未收回）、`assetId` 等于该槽位当前绑定的文件、文件未删且仍绑在这张表单，否则 404 `RESOURCE_NOT_FOUND`。响应 `Content-Type` 为图片类型、`Content-Disposition: inline`、`X-Content-Type-Options: nosniff`、`Cache-Control: public, max-age=3600`（地址内容不可变：换图换地址，旧地址 404）。换图或清空时旧文件解除绑定，之后由孤儿附件清理回收；视图进回收站期间绑定保留（恢复后不用重传），视图被彻底删除时外键把绑定置空、图按孤儿回收。`max-age=3600` 意味着共享缓存最长 1 小时内可能仍回旧图——品牌图不敏感，接受；换图后的新地址不受影响；撤销分享（`DELETE /views/:viewId/share`）后表单与图片一起 404。端点不是通用读取器：记录附件、别的表的文件、别的表单的品牌图都取不到。
- **回执**：`submit` 成功写入记录后，若配了 `receiptEmailFieldId`，以 `(recordId, purpose)` 去重入队（一张表单每小时最多 30 封，超了不入队但提交照常 201）。worker 发送时按 `(table, record, field)` 回读记录里的邮箱（队列里不存地址），标题「表单「<标题>」提交成功」、正文为固定确认文案，不带任何访客填写的内容；表单已取消回执、记录或字段已删、记录里没有邮箱 → 永久失败（发送时不看 `closed` / `expiresAt`：提交那一刻有效的回执照发）；SMTP 未启用 → 永久失败；连接失败 / 4xx 临时错 → 指数退避重试最多 5 次。回执失败或入队失败都不影响提交返回 201。停收、过期、校验失败（400 / 422）没有回执。页面成功页在配了回执时提示「确认邮件会发送到您填写的邮箱」。
- **内部通知**：`form_submitted` 仍发给表单视图的创建者（没有就是 Base 的创建者），再加上 `notifyMemberIds`；同一个人 10 分钟内同一张表的 `form_submitted` 合并成一条（见 [API-M4](API-M4.md) §6.2），创建者同时在名单里只发一条。
- **成功页跳转**：前端只信站内路径或 `https://`，其余（`//host`、`javascript:` 等）当没有跳转；有跳转时显示目标域、5 秒倒计时与「取消跳转」，取消后按 `submitAnother` 决定能否再填一份；提交失败、已停收、已过期绝不跳转。搭建器输入跳转地址时先按同一套形状规则本地预检（合法才保存，不合法就地提示），域名是否在允许名单仍由服务端判。

实施偏差（相对设计稿 docs/实施方案/05 #x2）：首版不接受 SVG（脚本风险，按文件头识别类型），另外接受 GIF；「限制收件人数量」落实为每次提交只发给回执字段里的那一个地址 + 每表单每小时 30 封；允许名单放在系统设置与环境变量而不是逐表单配置；删除被引用的字段时选择「解除回执」而非「阻止变更」；绑定记在文件行（`form_view_id`）上，视图软删除后恢复仍能找回。

### 2.7 仪表盘
仪表盘是 Base 下与表平级的独立实体（说明书 §2.12），不是视图。

```
Dashboard: { id, baseId, name, position, createdAt, updatedAt }

Widget: { id, dashboardId, type, title, source: {…}, layout: { x, y, w, h }, createdAt, updatedAt }
```

| 方法与路径 | 请求体 | 响应 |
|---|---|---|
| GET `/bases/:baseId/dashboards` | — | `{"items":[Dashboard…]}`（按 position） |
| POST `/bases/:baseId/dashboards` | `{"name"}` | 201 Dashboard（排在最后） |
| GET `/dashboards/:id` | — | `{"dashboard":Dashboard,"widgets":[Widget…]}` |
| PATCH `/dashboards/:id` | `{"name"?}` | Dashboard |
| DELETE `/dashboards/:id` | — | 204（连同组件） |
| POST `/dashboards/:id/widgets` | `{"type","title"?,"source","layout"?}` | 201 Widget |
| PATCH `/widgets/:id` | `{"title"?,"source"?,"layout"?}`（`type` 不能改） | Widget |
| DELETE `/widgets/:id` | — | 204 |
| PUT `/dashboards/:id/layout` | `{"layout":[{"id","x","y","w","h"}…]}` | `{"items":[Widget…]}` |
| GET `/dashboards/:id/data` | 查询串 `?timeZone=`（IANA 名，默认服务端时区） | `{"widgets":[{"id","data":{…}} …]}` |

- `GET /bases/:baseId` 的响应多一个 `dashboards: [Dashboard…]`，打开 Base 一次拿全。
- 仪表盘名 1–100 字，同一 Base 内不能重名（409 `DUPLICATE_VALUE`）。组件 `title` ≤ 200 字。
- 布局是 12 栅格：`x` 0–11、`w` 1–12 且 `x + w ≤ 12`、`y ≥ 0`、`h` 1–40；省略 `layout` 时默认 `{x:0,y:0,w:6,h:8}`。
  组件是否重叠**服务端不管**：前端整理好再 `PUT` 整份布局（必须带上全部组件）。

**组件类型与数据源 `source`**

| type | source | `data` |
|---|---|---|
| `metric` 指标卡 | `tableId, filter?, aggregate: {fieldId, fn}` 或聚合公式 `aggregate: {expr}`（见下） | `{ "value": 1234.5 }`（文本型函数是字符串；无定义为 `null`） |
| `bar` 柱状 / `hbar` 条形 / `pie` 饼图 | `tableId, filter?, groupBy: {fieldId, granularity?}, seriesBy?, aggregate, additionalAggregates?, sort?, limit?, colorMode?, color?` | 单系列为 `{ "points": [Point…] }`，多系列见下文 |
| `line` 折线 / `area` 面积 | 同上，不含 `colorMode` / `color`。可选 `stacked: true` 堆叠系列。分类字段可直接分组，日期字段可给 `granularity`，并用 `from` / `to`（桶键）指定区间 | 同上，日期轴**空桶补齐**（求和 / 计数类函数补 `0`，平均 / 最值类补 `null`） |
| `table` 表格 | `tableId, filter?, fieldIds?: [fieldId…], sort?, limit?` | `{ "records": [Record…], "total": n }` |
| `pivot` 透视表 | `tableId, filter?, rowFieldId, colFieldId, colGranularity?, aggregate` | `{ "rows": […], "columns": […] }` |
| `text` 文本块 | `{ "text": "…" }`（markdown 源码，前端渲染；≤ 20000 字） | `null` |

```
Point: { key, label, color, filter, count, agg }
```

| 键 | 含义 |
|---|---|
| `key` / `label` / `color` / `filter` / `count` | 与 §2.2 的组相同 |
| `agg` | 该组的聚合值：数字（JSON number）或 ISO 时间文本；无定义为 `null` |

图表的 `groupBy` 是维度一，`seriesBy` 可增加最多两个独立分组字段，`additionalAggregates` 可增加最多三个汇总项。分组字段不能重复，汇总项按字段和函数组合去重。例如维度一选择订单月份、维度二选择地区、指标选择销售额，就能按月份比较各地区。折线按地区绘制多条线，柱状图在每个月份显示各地区的柱。只有一个系列维度和一个指标的环图使用内环展示维度一汇总、外环展示两个维度的组合。

单系列柱状图 / 条形图 / 饼图可选 `colorMode`：`single`（缺省，整个系列一个主题色；饼图缺省按分类配色）、`category`（分类轴每一类一个调色板色；分组字段带选项色时仍用选项色）、`gradient`（仅柱状 / 条形：同一个色的深浅按值渐变，值越大越深）、`highlight`（仅柱状 / 条形 / 饼图：只给最大的一类上色，其余用浅灰）。`color` 是调色板颜色键（§2.2 的 `color` 取值），仅柱状 / 条形图可用，作为 `single` / `gradient` 的主色；负值统一用危险色。多系列图表按系列配色，不接受 `colorMode`。写入不合法时返回 400，`details.field` 为 `source.colorMode` 或 `source.color`。这些键只影响展示，`data` 不变。

```json
{
  "tableId": "表 ID",
  "groupBy": { "fieldId": "订单日期字段 ID", "granularity": "month" },
  "seriesBy": [{ "fieldId": "地区字段 ID" }],
  "aggregate": { "fieldId": "销售额字段 ID", "fn": "sum" },
  "additionalAggregates": [{ "fieldId": "订单编号字段 ID", "fn": "count" }]
}
```

配置系列分组或其他汇总项时，响应为 `{ "points": [], "series": [{ "dimensions": [组…], "aggregateIndex": 0, "points": [Point…] }], "seriesTotal": n }`。索引 0 对应 `aggregate`，后续索引依次对应 `additionalAggregates`。系列按记录数降序排列，最多返回 50 个，`seriesTotal` 为截断前的数量。使用分类轴的多系列图表，以及只有一个系列维度和一个指标的双层环图，还返回 `axisTotals: [Point…]`，按维度一独立汇总主指标并排序。分类轴的条数限制对所有系列统一生效。只有多指标、没有系列维度时，各指标共享主指标选中的分类，包括没有记录的选项。多选分组或平均值等指标导致内外环数值不可直接相加时，外环按正值比例分配对应内环角度，悬浮显示实际汇总。下钻时合并点和各维度的筛选条件。派生字段无法生成下钻规则时，相应筛选为 `null`。

指标卡的 `aggregate` 还可以写成**聚合公式** `{"expr": "SUM({字段 ID}) / COUNT() * 100"}`，把多个字段的汇总值组合成一个数。语法与公式字段相同（`{字段 ID}` 引用字段、`+ - * /`、括号、数字常量），只是字段只能出现在 `SUM` / `AVG` / `MIN` / `MAX` / `COUNT` / `DISTINCT` 的括号里（`COUNT()` 不带字段 = 记录数），函数只有 `ROUND` / `ABS` / `IF` / `AND` / `OR` / `NOT`，结果必须是数字（比较与逻辑运算只能写在 `IF` 的条件里）。一条公式最多引用 10 个不同的汇总项，相同的（字段 + 函数）只算一次。语法错误在写入时就 400（`details.field` = `source.aggregate.expr`）；引用的字段不属于这张表或函数不适用于字段类型，在取数时只让该组件返回 `error`。某个汇总值为空（如平均值没有记录）整个结果为 `null`；除零等算不出来的情况也是 `null`。

- `tableId` 以及 `aggregate.fieldId` / `groupBy.fieldId` 等引用的字段必须属于**同一个 Base 的表**，否则 400（`details.field` = `source.tableId` / `source.aggregate.fieldId` …）。
- 图表支持 `value_desc`（默认按聚合值降序）、`value_asc`、`label` 和 `key` 四种排序。`earliest` 和 `latest` 按日期或时间先后比较。按值排序时，空值排在有效值之后，同值沿用统计分组顺序，选项字段保留用户配置的顺序。未分类的组始终放在末尾。
- 分类轴用主汇总项 `aggregate` 对每个分类的全部明细计算排名，再用 `limit` 取前 N（默认 50，最大 200）。所有系列与附加汇总项共用入选分类及其顺序。例如甲组有 10，乙组有 6 和 6，主项求和、附加项求平均、取前 1 时，图上只展示乙组的总和 12 和均值 6。日期轴始终按日期升序，忽略 `limit`。
- 折线图和面积图的所有系列共用日期范围。省略 `from` 或 `to` 时，分别取数据中的最早或最晚日期桶。只填一端且范围与数据没有交集时，仅保留已有的空日期组。周粒度把起止日期换算为所在周的周一。显式指定的结束桶不能早于起始桶。
- `timeZone` 决定相对筛选（本月、本周、未来 / 过去 N 天）和周桶按哪个时区算；浏览器应把自己的时区传进来，与服务端默认时区不同才看得出差别。
- 配置抽屉里的「预览」没有专门接口：前端用 `POST /views/:id/records/search`（或 `/tables/:id/records/search`）取前 1000 条**近似**计算，保存后看组件真实数据。
- `table` 的 `limit` 默认 10，最大 100；`fieldIds` 省略 = 全部字段。

透视表的 `data`：

```json
{ "columns": [ { "key": "2026-11", "label": "2026-11", "color": null, "count": 420,
               "filter": { "fieldId": "…", "op": "is_between", "value": "2026-11-01", "value2": "2026-11-30" }, "values": {} } ],
  "rows": [ { "key": "food01", "label": "餐饮", "color": "orange", "count": 30,
              "filter": { "fieldId": "…", "op": "eq", "value": "food01" }, "values": { "2026-11": 880.5, "2026-12": 920 } } ],
  "totals": { "row": [ 1800.5, null ], "col": [ 880.5, 920 ], "grand": 1800.5 } }
```

- `rows[].values` 以列的 `key` 为键；**空值列的键是空串 `""`**。缺的格子按「空组」补：求和是 `0`，其余是 `null`。
- `columns[]` 与 `rows[]` 形状相同（都带 `count` 和可下钻的 `filter`），只是 `values` 恒为 `{}`；点格子下钻 = 行 `filter` AND 列 `filter`。
- 日期列仅展示有记录的日期桶，按日期升序排列，空日期列排在最后。
- `totals` 是合计行 / 合计列 / 总计，**按明细重算**：`row[i]` 是 `rows[i]` 这一行全部记录的汇总，`col[j]` 是 `columns[j]` 这一列全部记录的汇总，`grand` 是筛选后全部记录的汇总；与格子的值无关（中位数、平均、极差不对格子的结果再聚合）。这一行 / 列没有可见记录时为 `null`；没有可见记录时整个 `totals` 省略。

一个组件算不出来（数据源表已删、字段已删）**不影响其它组件**：该项变成 `{"id":"…","error":{"code":"…","message":"…"}}`。

#### 2.7.1 仪表盘全局筛选

| 方法 | 路径 | 权限 | 响应 |
|---|---|---|---|
| GET | `/dashboards/:id/filters` | viewer | `{items: Filter[]}` |
| POST | `/dashboards/:id/filters` | editor | 201 Filter |
| PATCH | `/filters/:id` | editor | Filter |
| DELETE | `/filters/:id` | editor | 204 |

仪表盘详情同时返回 `filters`。Filter 包含 `id`、`dashboardId`、`label`、`kind`（`date` / `select` / `timeGrain`）、`bindings`（表 id 到字段 id）、`value`、`options`、`appliesTo`（`{mode:"all"}` 或 `{mode:"some",widgetIds:[…]}`）、`required`、`parentId`（目前只允许 null）、`position` 和时间戳。

`options` 为查看时可选值的非空数组，元素格式与 `value` 相同。省略或 null 表示使用全部选项。例如 `[{"preset":"this_month"},{"preset":"this_year"}]`。`select` 的每个选项只包含一个字段选项 id，默认值和会话值可以多选。默认值须在允许范围内，过期链接中的未配置值会回退到默认值。

日期值支持 `{preset:"last_month"}`、`{from:"2026-11-01",to:"2026-11-30"}` 和 `{direction:"last",count:30,unit:"day",anchor:"today",includeToday:true}`。单位支持 day、week、weekCalendar、month、monthCalendar、year、yearCalendar。锚点支持 today、lastDateInData、firstDateInData。自然周期用 `direction:"this"` 时 count 必须为 1。选项值为 `{values:[选项 id]}`，跨表按选项名称对应。粒度值为 `{grain:"quarter"}`，支持 day、week、month、quarter、year。

`GET /dashboards/:id/data` 支持 `f` 参数，使用 base64url 编码的 JSON 对象，键为筛选 id。缺少的键使用默认值，null 表示本次清空，已删除的筛选忽略。响应中的组件 `filter` 是生效的全局条件，下钻时与组件自身条件、分组条件合并。未绑定的组件正常出数并返回 `notFiltered`，显式排除的组件不显示角标。必选值为空时返回 `needsValue`，不查询该组件。粒度覆盖折线、面积和日期列透视表的分桶，并通过 `grain` 返回。

按数据日期确定锚点时，每张表分别计算。全可见范围的结果缓存 60 秒，权限受限时从可见记录计算。绑定错误返回 `FILTER_BINDING_INVALID`，非空父筛选返回 `FILTER_PARENT_UNSUPPORTED`。

## 3. 给前端的约定（M2 补充）

- 路由：表 `/bases/:baseId/:tableId/:viewId`（已有）；仪表盘 `/bases/:baseId/dashboards/:dashboardId`；公开表单 `/f/:token`（不进主框架、不要登录态）。
- 看板 / 日历 / 甘特里所有改值的操作都走 `PATCH /records/:id?expectedVersion=`，409 时提示并重取。
- 日期桶的 `filter`（`is_between`）可以直接 AND 进筛选；下钻弹出的记录列表用 `POST /tables/:tableId/records/search`。
- 视图切换条 40px、动作工具栏 36px，尺寸与交互照抄 `docs/pages/` 的交互稿（p03 / p06 / p04 / p08 / p09）。

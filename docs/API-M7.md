# M7 接口合同 v1（2026-12-14）

来源：[关联字段与汇总方案](关联字段与汇总方案.md)（已确认）。业务规则见[业务说明书](业务说明书.md) §2.5（硬规则 1–3、8、9）。沿用 [API-M1.md](API-M1.md) 的通用约定（§0）与值格式（§1）、[API-M4.md](API-M4.md) §0 的身份与角色。

M7-A 关联、M7-B 汇总与查找、M7-C 条件汇总均已实现。验收用例见文末的分项记录。

## 0. 总则

### 0.1 这一块管什么

| 能力 | 一句话 | 分片 |
|---|---|---|
| 关联字段 link | 本表格子存目标记录 id 数组；字段可配置单条 / 多条；双向时对端镜像同步 | **M7-A** |
| 链接候选 picker | 按主字段模糊搜目标表可链接的记录 | **M7-A** |
| 汇总 rollup（含查找 lookup=agg:values） | 顺关联字段聚合，读时直算、顶层 derived 返回 | M7-B |
| link 筛选算子 | hasAny / hasNone / isEmpty / isFilled | M7-B |
| 条件汇总 conditionalRollup | 不建关联跨表聚合，筛选值可取本行字段 | M7-C |
| 公式字段 | 表达式引擎 | 不做（P2） |
| 跨 Base 关联 / rollup 套 rollup / 按派生值筛选排序 | — | 不做（P2） |

### 0.2 决定（合同口径，理由详见方案 §3）

| # | 决定 |
|---|---|
| D1 | link 值 = 目标记录 uuid 数组（jsonb），每个字段按 `multiple` 限制基数；**双向两端都存**，一端写入时同事务镜像写对端，镜像写 `actor_kind = system` + cascade：照常进历史 / change_event / webhook，**不触发自动化**（与「自动化写不触发自动化」同一条防环原则） |
| D2 | 双向建字段时服务端**自动在对端建反向字段**（默认名 = 本表显示名，可改名，不可单独删；新反向字段默认 `multiple=true`）；删一端 → 对端同事务降级为单向（bidirectional=false、reverseFieldId=null） |
| D3 | 目标表必须同 Base；允许自表关联；**双向自表拒绝**（LINK_TARGET_INVALID）；lookup / rollup 引用链 ≤3 跳（ROLLUP_DEPTH_EXCEEDED） |
| D4 | 删记录（软删）/ purge 同事务摘链（两端镜像、actor system、不留悬空 id）；**回收站恢复不恢复链接**（规则 8）；目标表软删 → 引用它的 link / rollup 字段**失效**（读恒空、字段列表标红、写值 FIELD_INVALIDATED），目标表恢复即自动复活；purge 一个仍被 link / rollup 引用的表 → `TABLE_REFERENCED` 409（先删字段再 purge） |
| D5 | rollup / lookup **读时直算**不落库；`derived_cache` / `field_dep_version` 随迁移建好但首版不启用；「相对日期只在重算时求值」因每次读都重算而天然成立 |
| D6 | agg 白名单：count / countFilled / countEmpty / countUnique / sum / avg / min / max / values（= lookup）；sum / avg / min / max 只准指 number / autoNumber，日期的 min / max 指日期类；被汇总字段限**原值字段** |
| D7 | 派生字段只读：写请求出现 rollup / lookup / conditionalRollup 键 → `READONLY_FIELD` 400；不参与必填 / 默认值 / 历史明细（值不在 data，capture 触发器天然看不见）；不能当主字段 |
| D8 | 记录响应（单条 + 网格行）加**顶层 `derived` 对象**：`{ "<派生字段Id>": value | null }`（键 = 字段 id 字符串，与 data 的 id 键约定一致；库里 data 列是 3 位短键，属存储细节不外露），不混进 data；失效字段值恒 `[]` / `null` |
| D9 | link 筛选算子（M7-B 落地）：hasAny（值 = id 数组）/ hasNone / isEmpty / isFilled；按 link / rollup 值排序、分组 P2 |
| D10 | 自动化与模板可引 `{{<rollupKey>}}`（整值、类型 = 聚合结果类型）；自动化 update_record 写 link = id 数组；system / automation 写都不触发自动化 |
| D11 | 权限：建 link 需本表 schema 管理权 + 目标表 visible_schema；picker 走目标表读权限 + 行级过滤；**rollup 值可见性跟随本表字段，不二次校验目标表行权限**（规则 9） |
| D12 | 导出：link = 对端主字段值逗号拼接，rollup = 当前计算值；导入：已有 link 按名称匹配，级联按本行上级限制候选；rollup 不可导入。MCP 结构工具后续扩展见 API-M6 §1.4 |
| D13 | 写 link 值**去重保序**（重复 id 折叠，保留首次出现顺序）；数组大小沿用单元格 256KB 上限，不另设条数上限 |
| D14 | 失效是**读时判定**（目标表 deleted_at 非空），不落库；`GET /tables/{id}/fields` 对每个字段返回计算布尔 `invalidated`（非 link / rollup 恒 false） |

### 0.3 上限

| 项 | 值 | 超了 |
|---|---|---|
| link 单元格 | 256KB（现有 check_size，≈数千条 id） | 400 `VALIDATION_FAILED` |
| 引用链长 | 3 跳 | 400 `ROLLUP_DEPTH_EXCEEDED` |
| values（lookup）截断 | 按目标表 position 排序取前 100 | 截断不报错 |
| picker `limit` | 默认 10，最大 50 | 400 `VALIDATION_FAILED` |
| 条件汇总筛选值模板 | 引用本表字段，一层（不套模板） | 400 `VALIDATION_FAILED` |

### 0.4 错误码（本里程碑新增，注册表见说明书 §8）

| 码 | HTTP | 场景 |
|---|---|---|
| `LINK_TARGET_INVALID` | 400 | 建 link 字段：目标表跨 Base / 双向自表 / 目标表在回收站 |
| `ROLLUP_DEPTH_EXCEEDED` | 400 | lookup / rollup 引用链超过 3 跳 |
| `ROLLUP_AGG_TYPE_MISMATCH` | 400 | agg 与被汇总字段类型不匹配 |
| `FIELD_INVALIDATED` | 400 | 对失效字段写值 |
| `READONLY_FIELD` | 400 | 对派生字段写值 |
| `DEPENDENCY_CYCLE` | 400 | 写前置字段（V2 甘特依赖）会形成自环或循环依赖，`details.records` 点名环上记录；配置前置字段时既有边成环同样拒绝（见 §1.7） |
| 复用 `LINK_TARGET_NOT_FOUND` | 422 | 写 link 值里的 id 不存在 / 已删 / 不属于目标表 |
| 复用 `TABLE_REFERENCED` | 409 | purge 仍被 link / rollup 引用的表 |
| 复用 `WRITE_CONFLICT` | 409 | 两端并发写同一记录的乐观锁冲突 |
| 复用 `IMPORT_INVALID` | 422 | 导入映射缺少级联上级、表间循环关联，或包含不可写字段 |

## 1. M7-A 关联字段

### 1.1 字段元数据

`POST /tables/{id}/fields`、`PATCH /fields/{id}` 透传新类型，handler 零改动，校验进 `mt-core/src/field.rs`。link 的 options：

```jsonc
{ "tableId": "<uuid>", "multiple": true, "bidirectional": true, "reverseFieldId": "<uuid 或 null>", "filter": null }
```

- `multiple` 默认 `true`，表示每条记录可关联多条目标记录；设为 `false` 后每条记录最多关联一条。既有多条关联时不能切换为单条，需先清理。反向字段独立保留自己的基数设置（自动创建时默认为多条）。
- `tableId` 必须同 Base 且不在回收站，否则 `LINK_TARGET_INVALID`；`tableId` = 本表（自表）且 `bidirectional` = true → `LINK_TARGET_INVALID`。
- `bidirectional` = true 时服务端**同一事务**在对端建反向字段（类型 link，options 指回本端），两个方向的 `reverseFieldId` 互相指；建字段响应返回本端字段，反向字段经 `GET /tables/{targetId}/fields` 可见。
- 反向字段默认名 = 本表显示名；可改名（PATCH 反向字段名字段），但**不可单独删除**——删任意一端时服务端把对端降级为单向（`bidirectional: false`、`reverseFieldId: null`），提示由前端在建删确认框给（「对端字段将变为单向关联」）。
- `filter`（动态限制候选，M7-D）：形状为 `{"sourceFieldId":"<本表 link 字段>","targetFieldId":"<目标表 link 字段>"}`。两字段须指向同一张表。候选记录的 `targetFieldId` 与当前记录 `sourceFieldId` 至少共享一个 id 时才显示；上级值为空时无候选。只过滤 picker，不改写已有值，也不约束 API / 自动化写入。
- `GET /tables/{id}/fields` 每字段带 `invalidated` 布尔（D14）：link = 目标表在回收站；rollup = 其 link 字段失效；其余恒 false。

### 1.2 值格式与写路径

- 值 = uuid 数组（D13 去重保序），单条关联最多一个元素；空数组 = 清空。现有 `PATCH /records/{id}`（含批量）直接写 link 键，`version` 乐观锁照常。
- 校验顺序：类型形状（数组）→ 每个元素是 UUID → 属于 options.tableId 且 `deleted_at IS NULL`，违者 `LINK_TARGET_NOT_FOUND` 422（两因不拆，防枚举）→ 本表字段失效则 `FIELD_INVALIDATED` 400。
- **镜像写**（仅双向字段）：服务端同一事务内把对端记录的对称数组同步加 / 删这些 id，`actor_kind = system`、cascade 标记；对端 `version` +1、各写一条历史（`record_revision_field.before_display / after_display` 冻结列存**对端主字段值拼接**，历史抽屉显示「断开了与 某某 的关联」而不是 uuid）、照常扇出 webhook、**不进自动化触发**。
- 单向字段无镜像写；自表单向关联正常走本端写入。
- 双向关联两端各自遵守必填约束。从反向字段解绑时，若对端存活记录的必填关联在事务结束时为空，整笔操作回滚并返回 422 `REQUIRED_NULL_VALUES`，`details.fieldIds` 指出缺值的关联字段。可在同一次批量更新中先解除旧关联，再绑定新的目标。撤销也检查最终状态。

### 1.3 摘链与失效

- 软删记录时，在同一事务内锁定所有指向它的存活记录，从其最新关联列表中移除该 id，保留其他目标及顺序。单向和双向关联都适用。系统记录摘链历史，保持对端记录版本不变。若删除后存活记录会失去最后一个必填关联，返回 422 `REQUIRED_NULL_VALUES` 并回滚删除，需先为相关记录换绑目标。
- purge：流程加同一步摘链；目标表 purge 时若仍被任何 link / rollup 引用 → `TABLE_REFERENCED`。
- 目标表软删：link / rollup 字段失效（D8 / D14）；目标表从回收站恢复 → 自动复活，历史数据原样（链接本来就没删，只是被判定为失效）。

### 1.4 链接候选（picker）

`GET /api/v1/tables/{tableId}/link-candidates?linkFieldId=<uuid>&q=<文本>&limit=<1..50>&cursor=<可选>&sourceValue=<JSON UUID 数组>`（**{tableId} = 关联字段所在表**，不是目标表；linkFieldId 必须是这张表的 link 字段，候选返回它指向的目标表记录）

- 按目标表**主字段**搜索（q 为空 = 无条件取首页）：文本主字段不区分大小写包含匹配，自动编号主字段按整数精确匹配；`deleted_at IS NULL`，按 position 排。
- 权限：目标表 visible_schema + 行级过滤照常合并——搜不到没权限看的行。
- 动态筛选字段配置后，`sourceValue` 是本行上级 link 的 UUID 数组 JSON；候选同时满足上级交集和主字段搜索。缺省 / 空数组返回空列表。公开表单只在上级字段也开放时应用筛选。
- 响应：`{ "items": [ { "id": "<uuid>", "primary": "<主字段文本>" } ], "nextCursor": "<或 null>" }`。
- `linkFieldId` 必须是 `{tableId}` 这张表里的 link 字段（防拿错端点乱搜）；目标表从字段 options 解出。

公开表单里的关联字段走 `GET /api/v1/public/forms/{token}/link-candidates?fieldId=<uuid>&q=<文本>&limit=<1..50>&cursor=<可选>`。仅允许查询表单已配置的 link 字段；填写者可以搜索并看到目标记录的主字段。表单关闭或过期后返回 `FORM_CLOSED`。

已关联记录的名称通过 `POST /api/v1/tables/{tableId}/record-labels` 批量读取。路径中的 `tableId` 是目标表，请求体为 `{ "ids": ["<uuid>"] }`，每次最多 1000 个 id。响应为 `{ "items": [{ "id": "<uuid>", "primary": "<主字段文本>" }] }`。不存在、已删除或无权读取的记录不会出现在响应中。

### 1.5 导入导出（M7-A 部分）

- 导出 CSV：link 列 = 对端主字段值逗号拼接（一眼能读，不是 uuid）。
- 导入已有 link 字段时，按目标表主字段名称精确匹配。多条关联支持分隔符。级联先解析上级关联，再按目标记录的关联交集匹配。可通过 `newLinkedRecords` 选择新增缺失记录，级联时回填上级关联；重名歧义仍报错。缺少上级映射时返回 422 `IMPORT_INVALID`，reason 为 `link_parent`。
- 多表导入按关联依赖顺序写入。表间存在循环依赖时返回 422 `IMPORT_INVALID`，reason 为 `link_cycle`。

### 1.6 自动化与 MCP（M7-A 部分）

- find_records 的 filter 支持 link 字段算子（随 M7-B 的 ops_for 一并放行；M7-A 期间 link 字段筛选按未知算子拒绝）。
- update_record / PATCH records 写 link = id 数组，校验同 1.2。
- MCP `getTableSchema` 返回关联和汇总字段的选项，`updateRecords` 写 link 使用 id 数组，`queryRecords` / `getRecord` 返回派生值。结构工具扩展见 API-M6 §1.4。

<a id="17-甘特依赖字段与边属性v2已落地"></a>

### 1.7 甘特依赖字段与边属性（V2，已落地）

甘特视图把一个**同表、多条、单向**的 link 字段当作「前置」：值是前置记录的 id 数组，边方向为前置 → 当前。字段本身仍按 §1.1 / §1.2 读写，这里只补与依赖图有关的合同。接口与响应形状见 [API-M2 §1.1](API-M2.md) 与 [§2.5](API-M2.md)。

- **可用作前置的字段**：`link` 且 `options.tableId` = 所在表、`multiple: true`、`bidirectional: false`（没有 `reverseFieldId`）、未失效。不满足 → 配置 400 `VALIDATION_FAILED`（field `config.predecessorFieldId`）。
- **配置清理**：字段被删 → 所有甘特视图的 `predecessorFieldId` 置 `null`（真改配置）；目标表进回收站（失效）或对当前身份不可见（权限收回 / 字段隐藏）→ **运行时视为未配置**：events 与整表依赖不返回连线、整表依赖的 `fieldId` 为 `null`（与 `GET /views` 对该身份给出的 `predecessorFieldId: null` 同一口径），存储的配置不动，权限恢复后自动重新生效。字段改成不合规（多值改单值、改方向、换目标表）→ 引用它的视图自动摘掉该配置，并清掉这个字段的全部边属性。PATCH 视图时字段仍在但暂不合规：配置保留、由校验报 400，不悄悄摘掉。
- **配置时扫既有边**：把字段设为前置（建视图或 PATCH 视图，且与旧值不同）时对该字段当前全部边跑 DFS：自环 → 400「任务不能以自己为前置」；间接环 → 400「会形成循环依赖：甲 → 乙 → 丙 → 甲」。错误体 `details = { field: "data.<fieldId>", reason: "dependency_cycle", records: [...] }`，`records` 是环上**对当前身份可见**的记录 id（环上任一记录起、首尾相同，沿前置方向；实现上从 id 最小的节点起搜，起点可能是当前身份看不见的记录，此时 `records` 不含首尾），消息里用记录名拼接。环上不可见的记录（行级权限 / 隐藏）在消息里以「（无权查看的记录）」占位、不进 `records`——隐藏的东西连 ID 都不给（V2-2）；首尾相同的约定只在首尾都可见时保留。拆掉环之前配置不上；配好之后写路径才开始校验。
- **写路径统一校验**：`PATCH /records/{id}`、`POST /records/bulk`（粘贴 / 批量改）、导入与导入计划的更新、自动化「更新 / 新建记录」、MCP `updateRecords`、公开表单提交，凡写了被某甘特视图用作前置的字段，都在**提交点对最终边集**检环（先写完镜像与历史，再统一扫描；批量按整批之后的边集判断，不看中间态）。成环整批回滚，返回同一个 `DEPENDENCY_CYCLE`，点名环上记录（不可见的同样占位、不给 ID，见上）。
- **串行化**：检环前先取表级事务锁（`pg_advisory_xact_lock`，键 `mtable.dep:<tableId>`），所以两个并发请求各加相反方向的边时最多成功一个，另一个拿到 400。隔离级别仍是 READ COMMITTED，不靠隔离级别做正确性。检环是对整张邻接表的一次 DFS（共享访问状态，O(V + E)；5000 条链毫秒级），在持锁期间跑。
- **已知限制（配置瞬间与写并发）**：把字段配成前置的那一刻，配置事务扫的是已提交的边；若此刻另一个事务正在写这个字段且尚未提交，两边互不可见，配置完成时可能已经带着环。之后对该字段的任何写入都会在提交点被 `DEPENDENCY_CYCLE` 拒绝，直到拆环；配置本身不会被回退。
- **边属性表** `mt_data.dependency_edge`（迁移 0040）：主键 `(field_id, from_record_id, to_record_id)`，`kind ∈ {FS, SS, FF, SF}`（默认 `FS`）、`lag_days ∈ [-365, 365]`（默认 0，负数 = 允许重叠）。没有行的边按 FS / 0 处理。`created_by` 记首次写入属性行的用户（之后的更新不改它）。软删记录（摘链）时同事务清掉它两端的边属性；从前置列表里摘掉一条边（单条改、批量、导入计划的更新都走同一处）时同事务删掉该边的属性行，日后重新连上按 FS / 0 起算、不复活旧的类型 / 缓冲；删字段清掉该字段的全部边属性；purge 记录 / purge 表同步清理。
- **改边属性**：`PUT /api/v1/views/{viewId}/dependencies/{fromRecordId}/{toRecordId}`，请求体 `{ "kind"?: "FS"|"SS"|"FF"|"SF", "lagDays"?: number }`（部分合并，缺的键保留原值）→ 200 返回这条边；`DELETE` 同路径 → 204，恢复默认 FS / 0。视图不是甘特、没配前置、边不存在或方向反了、任一端对当前用户不可见、或前置字段对当前用户**只读** → 404 `RESOURCE_NOT_FOUND`「这条前置关系不存在」（两因不拆，只读与隐藏对外没有区别）；`kind` 非法或 `|lagDays| > 365` → 400 `VALIDATION_FAILED`（field `kind` / `lagDays`）。边属性不影响环检测（环只看边是否存在）。权限判定在事务外，事务里先 `FOR UPDATE` 锁住后继行再确认边还在——与「改前置列表」串行，不会给刚被摘掉的边留下属性行。
- **冲突规则（只提示，不改期）**：按日历日比较，周末照常计入。锚点 = 前置的**结束日**（FS、FF）或**开始日**（SS、SF）+ `lagDays`；后继拿**开始日**（FS、SS）或**结束日**（FF、SF）比较，小于锚点即冲突。`FS` + 0 允许后继在前置结束当天开始（含当日）；`FS` + 2 表示前置 5 日结束 → 最早 7 日开始，6 日冲突、7 日不冲突；`SS` + 3 周五开始 → 最早下周一（周末计入）；负缓冲 '-2' = 允许后继在前置结束前 2 天开始。任一端缺日期不参与比较。整日结束按请求 `timeZone` 的日历日（与 events 同一口径）。
- **自动化与 MCP**：执行器与 MCP 走同一 `records::update_tx / insert_tx`，校验随写入自动生效；成环时该步骤失败，运行日志记录 400 原文。执行器按 `Scope::all` 工作，所以自动化步骤造成的环在运行日志里**不按规则创建者的权限遮蔽**（能看到该运行日志的人会看到环上全部记录名）。
- **数据库瞬态错误**：死锁（SQLSTATE `40P01`）与连接被管理命令终止（`55P01` / `57P01`）映射为 503 `DATABASE_UNAVAILABLE` 且 `retryable: true`（客户端可自动重发），不再是 500。

**实施偏差（review-v2 后）**　① 设计稿写「隐藏节点不返回名称或 ID」只说了读取，落地时把成环报错也算进去：环上不可见的记录名以「（无权查看的记录）」占位、ID 不进 `details.records`。② 整表依赖端点的 `fieldId` 在前置字段对当前身份不可见时为 `null`（最初返回原始 id，属泄漏，已改）。③ 边属性接口最初对只读字段也放行，现与隐藏同判 404。④ 摘掉一条边时最初不清属性行（重新连上会复活旧类型 / 缓冲），现同事务清理。⑤ 并发用例最初只保证同时起跑，现改为「一个事务手工持锁、另一个事务必须阻塞到它提交」，并在 `pg_locks` 上断言确实在等。

## 2. M7-B 汇总 + 查找（已落地）

### 2.1 字段元数据

```jsonc
// rollup（lookup = agg: "values"）
{ "linkFieldId": "<uuid>", "targetFieldId": "<uuid>", "agg": "sum", "filter": null }
```

- `linkFieldId` 必须是本表 link 字段且未失效；`targetFieldId` 属于 link 的目标表且是**原值字段**（D6），类型与 agg 匹配否则 `ROLLUP_AGG_TYPE_MISMATCH`；链深（含被引用字段自身的引用）>3 → `ROLLUP_DEPTH_EXCEEDED`。
- rollup 字段 `is_read_only` = true，can_be_primary 排除；写值 `READONLY_FIELD`。
- options 可带可选的 `display`（数值聚合 `sum` / `avg` / `min` / `max` 的显示格式，形状与规则见 [M1 第 2 批增补](API-M1.md#第-2-批增补2026-12-24)）。口径（`linkFieldId` / `targetFieldId` / `agg` / `filter`）建好后仍不可修改，但去掉 `display` 后口径相同时允许只改 `display`，否则仍是 400 `VALIDATION_FAILED`（「汇总字段的口径不能修改」）。

### 2.2 读路径

- 记录响应顶层 `derived`（D8）：网格一页 ≤100 行用批 SQL 算齐（unnest + join + group by，方案 §5），单条走同一函数；带 `filter` 时在 join 后追加 FilterGroup 编译条件，值里的 `{{本表字段}}` 模板先在本行求值。
- 软删的目标行自动从聚合消失（摘链之外的第二重保险）。
- `count` 空集 = 0、`sum` 空集 = 0、`values` 空集 = `[]`；数值列含非数值脏数据时按 NULL 跳过（写入侧本就拦了，这里是兜底）。

### 2.3 其余

- ops_for 放行 link 的 hasAny / hasNone / isEmpty / isFilled（jsonb `?|` 路线）。
- 导出：rollup 列 = 当前计算值文本；导入含 rollup / conditionalRollup 列 → `IMPORT_INVALID`（只读字段既有拦截）。
- 自动化模板 `{{rollupKey}}` 整值替换；执行器取值与读路径同一函数。

<a id="p4-agg-fns"></a>

### 2.4 P4 聚合函数 `median` / `std_dev` / `range`（已落地）

`AggFn` 在 `sum` / `avg` / `min` / `max` 之后新增三项，序列化为 `median` / `std_dev` / `range`，白名单表见 [M2 §2.2](API-M2.md)。三处入口共用：`POST /views/:viewId/stats` 的 `aggregates[].fn`、看板的 `stackFn`、仪表盘组件的 `aggregate.fn`。

- **口径**：标准差是**总体**标准差（除以 n）。三项都忽略 null；空集三项均为 `null`；单值的中位数是该值、标准差与极差为 `0`。SQL 为 `percentile_cont(0.5) WITHIN GROUP (ORDER BY …)`、`stddev_pop(…)`、`MAX(…) − MIN(…)`，直接对 `(r.data->>'key')::numeric` 计算，不经 COALESCE；整数结果在 JSON 里仍是整数（`3`），中位数可能带小数（`2.5`）。
- **适用**：`number` / `autoNumber`，以及结果类型为数字的公式、数值聚合（`sum` / `avg` / `min` / `max` / `count` 系列）的 rollup / conditionalRollup——按 `value_type` 判定。关联字段只能作维度，查找数组（`agg: "values"`）不能直接求数值统计：400 `VALIDATION_FAILED`，`details.field` = `aggregates.fn`，文案「median 不能用于 … 类型的字段」。
- **路径**：`stats_in`（列底 / 分组标题 / 查询公式）、`kanban_in`（列头）、`chart_groups_in`（柱 / 线 / 饼等）、`pivot_in`（交叉表含行列合计与总计）共用同一 `agg_sql`；**总计按明细重算**，不对各组中位数再平均：透视表的合计由服务端 `data.totals`（`row` / `col` / `grand`，与行、列同序，见 [M2 §2.7](API-M2.md)）给出，行合计只按行字段分组、列合计只按列字段分组、总计不分组，预览按同一规则算。派生字段作指标时先按读路径物化（同一套记录查询与 today），再进同一套分组 SQL；行级权限范围在统计之前生效（看不见的行不进任何组，组仍以 `count: 0` 出现）。
- **不变**：`empty_is_zero` 仍只对 `sum`；`RollupAgg` 字段配置不变，这三项不是字段级聚合方式，不能写进 rollup 的 `options.agg`。
- **前端**：`SummaryFn` 同步三项，`NUMERIC_SUMMARY_FNS` 供网格 / 看板 / 仪表盘 / 查询公式复用；预览在排序副本上取中位数、两遍法算标准差；中位数与标准差至少显示 2 位小数，极差沿用列精度与单位；标准差旁提示「总体标准差：除以 n（不是样本的 n-1）」。派生字段（公式 / 汇总）作分组时没有精确过滤，点与格子不生成下钻（透视不可点、图表点禁用），点击不打开全表。

**实施偏差**　① 设计稿写「标准差用稳定的在线算法」：落地为两遍法（先均值再平方差），单测用 `[1e9+1, 1e9+2, 1e9+3]` → 0.8165 验证大数下不丢精度；在线（Welford）法要保留运行状态且在这种场景并不更稳。② 设计稿「采集大分组排序内存与耗时」：`percentile_cont` 要组内排序，Postgres 在分组聚合里做 sort；实测数字见 [实施方案 03 #p4-record](实施方案/03-公式与统计.md#p4-record)，没有新增索引或上限（沿用 `MAX_AGGREGATES` 20）。③ 网格列底与看板列头开放数值公式，以及 Count / Count Filled / Count Empty / Count Unique / Sum / Avg 数值 rollup 的数值汇总函数；其他 rollup 仍只开放计数、空值数和去重数。
## 3. M7-C 条件汇总（已落地）

```jsonc
{ "tableId": "<uuid>", "targetFieldId": "<uuid>", "agg": "sum", "filter": { /* FilterGroup，值可为常量或 { "field": "<本表字段键>" } } */ }
```

- 不需要 link 字段；筛选值里的 `{{<本表字段Id>}}` 模板每次读在本行上下文求值（相同代入结果的本行合并成一次整表聚合）（含相对日期 → 天然重算，无需 Teable 式刷新按钮）。
- 目标表的关联字段指向本表时，筛选使用「包含」并引用「本行记录」。API 中对应 `{"fieldId":"<关联字段Id>","op":"contains","value":"{{record.id}}"}`。单向和双向关联均可使用，按记录 ID 匹配。旧配置引用本表主字段时按本行 ID 匹配。
- 已有条件汇总可修改筛选条件。目标表、被汇总字段和聚合方式保持不变。`display` 同样可单独修改（形状与规则见 [M1 第 2 批增补](API-M1.md#第-2-批增补2026-12-24)）。
- 权限与失效语义同 D11 / D4（目标表在回收站 → 字段失效）。
- 原始场景验收：账户表加「余额」= sum(流水.金额 where 账户 = 本行.名称)，不建任何关联。

## 4. 验收（照方案 §10，每条真跑）

| 片 | 验收要点 | 状态 |
|---|---|---|
| M7-A | 双向建字段自动出反向字段；A 端加链 B 端立现且两端历史都有；删记录两端摘链；picker 搜不到无权行；目标表进回收站 → 字段失效标红、恢复复活；mock 全同步；e2e 一步 | ✅ 完成（单测 m7a_picker/m7_link + e2e ⑰ 镜像/摘链） |
| M7-B | 账户表 rollup sum(流水.金额) 与手工对账一致；改一笔流水刷新即变；相对日期条件每次读重算；深度 / 环 / 类型不匹配被拒；CSV 导出值正确；MCP queryRecords 返回 derived | ✅ 后端+mock 完成（m7_rollup 7 例 + rollupMock 12 例） |
| M7-C | 不建关联实现账户余额 = sum(流水 where 账户 = 本行.名称)，记一笔余额立刻变；家庭场景 e2e 剧本跑通 | ✅ 完成（后端和 web/mock 同步，e2e ⑱ 家庭场景 300/50→记 1000→1300 本机全绿） |
| V2 甘特依赖 | A→B→C 后加 C→A 失败；两事务并发各加反向边恰一个成功；批量先加环边再拆旧边可提交；配置时既有边成环拒绝；FS+2 的第 6 / 7 日边界与四种关系；隐藏端点不出现在任何响应；边属性端点 404 / 400 | ✅ 完成（mt-db v2_dependency 10 例 + mt-api v2_dependency 5 例 + e2e `runGanttDependencySmoke`，记录见 [实施方案 08](实施方案/08-画册甘特与网格.md#v2-record)） |

# M5 接口合同 v1（2026-12-11）

前后端都以本文为准；**改合同先改本文**。范围 = 技术方案 §7 的「M5 能离开」，验收是「导出的数据能重新导入」：
导入（§1）、导出（§2）、附件（§3）、回收站（§4）、备份与恢复（§5），给前端的约定（§6）与落地顺序（§7）。

沿用 [API-M1.md](API-M1.md) 的通用约定（§0）、Record / Field 形状（§1）、筛选排序（§3）；
身份、角色、判权、跨站防护见 [API-M4.md](API-M4.md) §0。

落地状态（随分片更新）：M5-A 导出 ✅（2026-12-11：后端、前端、mock、e2e 都落地，见 §7）；M5-B 导入 ✅（2026-12-11：后端 + 集成测试 + 前端向导 / mock / e2e，见 §7）；M5-C 附件 ✅（2026-12-11：后端 + 集成测试 + 前端 / mock / e2e，见 §7）；M5-D 回收站 ✅（2026-12-11：后端 + 集成测试 + 前端 / mock / e2e，见 §7）；M5-E 收尾未开始。

第 1 批更新（2026-12-23）　附件下载重新检查所在记录和字段的可见性，未绑定附件仅允许上传者读取。导出文件由发起人下载，相关表策略版本改变或权限降低时需重新导出。成员字段按用户 ID 导入导出，详见 [M1 增补](API-M1.md)。

## 0. 总则

### 0.1 这一块管什么

| 能力 | 一句话 | 做到哪 |
|---|---|---|
| 导入 | CSV / TSV / XLSX 的文件 → 先看清楚每一列是什么、对到哪个字段，再写进表 | P0 全做 |
| 导出 | 当前视图（带筛选排序）→ CSV 同步下载；大了转后台任务，做完通知 | P0 全做 |
| 附件 | 新字段类型「附件」：文件存盘上，单元格里只存文件清单 | 本地盘；S3 后置 |
| 回收站 | 删掉的 Base / 表 / 字段 / 视图 / 记录都在，30 天内原 id 原位置恢复 | P0 全做 |
| 备份恢复 | 不做界面：给运维约定（pg_dump + 附件目录） | 文档 |

说明书 §2.9 里 **P1 / P2 的不做**：整 Base 导出 JSON、按列合并导入（upsert）、Airtable / NocoDB 迁移包、ICS、
公开链接里的「允许导出」开关、缩略图、整库快照压缩包。其中 ICS 已在第 5 批（X1）补做，见 §2.3。

### 0.2 谁能做（都在服务端判，沿用 M4 的分组门）

| 动作 | 最低角色 | 个人令牌 |
|---|---|---|
| 看导入 / 导出任务列表与状态 | viewer | 只读令牌可以 |
| 导出（同步、异步、下载导出文件） | viewer | 只读令牌可以 |
| 导入（上传、提交、丢弃） | editor | 可写令牌可以 |
| 上传附件、把文件写进单元格 | editor（写记录本来就要 editor） | 可写令牌可以 |
| 读附件 | viewer | 只读令牌可以 |
| 看回收站 | viewer | 只读令牌可以 |
| 从回收站恢复 | editor | 可写令牌可以 |
| 彻底删除 | **admin，只认会话** | 不行 |

- **导出受权限约束**：只读的人导出，列只有他看得见的字段（M4 §3 的字段掩码），行也过行级条件。
- 导入写进去的记录，操作者就是提交导入的人：变更历史、事件流、自动化都照常生效（和手工一行行录没有区别）。

### 0.3 上限（都是环境变量，括号里是默认值）

| 项 | 上限 | 超了 |
|---|---|---|
| 导入文件 | 50 MB（`MT_IMPORT_MAX_BYTES`）；行数 50 万 | 413 `IMPORT_TOO_LARGE` |
| 同步导出 | 1 万行（`MT_EXPORT_SYNC_ROWS`） | 413 `EXPORT_TOO_LARGE`，前端改走异步 |
| 异步导出 | 100 万行（`MT_EXPORT_MAX_ROWS`） | 任务失败，原因写明 |
| 附件单文件 | 200 MB（系统设置 `general.maxUploadBytes`，原 `MT_MAX_UPLOAD_BYTES`） | 413 `FILE_TOO_LARGE` |
| 附件单个单元格 | 20 个文件 | 422 `ATTACHMENT_LIMIT_EXCEEDED` |
| 同一目标同时进行的任务 | 导入 1 个 / 导出 2 个 | 409 `JOB_IN_PROGRESS` |
| 回收站保留 | 30 天（`MT_TRASH_RETENTION_DAYS`） | 过期后每天清一次 |
| 导入的临时文件 / 导出的结果文件 | 24 小时 / 7 天 | worker 删 |

### 0.4 本里程碑新增的错误码（注册表只增不改；先加进 `mt-core/src/error.rs`）

| code | HTTP | 场景 |
|---|---|---|
| `IMPORT_TOO_LARGE` | 413 | 导入文件超过大小或行数上限 |
| `IMPORT_NOT_READY` | 409 | 对还没分析完、已丢弃、已过期的导入提交 |
| `IMPORT_INVALID` | 422 | 映射本身不成立：新表没指定主字段、同一字段对了两列、对到了只读 / 附件 / 按钮字段 |
| `EXPORT_TOO_LARGE` | 413 | 同步导出超过 1 万行；`details`：`{"rows": 23456, "limit": 10000}` |
| （.ics） | 413 | 同上；单个 92 天窗口超过 5000 个事件时 `details` 为 `{"from": "2026-03-01", "to": "2026-06-01", "limit": 5000, "reason": "window"}`，见 §2.3 |
| `EXPORT_NOT_READY` | 409 | 导出还没做完就要下载文件 |
| `FILE_TOO_LARGE` | 413 | 附件超过单文件上限 |
| `FILE_TYPE_BLOCKED` | 415 | 附件后缀在黑名单里（可执行 / 脚本 / 网页，见 §3.3） |
| `ATTACHMENT_LIMIT_EXCEEDED` | 422 | 一个单元格超过 20 个文件 |
| `JOB_IN_PROGRESS` | 409 | 同一目标已有进行中的导入 / 导出 |
| `RESTORE_CONFLICT` | 409 | 要恢复的东西，它的上级还在回收站里（先恢复上级） |

已有的会用到：`VALIDATION_FAILED`（400，文件格式不对、CSV 一个字段都解析不出来）、`RESOURCE_NOT_FOUND`（404）、
`PAYLOAD_TOO_LARGE`（413，请求体超过 axum 的上限——上传接口单独放宽到附件上限）、`UNSUPPORTED_MEDIA_TYPE`（415，不是 multipart）。

### 0.5 文件都放在哪

- 新加一个小 crate `mt-storage`：一个 trait `Storage`（put / get / open / create / delete / size，见 §3.4）+ 一个实现 `LocalDir`。
  目录由 `MT_STORAGE_DIR` 指定（默认 `./data/storage`，容器里是 `/data/storage` 卷）。
  mt-api（上传、下载、同步导出）和 mt-worker（异步任务、清理）都用它；将来换 S3 只加一个实现。
- 目录布局：`files/ab/cd/<文件 id>`（原文件，不带后缀名）、`imports/<任务 id>/source`、`exports/<任务 id>.csv|xlsx`。
- **二进制永远不进数据库**（技术方案 D14）。库里的 `mt_meta.file` 只有元数据。

## 1. 导入

两步走：先上传并**分析**（服务端把每一列看成什么类型、给建议），人在界面上确认**映射**，再**提交**。
这样导入逻辑简单（不用边解析边猜），界面上也能「先看后写」。

### 1.1 上传并分析

`POST /api/v1/imports`（multipart；editor）

| 字段 | 说明 |
|---|---|
| `file` | CSV / TSV / XLSX。CSV：编码自动识别（UTF-8 优先，带不带 BOM 都行；不是合法 UTF-8 就按 GB18030 解），分隔符自动识别（逗号 / 制表 / 分号，按表头和前 10 条非空记录的列数一致性判断，忽略引号内的分隔符和换行），第一个非空行是表头 |
| `delimiter` | 可选。CSV / TSV 文本可以指定逗号、制表符或分号。预览和实际写入沿用分析时的分隔符 |
| `baseId` | 导到哪个 Base（新表建在这里；已有的表也必须属于它） |

→ 201 `ImportJob`，`status = "analyzed"`：

```json
{
  "id": "…", "baseId": "…", "requestedBy": { "id": "…", "name": "阿明" },
  "fileName": "银行流水.csv", "size": 20480, "encoding": "utf-8", "delimiter": ",",
  "status": "analyzed", "syncRows": 10000,
  "sheets": [
    { "index": 0, "name": "Sheet1", "rows": 1234,
      "columns": [
        { "index": 0, "name": "日期", "suggestedType": "date", "sample": ["2026-01-02", "2026-01-03"], "distinct": 120, "suggestedChoices": [] },
        { "index": 2, "name": "状态", "suggestedType": "singleSelect", "sample": ["已支付", "待付"], "distinct": 3, "suggestedChoices": ["已支付", "待付", "已退"] }
      ] }
  ],
  "progress": null, "result": null, "error": null,
  "createdAt": "…", "finishedAt": null, "expiresAt": "…（24 小时后）"
}
```

- CSV / TSV 永远只有一个 sheet（`name` 取文件名去掉后缀）；XLSX 列出**全部** sheet（空 sheet 也列，`rows: 0`）。
- 表头重名自动变成 `日期 (2)`；空的叫 `列 N`。
- **类型推断**（每个 sheet 采样前 200 个非空值）：

| 看上去是 | 建议 | 判定 |
|---|---|---|
| 全是空 | singleLineText | — |
| 都能解析成数字（允许千分位逗号、货币符号） | number | 有小数 → precision 取最多的小数位（≤ 8），否则 0 |
| 都是 true / false / 是 / 否 / 1 / 0 / ✓ / ✗ | checkbox | — |
| 都是 `YYYY-MM-DD` / `YYYY/M/D` / `YYYY.M.D` | date | — |
| 都是 ISO 时间或 `YYYY-MM-DD HH:mm` | dateTime | — |
| 文本，且不同值 ≤ 30 个、行数 ≥ 20、确有重复 | singleSelect | `suggestedChoices` 按出现次数排序，最多 50 个。整列全不一样（不同值 = 行数）更像标题 / 编号，只当文本 |
| 其它 | singleLineText | — |

  建议只是建议：界面默认用建议的类型，人可以改。多选不自动建议（拆分符有歧义），要人选。
- 文件解析失败（不是合法的 CSV / XLSX、一个字段都没有）→ 400 `VALIDATION_FAILED`，临时文件即删。
- 同一个 Base 同时只能有 1 个未完成的导入（analyzed / queued / running）→ 409 `JOB_IN_PROGRESS`，`details` 带那个任务的 id。

### 1.2 提交

`POST /api/v1/imports/{id}/commit`（editor）

```json
{
  "onError": "skip",
  "newChoices": true,
  "newLinkedRecords": false,
  "timeZone": "Asia/Shanghai",
  "targets": [
    {
      "sheet": 0,
      "tableId": null,
      "newTable": { "name": "流水" },
      "mapping": [
        { "column": 0, "to": { "newField": { "name": "日期", "type": "date" } } },
        { "column": 1, "to": { "newField": { "name": "标题", "type": "singleLineText", "isPrimary": true } } },
        { "column": 2, "to": { "fieldId": "…" } },
        { "column": 3, "to": null }
      ]
    }
  ]
}
```

| 项 | 说明 |
|---|---|
| `targets` | 每个 = 一个 sheet 进一张表。`tableId` 有值 = 追加到已有表（`newTable` 忽略）；否则新建，名字取 `newTable.name`（同一 Base 内重名 → 400 `VALIDATION_FAILED`） |
| `mapping` | `column` 是分析结果里的列下标。`to` 三选一：对到已有字段（`fieldId`）、新建字段（`newField`：`name` / `type` / `options`，可选 `isPrimary` / `isRequired`）、跳过（null）。没提到的列 = 跳过 |
| 多个 sheet 导进同一张表 | 同一个 `tableId` 出现多次时，各目标的 `newField` **同名就是同一个字段**（只建一次，所有 sheet 的列都对到它，类型以第一个建它的为准）。多个 sheet 导进同一张表 = 数据同类，一律复用、不再另建一列。类型不一致由前端先问用户（见 §6 导入向导），用户选「另建一列」时前端把名字改掉再提交，接口这边只管名字。同一个目标里两列同名仍是 `field_twice`。新建表的目标各自独立，不跨 sheet 合并 |
| `isPrimary` | 新表时**必须恰好有一列**是 `isPrimary: true` 且类型 singleLineText；已有表时不能出现（`unexpected_primary`）；新字段名和表里已有字段重复也算 `field_twice`（表里已有 = 该对到它，不是再建一个同名的） |
| 不能对的字段 | 只读、附件和派生字段不能映射。关联只能映射到已配置的字段，不能通过导入新建关联字段 |
| `newChoices` | 单选 / 多选遇到没有的选项：true（默认）= 自动新建选项；false = 这一行记错误并跳过 |
| `newLinkedRecords` | 默认 false。开启后，找不到的关联名称会在目标表新增记录，级联时填入上级关联。关闭时按错误行处理 |
| `onError` | `skip`（默认）= 出错的行跳过，其余照常；`abort` = 只要有错，这张表一行都不写（同一张表的所有 sheet 共用一个事务。只支持同步，超过同步上限时返回 422 IMPORT_INVALID，details.reason 为 abort_requires_sync。保留映射，用户可改选跳过错误行或拆分文件）。多个目标时出错之前已经写完的表不回滚，之后的目标不再处理 |
| `timeZone` | 解析没有时区的时间、Excel 日期时用，默认 Asia/Shanghai |

- 全部目标合计 ≤ `syncRows`（默认 1 万行，提交时以当前设置为准） → **同步**：200，`ImportJob` 里 `status = "done"`，`result` 直接带回来。
- 超过 → **异步**：202，`status = "queued"`；worker 每 1000 行一个事务，进度通过事件流和 `GET` 查。
  中途失败（源文件丢失、数据库连不上）→ `status = "failed"`，`error` 写明原因，已经写进去的块不回滚。
- 排队和执行中的导入导出持续占用名额，临时文件过期清理会跳过它们。执行方每 10 秒续约，worker 启动时及每 15 秒检查一次。连续 60 秒没有心跳的任务会标为失败，重新发起前应先核对已写入的记录和文件。
- 实现约定（验收时确认过的）：
   - 表和字段在**校验通过那一刻**就建好了（新表连同默认网格视图）；所以 `abort` 一行不写时表也已经在，`failed` 时也一样。新表名撞车会在校验阶段拦下，不会留半张表。
   - 出错的行跳过，但它「顺手」新建的选项保留（下一个同样的值就能对上）；`createdChoices` 照计。
   - 提交后 `ImportJob` 多出 `timeZone` / `onError` / `newChoices` / `newLinkedRecords`，`result` 在做完前是 null。
   - 同步选择 skip 时也按 1000 行一块提交。abort 时按目标表提交。
- `import_finished` 通知点开落到 Base 设置的「导入导出」页签，那里能看结果、下载错误清单。
- 提交前先整体校验映射 → 不成立 422 `IMPORT_INVALID`，`details`：`{"reason": "no_primary", "sheet": 0}`（`no_primary` / `two_primary` / `primary_not_text` / `field_twice` / `field_readonly` / `field_unknown` / `unexpected_primary`）；普通参数错（列下标越界、sheet 不存在、时区名不对）是 400 `VALIDATION_FAILED`，`details.field` 指到 `targets[0].sheet` / `mapping[].column` / `timeZone`。
- 任务不在 `analyzed` 或已过期 → 409 `IMPORT_NOT_READY`。

`ImportJob.result`：

```json
{
  "tables": [ { "tableId": "…", "name": "流水", "inserted": 1230, "skipped": 4, "rolledBack": 0, "createdFields": 3, "createdChoices": 2 } ],
  "errors": [ { "sheet": 0, "row": 17, "column": "金额", "reason": "不是数字：abc", "raw": "abc" } ],
  "errorsTruncated": false
}
```

- `tables` 按输入目标返回。同表可有多项，界面按 tableId 合并各项计数。rolledBack 为随事务回滚的已写行数，不计入 inserted 或 skipped。
- `errors` 最多列前 100 条，多了 `errorsTruncated: true`。`row` 是文件里的行号（表头算第 1 行）。
- 新建表时自动带上默认的网格视图（和手工建表一样）。

### 1.3 查询、丢弃、列表

| 接口 | 至少 | 说明 |
|---|---|---|
| `GET /api/v1/imports/{id}` | viewer | `ImportJob`（进行中带 `progress: {"processed": 3000, "total": 12340}`） |
| `DELETE /api/v1/imports/{id}` | editor | → 204。附加查询参数 `onlyAnalyzed=true` 时只丢弃 analyzed，其他状态不变。默认情况下 analyzed = 丢弃（删临时文件、删任务行）；queued = 取消并删临时文件；running = 请求停止（当前这一块写完就停，状态变 `discarded`，最终进度含当前批次的已处理行数，临时文件由执行方删）；其余（done / failed / cancelled / discarded）= 删临时文件，任务行留着当日志（`fileDeletedAt` 有值） |
| `GET /api/v1/bases/{baseId}/jobs?limit=50` | viewer | 这个 Base 最近的导入 + 导出任务，新的在前：`{"items": [ImportJob \| ExportJob …]}`，每项多一个 `jobType: "import" \| "export"` |

### 1.4 单元格怎么转（导入导出共用一套）

导出的 CSV 再导入到同一张表、列对到原来的字段，值必须一致——所以两边用同一张表：

| 字段类型 | CSV / XLSX 里长这样 | 导入时怎么读 |
|---|---|---|
| singleLineText / longText | 原文（CSV 按 RFC 4180 转义，换行引号都保留） | 保留首尾空白、缩进和换行。XLSX 内的回车转义只解码一次，字面量 `_x000D_` 原样保留 |
| number | `12.5`、`-3`、`300`（不带千分位，不带货币符号；导出原值，仅在小数位不足 precision 时补零——0.125 precision=1 导出 `0.125`、300 precision=2 导出 `300.00`，不按显示精度舍入） | 去掉首尾空白、千分位逗号、¥ ￥ $ € £；剩下的不是数字 → 这一行记错误 |
| checkbox | `true` / `false` | true / false / 1 / 0 / 是 / 否 / ✓ / ✗；其它 → 错误 |
| date | `2026-01-02` | `YYYY-MM-DD` / `YYYY/M/D` / `YYYY.M.D`；日历上不存在的日期 → 错误 |
| dateTime | `2026-01-02T03:04:05.000Z` | ISO（带 Z 或偏移）；`YYYY-MM-DD HH:mm[:ss]` 按 `timeZone` 当本地时间；XLSX 里日期格式的数值单元格按 Excel 序列数（起点 1899-12-30）也按 `timeZone` |
| singleSelect | 选项名 | 名字精确匹配（去首尾空白）；没有的看 `newChoices` |
| multiSelect | 通常为「已支付, 已报销」。标签含分隔符、以左方括号开头或组合后与已有标签同名时写为 JSON 字符串数组，如 `["a,b","甲"]` | 先匹配已有整格标签，再解析 JSON 标签数组，最后按逗号、中文逗号、顿号或竖线拆分。同一格内重复标签只建一次 |
| autoNumber / createdAt / updatedAt | 导出有值 | 不导入（映射时置灰；导入后自动编号重新排） |
| attachment | 文件名，`发票.jpg, 合同.pdf` | 不导入 |
| button | 空 | 不导入 |
| link | 单条为目标记录的主字段名称。多条、含分隔符或保留前缀的名称写成带版本前缀的 JSON 字符串数组，如 `mtable:links:v1:["甲, 乙","丙"]` | 在目标表精确匹配名称，转换为记录 ID。级联字段先解析本行上级关联，再匹配与上级有交集的目标记录 |
| rollup / conditionalRollup | 计算结果 | 不导入 |

- 空单元格 = 空（null）。写入前的校验和平时的写接口**完全一样**（必填、唯一、精度、选项存在、FK……）：不过的行记错误，`reason` 就是那条校验的原话（如「必填字段为空」「与现有记录重复」）。邮箱 / 网址 / 电话格式的单行文本也在这里校验（[M1 第 5 批增补](API-M1.md#第-5-批增补2026-12-25)）：`reason` 不带原值，`raw` 仍回显单元格；电话列的前导零与加号按文本原样入库。
- 导出的 `mtable:links:v1:` 数组按名称原样匹配，不再拆分。每格最多解析 10,000 个名称。匹配方式唯一后，按首次出现的顺序去重，多关联每格最多写入 1,000 条不同的记录。多条关联仍接受旧文件中的逗号、中文逗号、顿号或竖线分隔值。旧版导出的逗号加空格也可能属于名称。系统会检查连续片段能否组成完整匹配，例如「甲, 乙, 丙」可表示三条记录，也可表示「甲, 乙」和「丙」。存在多种匹配方式时，该行记错误。旧格式每格最多检查 32 段、合计 128 KiB 的候选文本，超出或有歧义时请核对后使用带前缀的数组。筛选范围内同名记录不唯一也记错误。开启 `newLinkedRecords` 时，缺失记录按名称新增并填写级联上级；自动编号主字段不能按指定编号新增。目标表必填、唯一性和权限校验照常执行，行失败时该行新增的关联记录一起回滚。各目标的 `createdLinkedRecords` 统计成功新增数。映射级联字段时必须同时映射上级字段。多表导入先写被引用的表，表间循环依赖需分次导入。
- CSV 文件本身：UTF-8 **带 BOM**、CRLF 换行（Excel 直接双击打开不乱码）；XLSX：一个 sheet、第一行表头、数字是数值单元格、其它都是文本、日期时间也是 ISO 文本（不转成 Excel 日期，免得时区打架）。
- 列的顺序：视图的 `fieldOrder`（只导可见字段时）或字段 `position`（导全部时）；表头是字段名。

### 1.5 事件与通知

- `jobs.changed`：`{"type": "jobs.changed", "jobType": "import", "jobId": "…", "baseId": "…", "status": "running", "progress": {"processed": 3000, "total": 12340}}`。
  状态每变一次推一帧，进度每块（1000 行）推一帧。导出同。
- 异步导入做完 → 给提交人发一条站内通知，`kind = "import_finished"`，标题「导入完成：银行流水.csv」，
  正文「流水：导入 1230 行，跳过 4 行」（`baseId` 有，`tableId` / `recordId` 为 null）。多张表用「；」接。失败也发：「导入失败：…」。同步导入不发；被取消的不发。
- 实时信号总线只对 `baseId` 过滤（和别的事件一样）：在这个 Base 里的人都能看到进度条。

## 2. 导出

### 2.1 发起

`POST /api/v1/views/{viewId}/export`（viewer）

```json
{ "format": "csv", "fields": "visible", "filter": null, "sort": null, "timeZone": "Asia/Shanghai", "async": false }
```

| 项 | 说明 |
|---|---|
| `format` | `csv`（P0 同步 + 异步）、`xlsx`（只有异步；传 `async: false` 也按异步走，返回 202）或 `ics`（只有日历视图；同步 + 异步，见 §2.3） |
| `fields` | `visible`（默认，视图里可见的字段，按 `fieldOrder`）或 `all`（全部未删除字段，按 `position`）。无论哪种，都只含请求人看得见的 |
| `filter` / `sort` | 不传 = 用视图保存的；传 = 用传的（工具栏上临时加的筛选排序就是这样带过来的）；传 null / [] = 明确不用 |
| `timeZone` | 相对日期（今天 / 本月）按哪个时区算，默认 Asia/Shanghai |
| `async` | false（默认）：≤ 1 万行直接回文件；true：一定走后台 |

- **同步**：命中 ≤ 1 万行 → 直接回文件流：
  `Content-Type: text/csv; charset=utf-8`、`Content-Disposition: attachment; filename*=UTF-8''流水-表格-20261211.csv`、
  `X-Export-Rows: 123`、`X-Export-Job: <任务 id>`（同步导出也留一行任务，前端用它跳到任务页）。超过 → 413 `EXPORT_TOO_LARGE`（前端拿到后自动改异步再发一次，用户只看到「数据较多，转后台处理」）。
- **异步**：202 `ExportJob`：

```json
{
  "id": "…", "jobType": "export", "baseId": "…", "tableId": "…", "viewId": "…",
  "format": "csv", "fields": "visible", "fileName": "流水-表格-20261211.csv",
  "requestedBy": { "id": "…", "name": "阿明" },
  "status": "queued", "rows": null, "progress": null, "size": null, "error": null,
  "createdAt": "…", "finishedAt": null, "expiresAt": "…（7 天后）"
}
```

  `status`：`queued` → `running` → `done` / `failed`。`done` 时 `rows` / `size` 有值。
  文件不在了（到期自动删，或用户点了「删文件」）时多一个 `fileDeletedAt`；任务行本身留着当日志（保留期 `MT_JOB_RETENTION_DAYS`，默认 365 天），所以列表里做完的行不会「消失」，只是不能再下载。
  超过 100 万行、或查询报错 → `failed`，`error` 写原因。
- 同一个视图同时最多 2 个进行中的导出 → 409 `JOB_IN_PROGRESS`。
- 行的顺序 = 视图的排序（或传进来的），没有排序按 `position` 再 `id`——和界面上一致。

### 2.2 查询、下载、取消

| 接口 | 至少 | 说明 |
|---|---|---|
| `GET /api/v1/exports/{id}` | viewer | `ExportJob` |
| `GET /api/v1/exports/{id}/file` | viewer | 导出文件（只在 `done` 时；否则 409 `EXPORT_NOT_READY`）。请求人必须是这个 Base 的成员——文件在 Base 的回收站里被删掉后 404 |
| `DELETE /api/v1/exports/{id}` | editor | → 204。queued / running = 取消；done = 删文件（行留着，多出 `fileDeletedAt`）；其余状态什么都不做 |

- 异步导出做完 → 给发起人发站内通知，`kind = "export_ready"`，标题「导出完成：流水-表格-20261211.csv」，正文「1234 行 · 186 KB」，
  点开落到 Base 设置的「导入导出」页签（`baseId` 有，`tableId` / `recordId` 为 null）。同步导出不发通知。
- **导出任务行本身就是日志**（谁、什么时候、哪个视图、多少行、成没成）：文件 7 天后过期删除，任务行留着（`MT_JOB_RETENTION_DAYS`，默认 365 天），
  「导入导出」页签里能翻历史。事件流只记记录的增删改（`op` 的约束就那三个），导出不往里塞。

### 2.3 日历导出 .ics（X1）

`POST /api/v1/views/{viewId}/export`，`format: "ics"`（viewer）：只接受 `calendar` 视图，把当前缩窄筛选范围内的事件一次性导成静态 `.ics`（可导入 Outlook / Apple 日历 / Google 日历），不生成长期订阅地址。设计见 [11 §X1](实施方案/11-导入导出与接口文档.md#x1)。

```json
{ "format": "ics", "from": "2026-12-01", "to": "2026-12-31", "timeZone": "Asia/Shanghai", "filter": null, "async": false }
```

| 项 | 说明 |
|---|---|
| `from` / `to` | 必填，`YYYY-MM-DD`，闭区间（按 `timeZone` 的日历日算）；`to` 不能早于 `from`；一次最多 3680 天（40 个 92 天窗口，约 10 年） |
| `timeZone` | 带时间的事件按它换成 UTC；默认 Asia/Shanghai |
| `filter` | 与 CSV 一样：不传 = 视图保存的，传 = 用传的，传 null = 不用。`sort` / `fields` 不参与：事件顺序由时间定，输出固定只有标题和起止 |
| 起止与标题 | 起止取视图配置的 `startFieldId`（必有）与 `endFieldId`（可无，与 `POST /views/{id}/events` 同一套日期映射）；标题取 `titleFieldIds`（非空时），否则 `displayFieldId`，否则主字段 |
| `async` | false（默认）：同步回文件；true：走后台任务。两种都留一行任务 |

- **权限**：与 `POST /views/{id}/events` 同一份 Scope（行 / 列权限）。开始日期字段、配置了的结束日期字段不在请求人可见范围内，或多个标题字段一个都不可见 → 400 `VALIDATION_FAILED`（`details.field = "format"`），不会导出一份起止或标题悄悄少了的日历；多个标题字段任一可见即可导，标题只由可见的那几列拼成；标题为空的事件跳过并计数。同步与异步都在建任务那一刻校验。
- **同步响应**：`Content-Type: text/calendar; charset=utf-8`、`Content-Disposition: attachment; filename*=UTF-8''日程-日程日历-20261225.ics`、`X-Export-Rows: 3`（实际写入的事件数）、`X-Export-Skipped: 1`（只在 > 0 时有：标题为空的事件数）、`X-Export-Job: <任务 id>`。
- **异步**：202 `ExportJob`，`format: "ics"`、`fileName: "日程-日程日历-20261225.ics"`，`detail.range = { "from": "2026-12-01", "to": "2026-12-31" }`；做完后 `rows` = 写入的事件数、`detail.skipped = { "noTitle": 1 }`；`progress.processed` = 已写入 + 已跳过（`total` 为 null）。做完的通知正文「3 个事件 · 1 KB，跳过 1 条（标题不可见或为空）」。
- **上限（只报错，不截断）**：
  - 按 92 天窗口逐段读（窗口含两端），事件按 `recordId` 去重，跨窗口的事件只出一个 VEVENT；单个窗口超过 5000 个事件（与 events 接口单次上限一致）→ 413 `EXPORT_TOO_LARGE`，`details = { "from": "2026-03-01", "to": "2026-06-01", "limit": 5000, "reason": "window" }`，前端直接提示「… 之间超过 5000 个事件，请缩小区间或加筛选后再导出」，不转后台；
  - 总数超过 `MT_EXPORT_SYNC_ROWS`（默认 1 万，同步）→ 413 `EXPORT_TOO_LARGE`，`details = { "rows": 12345, "limit": 10000 }`，前端自动改异步再发；异步超过 `MT_EXPORT_MAX_ROWS`（默认 100 万）→ 任务 `failed`；
  - 窗口内命中数到达上限时查询会标记 `truncated`，按上一条报错而不是只导前 5000 个。
- **校验失败**（400 `VALIDATION_FAILED`）的 `details.field`：`format`（非日历视图「只有日历视图能导出 .ics」；字段不可见「开始日期字段不在可见范围内，无法导出日历」/「结束日期字段不在可见范围内，无法导出日历」/「标题字段不在可见范围内，无法导出日历」）、`from` / `to`（缺省「导出 .ics 需要指定开始日期 / 结束日期」、格式「日期格式应为 YYYY-MM-DD」、颠倒「不能早于 from」、超长「一次最多导出 3680 天（约 10 年）」）、`config.startFieldId`（「日历视图没有配置开始字段」）。建任务后视图被改成非日历 → 任务 `failed`「视图已不是日历视图，无法导出 .ics」（错误码同为本行的 `VALIDATION_FAILED`，不是 404；同步导出直接回 400）；视图被删 → `failed`。
- **下载**：`GET /exports/{id}/file` 同 §2.2；行 / 列权限撤销后旧文件 403（既有规则，.ics 同样覆盖）。

文件内容（RFC 5545）：

- `BEGIN:VCALENDAR` / `VERSION:2.0` / `PRODID:-//mtable//Calendar Export//CN` / `CALSCALE:GREGORIAN` / `X-WR-CALNAME:<视图名>`；没有 `METHOD`（一次性文件，不是订阅）。
- 每个事件一个 `VEVENT`：`UID:<recordId>@mtable`（不含时间戳，重复导出不变）、`DTSTAMP:<导出时刻 UTC>`、`SUMMARY:<标题>`，起止：
  - 全天（日期字段）：`DTSTART;VALUE=DATE:20261231`、`DTEND;VALUE=DATE:20270101`（次日排他）；没有结束字段 = 只有一天，`DTEND` 为开始次日；次日的年份超出 4 位（9999-12-31 及之后）就不出 `DTEND`；
  - 带时间：`DTSTART:20261231T010000Z`（按 `timeZone` 转 UTC，上海上午 9 点 → 01:00Z）；结束早于或等于开始不出 `DTEND`，没有结束字段也不出；
  - 开始是日期、结束是时间：`DTEND;VALUE=DATE` = 结束所在日（不早于开始日）的次日；开始是时间、结束是日期：`DTEND` = 结束日的下一本地日 0 点（UTC），不晚于开始则不出。
- 文本转义：`\` `;` `,` 前加反斜杠，换行 → `\n`；回车、DEL 与 C0 / C1 控制字符去掉（制表符保留）。每行 CRLF，超过 75 octets 处折行（CRLF + 一个空格），不在 UTF-8 多字节字符中间断开。
- 只有 `SUMMARY` 与起止：不带整行备注、描述、地点、附件。

**实施偏差**（相对 11 §X1 设计稿，按本节实现）　① 「隐藏标题」选了拒绝：标题字段不可见时整个请求 400，而不是跳过事件；标题为空的事件才跳过并计入 `skipped.noTitle`。② 「单窗口条数上限」定为每窗口 5000，超出报错不截断；总上限沿用导出的 `MT_EXPORT_SYNC_ROWS` / `MT_EXPORT_MAX_ROWS`；3680 天 = 40 个窗口 × 92 天。③ 没有新增第三方依赖：编码器在 [mt-core/src/ics.rs](../crates/mt-core/src/ics.rs) 手写（时区换算复用 chrono-tz），测试与 e2e 各自带一个最小 RFC 5545 解析器读回。④ 前端在工具栏「导出」面板里就地选区间（默认当前可见段，两个日期输入框，颠倒时就地提示），提交后提示「已导出 N 个事件，跳过 M 条（标题不可见或为空）」；任务页按「个事件」计、显示区间与跳过条数。⑤ `GET /exports/{id}` 的 `ExportJob` 多两个可选键 `range` / `skipped`（只在 .ics 任务上有），CSV / XLSX 不变。⑥ 没有在真实日历客户端里导入联验，用独立解析器读回代替（见 11 #x1-record 已知限制）。⑦ 复审（review-x1）后补齐：配置了的结束日期字段不可见同样 400（不导出起止缺一半的日历）；多个标题字段任一可见即可导；全天结束日的次日超出 4 位年份时省略 `DTEND`；建任务后视图改成非日历的错误码从 `RESOURCE_NOT_FOUND` 改为 `VALIDATION_FAILED`。

**回退**　没有独立开关：.ics 是 `ExportFormat` 的一支。回退 = 前端不再给 .ics 选项（或服务端把 `format: "ics"` 判为 400），旧任务行照常保留，未过期产物仍按 §2.2 规则受控下载（权限撤销即 403），也可 `DELETE /exports/{id}` 主动删文件。CSV / XLSX 不受影响。

## 3. 附件

### 3.1 字段类型 attachment

```json
{ "type": "attachment", "options": {} }
```

单元格的值是**文件清单**（数组，顺序就是显示顺序）：

```json
[
  { "id": "…", "name": "发票.jpg", "size": 12345, "mimeType": "image/jpeg", "width": 800, "height": 600, "uploadedBy": "…", "uploadedAt": "…" },
  { "id": "…", "name": "合同.pdf", "size": 204800, "mimeType": "application/pdf", "width": null, "height": null, "uploadedBy": "…", "uploadedAt": "…" }
]
```

- 可写；空 = `null` 或 `[]`。一个单元格最多 20 个。
- **不是主字段**（主字段只能 singleLineText），不参与筛选 / 排序 / 分组 / 汇总；汇总里可以数「数量」和「总大小」（P1，接口形状先留 `{"op": "count"} / {"op": "size"}`）。
- 筛选只支持「有 / 没有附件」「文件名包含」（P1，先不做）。
- 变更历史里显示清单的摘要：「2 个文件：发票.jpg、合同.pdf」（服务端存的前后值就是上面的数组，前端按类型渲染）。

### 3.2 上传与读取

| 接口 | 至少 | 说明 |
|---|---|---|
| `POST /api/v1/tables/{tableId}/files` | editor | multipart，字段名 `file`，一次一个 → 201 文件清单里的一项（`id` 是 UUIDv7）。文件先落盘、登记 `mt_meta.file`，此时**还没挂在任何记录上** |
| （写记录） | editor | 把清单写进单元格，走平时的 `PATCH /records/{id}` / bulk：`{"data": {"<附件字段 id>": [ {"id": "…"}, {…} ]}}`。客户端**只需要给 id**，服务端按登记把名字、大小、宽高等补成正本再存。服务端校验见下 |
| `GET /api/v1/files/{fileId}` | viewer | 文件内容。图片和 PDF `Content-Disposition: inline`，其它 `attachment`；带 `X-Content-Type-Options: nosniff`、`Cache-Control: private, no-store` |

- 上传时就能拿到的东西都登记：名字（取客户端文件名，去掉路径，截到 255 字）、大小、MIME（先信客户端的，再按文件头纠正常见的几种：JPEG / PNG / GIF / WebP / PDF / ZIP）、
  图片的宽高（只认 JPEG / PNG / GIF / WebP，读文件头）、SHA-256、谁传的、属于哪张表。
- **写进单元格时的校验**（每个文件 id）：在这张表里（`table_id` 相同）、没被删、**没挂在别的记录上**。不满足 → 400 `VALIDATION_FAILED`（和别的写错误一样，
  message 是 `data.<字段 id>：<字段名>：…`）、`details.field` 是 `data.<字段 id>`、`details.fileId` 是那个文件、`details.reason = "file_unknown" / "file_in_use"`。
  同一条记录的两个格子放同一个文件 → 报在第二个格子上。挂到这条记录上后，`file.attached_record_id` 就写成它；
  从这一格拿掉的文件，这一列清空。**一个文件同一时间只属于一个单元格**（复制 / 拖动单元格时不带附件）。
  改记录的别的字段不影响已经挂着的附件；记录进回收站也不动（恢复后附件还在）。
- 超过 20 个 → 422 `ATTACHMENT_LIMIT_EXCEEDED`。
- 读文件：请求人得能读这张表（表在回收站里 = 404）；文件软删后也是 404。
- 附件字段不能筛选、排序、分组、汇总（和按钮字段一样报 400），不能当主字段，不进对外表单，自动化也不能往里写。
- **不需要「删文件」接口**：从单元格里拿掉就完事。上传了却没用上的、拿掉之后没人引用的，worker 在 **24 小时后**软删，30 天后物理删除
  （`attached_record_id` 为空且创建超过 24 小时，或指向的记录已经不存在）。表 / Base 被彻底删除时，它们下面的文件直接软删。

### 3.3 挡掉的东西

- 后缀黑名单（不分大小写）：`exe bat cmd com msi scr pif jar sh php pl cgi dll so html htm xhtml` → 415 `FILE_TYPE_BLOCKED`。
  理由：附件是给人下载的，不能变成「点一下就执行」。
- 超过单文件上限 → 413 `FILE_TOO_LARGE`（请求体上限单独放到 `general.maxUploadBytes` + 1 MB 的表头余量）。
- 病毒扫描不做（如有需要可在 worker 中处理）。

### 3.4 存储后端

```rust
// crates/mt-storage：方法返回装箱的 Future，所以能当 Arc<dyn Storage> 用（mt-api 与 mt-worker 共享同一个实例）。
// 出错统一是 AppError(STORAGE_UNAVAILABLE, 503, 可重试)。
pub type BoxReader = Box<dyn AsyncRead + Unpin + Send>;
pub type BoxWriter = Box<dyn AsyncWrite + Unpin + Send>;
pub trait Storage: Send + Sync {
    fn put<'a>(&'a self, key: &'a str, bytes: Bytes) -> BoxFut<'a, Result<(), AppError>>;
    fn get<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<Bytes>, AppError>>;
    /// 下载走流，不整个读进内存；不存在返回 None
    fn open<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<BoxReader>, AppError>>;
    /// 覆盖写：边算边落盘（导出每页写一次），写完要 flush + shutdown；父目录自动建
    fn create<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<BoxWriter, AppError>>;
    /// 不存在也算成功
    fn delete<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<(), AppError>>;
    fn size<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<u64>, AppError>>;
}
```

- `LocalDir`：同步导出、下载直接读盘；key 就是相对路径。
- S3：已实现，见 [API-M9 §4](API-M9.md)——同一个 trait（`crates/mt-storage/src/s3.rs`，object_store），`open` 仍是流式读（不换预签名 URL，
  下载统一走后端鉴权）；trait 多了 `list`（迁移 / 清理用）和 `describe`（启动日志与设置页展示）。后端在页面「系统设置 → 存储」里切换。
- 库里的表（迁移 0011）：

```sql
mt_meta.file(id uuid pk, base_id uuid, table_id uuid, name text, size bigint, mime_type text,
             width int null, height int null, sha256 bytea, storage_key text,
             attached_record_id uuid null, created_by uuid, created_at timestamptz,
             deleted_at timestamptz null)
```

## 4. 回收站

所有删除本来就是软删除（`deleted_at`），回收站只是把它们**列出来、能恢复、到期清掉**。

### 4.1 列表

`GET /api/v1/trash?baseId=&kind=&limit=&cursor=`（viewer）

- 不带 `baseId`：**工作台的回收站**，只有被删的 Base。
- 带 `baseId`：这个 Base 里被删的表 / 字段 / 视图 / 记录（`kind` 可选过滤）。Base 自己在回收站里时列不出它的内容（404，和别的一致）。

```json
{ "items": [
  { "kind": "table", "id": "…", "name": "流水", "baseId": "…", "tableId": "…", "deletedAt": "…", "deletedBy": { "id": "…", "name": "阿明" },
    "expiresAt": "…", "children": { "records": 123, "fields": 5, "views": 2 } },
  { "kind": "record", "id": "…", "name": "换厨房水龙头", "baseId": "…", "tableId": "…", "deletedAt": "…", "deletedBy": null, "expiresAt": "…", "children": null }
], "page": { "limit": 50, "nextCursor": null } }
```

- 新的在前。`name`：记录取主字段的值（数据还在），别的取原来的名字。
- `deletedBy`：谁删的（`{ id, kind, name }`；迁移 0013 给 base / table_def / field / view_def / record 各加一列 `deleted_by`，老数据是 null → 界面显示「—」）。
- `children`：表 = 删表时还活着的记录数 + 跟着一起软删的字段数 / 视图数；Base = 表数 + 上述三样合计；字段 / 视图 / 记录没有（`null`）。
- **表进了回收站，它下面更早单独删掉的字段 / 视图不再单列**（算作表的孩子，从表的那一行的 `children` 里看）；单独删的记录才单列。
- 仪表盘、自动化、Webhook 不单列：跟着 Base / 表一起恢复。
- 路径和参数上的类型名都是小写：`base` / `table` / `field` / `view` / `record`；`kind` / `id` 不合法 → 400 `VALIDATION_FAILED`（`details.field`）。

### 4.2 恢复

`POST /api/v1/trash/{kind}/{id}/restore`（editor）→ 200

```json
{ "kind": "table", "id": "…", "name": "流水 (恢复)", "restored": [ { "kind": "field", "id": "…" }, { "kind": "view", "id": "…" }, { "kind": "record", "id": "…" } ] }
```

- **原 id 原位置**：只是把 `deleted_at` 清掉，`position` 不变，记录的值一个不动（删字段不会动记录里的数据，所以恢复字段，值就都回来了）。
  **一个例外**：删字段时各个视图里它的列配置（顺序 / 列宽 / 显隐 / 筛选排序里的引用）已经清掉了（不然视图会指向一个不存在的字段），
  所以恢复出来的字段排在每个视图可见列的**最后**、默认宽度。要连列配置一起恢复是 P1（删时存快照）。
- **连带恢复**：恢复表 → 它下面「跟着一起被删的」字段 / 视图 / Webhook / 自动化（`deleted_at` 不早于表的）一起回来；
  恢复 Base → 表、仪表盘同理。更早单独删掉的留在回收站里。恢复出来的自动化保持删除前的启停状态（发布着的会继续跑）。
- **重名自动改名**：同一张表里已有同名字段 / 视图、同一个 Base 里已有同名表、工作台里已有同名 Base → 恢复出来的叫 `xxx (恢复)`（再撞就 `xxx (恢复) 2`），`name` 返回新名字；字段在表里的位置不变（原 position）。
- `restored` 只列字段 / 视图 / 表（Base 恢复时）；记录是整表恢复的，不逐条列。
- 记录恢复时 `version + 1`、`updated_by` = 恢复人（别人那边开着这条记录的编辑器会被 409 挡住，不会覆盖）。
- **上级还在回收站里**（字段所在的表、视图所在的表、记录所在的表、表所在的 Base）→ 409 `RESTORE_CONFLICT`，`message`「先恢复它所在的表」。
- 不在回收站里（从没删过 / 已经恢复 / 已过期清掉）→ 404。
- 恢复后推和「新建」一样的事件（`bases.changed` / `tables.changed` / `records.changed`，带 id），各视图照常软重取。

### 4.3 彻底删除

`DELETE /api/v1/trash/{kind}/{id}`（admin，只认会话）→ 204。只能对**已经在回收站里**的东西做（没删过的 404，要先走正常的删除）。

| kind | 连带 |
|---|---|
| record | 这一行（硬删）、它的变更历史、评论、关注、通知里的引用 |
| field | 这一行。记录里这个 key 的值留着不清（没人读得到，清一遍全表不划算） |
| view | 这一行；分享链接立即失效；导出任务里的 `viewId` 置空 |
| table | 字段、视图、记录（同上）、Webhook（含投递日志）、自动化与运行日志、仪表盘里引用它的组件、这张表的文件（**连内容一起删**，行都没了没人再下载）；任务里的 `tableId` / `viewId` 置空，任务行留着当日志 |
| base | 全部表（同上）+ 仪表盘 + 文件（连内容）+ 自动化 / Webhook + 任务行与导出文件 + 这个 Base 的通知 |

- 文件内容在事务提交之后删，删失败只记日志（表 / Base 已经没了，不会留下悬空引用）。

### 4.4 到期清理

worker 每轮清理（10 分钟一次）顺带做：`deleted_at` 早于 `MT_TRASH_RETENTION_DAYS`（默认 30）天前的，按 **记录 → 字段 → 视图 → 表 → Base** 的顺序彻底删除（和 §4.3 同一套代码），每一类每轮最多 500 条；删失败的那一条记日志，下一轮再试。

## 5. 备份与恢复（运维约定，不做界面）

数据分两处：PostgreSQL（结构 + 记录 + 元数据）和附件目录。**一起备、一起还原**。

```sh
# 每天 03:10：库（两个 schema 一起）+ 附件目录
pg_dump --format=custom -n mt_meta -n mt_data "$DATABASE_URL" > /backup/mtable-$(date +%F).dump
tar -C /data -czf /backup/mtable-files-$(date +%F).tgz storage
# 保留 14 份
find /backup -name 'mtable-*' -mtime +14 -delete
```

- 导出的结果文件（`exports/`）和导入的临时文件（`imports/`）不用备。
- **恢复**：停应用 → 空库里先建两个 schema（`-n` 的 dump 不带 `CREATE SCHEMA`，这一步漏了会全部报「schema 不存在」）：
  ```sh
  psql "$DATABASE_URL" -c 'CREATE SCHEMA mt_meta' -c 'CREATE SCHEMA mt_data'
  docker cp /backup/mtable-2026-12-11.dump 容器:/tmp/d.dump
  docker exec 容器 pg_restore -d "$DATABASE_URL" --clean --if-exists -n mt_meta -n mt_data /tmp/d.dump
  ```
  （版本对不上时先起应用让它跑迁移，或恢复到和备份同版本的二进制）→ 解开附件目录到 `MT_STORAGE_DIR` → 起应用（`/readyz` 会校验迁移版本）。
  注意 `pg_restore` 的**位置参数是 dump 文件不是库名**，库名要走 `-d`；custom 格式不能从管道读，得先把文件放进容器（或挂载）。
- 建议每季度在独立环境执行一次恢复演练。2026-12-11 的测试库备份为 7.1 MB，恢复后的 7 个 Base 和 40100 条记录均与备份前一致。
- 整库快照一键导出 / 定时自动备份：P1（说明书 §2 的 Q&A 第 3 条）。

## 6. 给前端的约定

1. **入口**：
   - 表的工具栏：「导入」「导出」两个按钮（viewer 只看到「导出」）；网格、看板、日历、甘特四个视图都有（导出的是当前视图能看到的记录）。
   - Base 设置（新壳，`/:baseId/settings/:slug`）：`import-export`（任务列表：进行中的进度条、做完的下载 / 看结果）和 `trash`（回收站）。
     设置壳从 Base 侧栏的「⋯」菜单进；M2 / M3 里散落的 Webhook、自动化的入口**这次不搬**。
   - 工作台左栏底部：「回收站」（被删的 Base）。
2. **导入向导**（p15 的四步）：
   - ① 上传：拖拽或点选，限制写在旁边（50 MB；CSV / TSV / XLSX）。
   - ② 列映射：每个 sheet 一块，每列一行：列名 + 采样值 → 下拉「新建字段（类型可选）/ 对到已有字段 / 跳过」；
     类型默认取建议，单选 / 多选展开能看到将新建的选项；新表时有一列标着「主字段」（必选，只能单行文本）；XLSX 多 sheet 时每个 sheet 可以各自选「新建表 / 追加到已有表 / 不导」。
     只读 / 附件 / 按钮字段在下拉里置灰。
   - ③ 选项：出错怎么办（跳过 / 有错就不写）、没有的选项要不要自动新建、时间按哪个时区；有问题（新表没有主字段、两个字段对到同一列）在这一步列出来，「开始导入」置灰。
   - ④ 导入：同步的直接出结果；异步的留在页面上看进度，可以离开，做完有通知。
   - 结果页：每张表导入多少、跳过多少、回滚多少、新建了几个字段 / 选项；错误表格（行号 / 列 / 原值 / 原因，每次最多看 50 条）。
   - 落地时的约定（2026-12-11）：
     - 从某张表的工具栏点开，默认「导入到已有的表」且选的就是这张表，同名列自动对上；从 Base 设置点开默认新建表。
     - 「新建一张表 / 导入到已有的表」切换或换表时，映射跟着换：切到新表，已对上的字段变成同规格的新建字段（恰好留一个主字段）；换到别的表，同名字段自动对上。
     - 多个 sheet 导进同一张表、**同名列类型不一致**时（2026-12-13）：不替用户决定。映射页把冲突列成一条告警——「「一月」多行文本、「二月」数字 都叫「备注」，类型不一样」，给两个按钮：「合成一个字段（按第一个 sheet 的类型）」和每个后到 sheet 的「另建一列」。另建一列弹窗里名字由用户填（默认填 `备注 (二月)` 只是起点，可以改）。没处理之前「下一步」能点，但选项页会挂一条「…先定一下合不合并」，提交按钮置灰。冲突行的类型下面还有一句「和前面 sheet 的同名列类型不一样，待你定夺」。
     - 关闭未提交向导只丢弃分析中的任务（`DELETE /imports/{id}?onlyAnalyzed=true`）。提交后，完成、×、Esc 都只关闭结果页。取消任务请在「导入导出」列表操作。
     - 任务页里还没提交（`analyzed`）的导入有「继续」，点开回到映射这一步。
3. **导出**：工具栏按钮 → 小弹层：格式（CSV / XLSX）、字段范围（仅可见 / 全部）、「带上当前的筛选和排序」（默认勾）。
   超过 1 万行：拿到 413 后自动转异步，提示「数据较多，转后台处理，完成后通知你」，提示里直接能跳到任务页。
   下载用 `fetch` + blob（接口要 Cookie，`<a href>` 也行）。
   任务列表实时：订阅 `jobs.changed`，按 `baseId` 过滤；做完的行有「下载」「删文件」，删文件后行还在（显示「文件已删除」，`fileDeletedAt` 有值）。
   `export_ready` 通知点开落到 `/bases/:baseId/settings/import-export`。
4. **附件**（落地时的约定）：
   - 格子里只展示、不内联编辑（附件要选文件，格子放不下）：一排 28px 的小方块——图片是缩略图（`object-fit: cover`）、其它是图标，最多露 4 个，多出来 `+N`；看板卡片上最多 3 个。
   - 点：图片开灯箱（antd Image 的预览，同一格里的图片成组翻）、PDF 新标签直接看、其它下载（`download` 文件名）。缩略图和链接都走 `/api/v1/files/{id}`，同源带 Cookie。
   - 编辑在记录抽屉：附件字段是「已有的文件（每个可移除）+ 拖拽区」，「上传文件」或拖进来，多选就按顺序追加；上传用 XHR 带进度条；传完先追加进草稿，抽屉「保存」才写进记录（和别的字段一样走 `PATCH`，服务端校验）。
   - 过大 / 后缀被挡 / 超过 20 个 / 网络错：按错误码给中文提示（`FILE_TOO_LARGE`、`FILE_TYPE_BLOCKED`、`ATTACHMENT_LIMIT_EXCEEDED`、`NETWORK_ERROR`），后缀黑名单前端先挡一道。
   - 新建字段的抽屉里「附件」没有选项也没有必填开关；附件不进导入的映射目标、不进对外表单、自动化里不能赋值也不能当条件（界面上直接不列）。
5. **回收站**（落地时的约定）：
   - 两个页面：工作台 `/trash`（只有被删的 Base，工作台头部有「回收站」按钮进）；Base 设置 `/bases/:baseId/settings/trash`（Base 名旁「⋯」菜单进，和「导入导出」做成设置页里的两个页签）。
   - 列表行：类型徽标 + 名字（表 / Base 的行带「N 条记录 · N 个字段 · N 个视图」）、「谁删的 · 删除于 … · 剩 N 天」；操作：恢复（editor 以上）、彻底删除（admin 以上，弹窗里输入名字才能点）。
   - 恢复成功的提示带上结果；撞了重名（名字变成「xxx (恢复)」）会明说。列表订阅 `meta.changed` 的删除事件，别人删了东西这边自己出现。
   - 彻底删除二次确认：输入它的名字，一个字都不能差。
6. **mock**（`MT_MOCK=1`）：导出（同步 / 异步 + 通知，文件内容放内存，两种格式都写 CSV）、导入（multipart 解析、CSV / TSV 分析与类型推断、映射校验、同步 / 异步写入、`import_finished` 通知；XLSX 不解析，回 400 说明）已实现；附件（multipart 解析、按文件头认类型和尺寸、登记与挂载簿记、写记录时同样的校验；内容不存，图片下载给一张 1×1 图、其它给一行文本）已实现；回收站（删除时记一笔、列表 / 恢复连带 / 重名改名 / 冲突、彻底删除连带清评论关注历史；角色门从简）已实现。

## 7. 落地顺序与验收

| 片 | 内容 | 完成标志 |
|---|---|---|
| ~~M5-A 导出~~ ✅ 2026-12-11 | CSV / XLSX 写出、同步下载、异步任务（`mt_meta.job` 表，导入导出共用 + worker 认领）、下载、`export_ready` 通知、`jobs.changed`；前端：四个视图工具栏的「导出」、Base 设置壳 `/bases/:baseId/settings/import-export`（Base 名旁的「⋯」进）、任务列表与下载、通知落地；`mt-storage` crate 已建 | 1 万行内同步秒回（集成测试把上限调到 3 行验证 413 → 异步 → 做完 → 下载的行数对；真机冒烟与 e2e 的「导出」一步走通同步 CSV、异步 XLSX、任务页实时做完、通知落地、删文件后行还在）；「2 万行」在真库上没单独灌数据跑，路径与 3 行一致 |
| ~~M5-B 导入~~ ✅ 2026-12-11 | CSV / TSV / XLSX 解析（自己的 CSV 切分、calamine 读 XLSX、GB18030 兜底）、类型推断、映射校验、同步 / 异步提交（worker 认领 `import` 任务）、`import_finished` 通知、`GET/DELETE /imports/{id}`；前端：四个视图工具栏的「导入」（editor 才看到）、四步向导、Base 设置页的「导入」与任务页里的「继续」 | 集成测试 `tests/m5b_import.rs` 七段（分析、导到新表、映射校验、追加带错、abort 一行不写、异步路径、XLSX 多 sheet）；真机冒烟与 e2e 的「导入」一步走通默认导到这张表、同名列自动对上、当场导完、网格实时多一行、任务页记一笔。合同里的「导出的 CSV 导回同一张表，逐格一致」没有单独做成测试：导出的值格式就是 §1.4 的原文，导入按同一套规则解析，冒烟里手工对过 |
| ~~M5-C 附件~~ ✅ 2026-12-11 | 迁移 0012 `file` 表与 `field_type_check`、attachment 字段类型（`mt-core::file`：文件名清洗、后缀黑名单、文件头认类型 / 尺寸、值归一、摘要、流式 SHA-256）、`POST /tables/{id}/files` 流式落盘、`GET /files/{id}`、写记录时的校验与 `attached_record_id` 簿记（`mt-db::files`）、worker 的孤儿软删 / 到期物理删；前端：字段类型「附件」、格子缩略图 / 图标 / +N、灯箱、抽屉里的拖拽上传与移除；mock；e2e「附件」一步 | 集成测试 `tests/m5c_files.rs` 五段（上传与类型纠正 / 黑名单 / 超限、只给 id 写进格子与拿掉、四种校验错误与 20 个上限、下载头与 GC、导出写文件名）；真机冒烟与 e2e 走通抽屉里传图 + PDF → 保存 → 格子缩略图 → 点开看大图、同一文件挂到别的记录 400、`.exe` 415、拿掉后能给别人用。「24 小时后清」没真等，测试里把时间拨到 1 小时后验证软删与物理删 |
| ~~M5-D 回收站~~ ✅ 2026-12-11 | 迁移 0013 `deleted_by`（Base / 表 / 字段 / 视图 / 记录）；`mt-core::trash`（类型、游标、重名改名、保留天数）；`mt-db::trash`（列表 UNION、恢复连带 / 冲突、彻底删除的连带清理、`purge_expired`）；接口三支（列表 viewer / 恢复 editor / 彻底删除 admin 只认会话）+ worker 每轮清理；前端：工作台回收站、Base 设置「回收站」页签、删除 API 记人；mock；e2e「回收站」一步 | 集成测试 `tests/m5d_trash.rs` 四段（列表与孩子数 / 翻页 / 参数校验 / 工作台范围、恢复的原 id 原位置 / 连带 / 重名改名 / 记录版本 +1、409 冲突与角色门 / 匿名 401 / admin 令牌被拒、彻底删除的各级连带 / 到期清理用 `age_trash_for_tests` 拨 31 天验证）；e2e 走通删字段 → 回收站里见（谁删的、什么时候）→ 恢复原 id 回来 → 彻底删除要输入名字；真机冒烟走通工作台空态 / 删 Base 出现在工作台回收站 / 恢复 / 设置页签来回 |
| ~~M5-E 收尾~~ ✅ 2026-12-11 | Base 设置壳（M5-A 已建）、备份文档 §5、e2e 两步（导出、回收站，随前面分片）、README / 说明书 | §5 的备份 / 恢复对着真库演练一遍；下面的验收五条逐条落实（见括号里的实际做法） |

**验收（导出的数据能重新导入）——2026-12-11 真跑（脚本走真实 HTTP 接口对 8198 的实例）**：
1. ✅ 一张表 20 条记录、7 种可写字段各一列 → 导出 CSV → 新建表导入 → 逐格比对一致（含带引号 / 换行的长文本、负数小数、多选）。注：类型推断不会建议 multiSelect（组合值只能落成 singleSelect 的一个选项），多选列要在映射里显式指定；按建议类型导的其它列值都对。
2. ✅ 灌到 2 万行（19 秒）→ 异步导出 2 秒做完 → 铃铛「导出完成：原始-表格-20261211.csv / 20000 行 · 545 KB」→ 下载文件 20001 行（表头 + 20000）。
3. ✅ 附件缩略图 / 灯箱：e2e 与真机冒烟走通；「24 小时文件被清」在 `tests/m5c_files.rs` 里把时间拨到 1 小时后验证软删、拨到 30 天后验证物理删。
4. ✅ 删表（3 条记录）→ 回收站见（含记录数）→ 恢复 id 不变：`tests/m5d_trash.rs`；删 Base → 工作台回收站 → 恢复：真机冒烟走通；e2e 覆盖删字段 → 恢复 → 彻底删除。
5. ✅ 只读成员直接调 `POST /imports` → 403 FORBIDDEN（真发）；「列里没有他被掩掉的字段」依赖字段级权限的配置界面（P1 没做，字段掩码本身在导出列计算里已排除 `scope.hidden`）。

**本里程碑不做**：整 Base 导出 / 导入 JSON；按列合并（upsert）；Airtable / NocoDB 迁移包；ICS（第 5 批 X1 已补做，见 §2.3）；S3 与缩略图；公开链接的「允许导出」开关；
回收站「一键清空」；备份界面。

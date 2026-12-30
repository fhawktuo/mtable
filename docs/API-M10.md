# M10 接口合同：审计链、校验与锚点

**状态：P1 审计链、P2 锚点、P3 操作日志、P4 归档 / 对账 / 角色拆分已实现（2026-12-20）。** 设计与理由见 [审计日志与防篡改方案](审计日志与防篡改方案.md)（下称「方案」）。不改动 M1–M9 的业务接口；只是在日志表上加了触发器与守卫，另加一张 Base 级操作日志表 `audit_log`。

## 0. 一句话

- 每张日志表一条哈希链（`mt_meta.audit_chain`，迁移 0028）：行一插进去就由触发器算规范化哈希、接在链尾；链头存 `audit_chain_head`。链行与链头**只许追加**，触发器拒绝一切 UPDATE / DELETE / TRUNCATE。
- 校验 = 重算每条的哈希对不对、日志行还在不在、链头和链尾一不一致。**校验永远是 HTTP 200**：断了是状态（`ok: false` + 断点列表），不是错误（方案 D10）。
- worker 启动时全量校验一次，之后每 10 秒对 `seq` 更大的新行增量校验，结果放在内存句柄里；页面读句柄，点按钮才现算。
- 操作日志（`audit_log`，迁移 0030）：建表 / 改字段 / 改角色 / 登录 / 导出 / 分享这类**元数据级**动作，由业务代码在同一个事务里写一行 `audit_log`（记录级的改动本来就在 `record_revision`）；身份、IP、request id 不走参数，从请求上下文（task-local）取。它也是第五条链，和其它日志表一样只许追加。
- 锚点（`audit_anchor`，迁移 0029）是「所有链头打包成一行哈希写到数据库之外」的记录。worker 的锚点循环每 15 s 看一眼：链头比最新锚点新、且距上个锚点 ≥ `audit.anchorMinutes` → 写一行；然后把还没发出去的锚点发布到启用的目标（Object Lock 桶逐个写、钉钉审计群按 `witnessMinutes` 见证），`published` 记着发到哪了。链头变了却超过 `alertMinutes` 没有新锚点 = 逾期：页面红条 + 钉钉群告警。

## 1. 接口

四个都在 admin 组（`require_admin`）：管理员能看，非管理员 403 `FORBIDDEN`。查询参数严格：不认识的参数、不合法的取值都是 400 `VALIDATION_FAILED`。

### 1.1 `GET /api/v1/audit/status`

最近一次校验的结果，不现算。还没校验过（worker 没起来过）：`chains: []`、`checkedAt: null`、`ok: false`——没校验过不能说 ok。

### 1.2 `GET /api/v1/audit/verify?full=1`

立即校验一次并把结果存进句柄（之后 status 读到的就是它）。

| 参数 | 取值 | 说明 |
|---|---|---|
| `full` | `1` / `0`（默认 0） | 1 = 从头对一遍所有链行（走 ddl 池；大库上慢，几十万行秒级到分钟级）；0 = 只对 `seq > 上次校验到的 seq` 的新行 |
| `external` | `1` / `0`（默认 0） | 1 = 顺手把库里最新 50 个锚点从主锚点桶读回来比对，再向前探测 `seq+1 … seq+50`（桶里有、库里没有 = 库里的锚点行被删了）；结果进 `external`。**核对是状态不是错误**：没启用主锚点、桶连不上都还是 200，`external.ok = false` + `error` 说明原因 |

返回 [AuditStatus](#21-auditstatus)。增量校验的计数是**累加**的（上次 + 这次），断点列表保留——只有「链头不一致」那条每次重算，因为它说的是现在。

### 1.3 `GET /api/v1/audit/anchors?limit=50&cursor=`

锚点列表，新的在前。`limit` 1..200（默认 50）；`cursor` = 上一页最小的 `seq`。返回 `{ anchors: Anchor[], nextCursor: string | null }`。

### 1.4 `GET /api/v1/audit/logs`

操作日志，新的在前。`limit` 1..200（默认 50）；`cursor` 不透明（48 位十六进制 = 时间毫秒 + uuid），翻页时原样带回，解不出来 400。

| 参数 | 说明 |
|---|---|
| `baseId` | 只看这个 Base（Base 设置里那一页固定带它；系统级的操作 `baseId` 为空，不会出现在结果里） |
| `actorId` / `actorKind` | 谁干的；`actorKind ∈ user | public_form | automation | system` |
| `action` / `targetType` | 词表见方案 §6.2（只增不改）；大小写严格（`Create` → 400） |
| `since` / `until` | RFC3339 时间（`createdAt` 的范围） |
| `limit` / `cursor` | 分页 |

返回 `{ items: AuditLogItem[], nextCursor: string | null }`：

| 字段 | 说明 |
|---|---|
| `id` `createdAt` | uuid v7、毫秒 RFC3339 UTC |
| `baseId` `baseName` | 动作发生时的 Base；系统级操作为空 |
| `actor` | `{ id, kind, name }`：当时的名字快照；登录失败这种没有身份 → `id: null`、`name: null` |
| `action` `targetType` `targetId` `targetName` | 动作、对象；设置项没有 uuid → `targetId: null`、`targetName` = 键路径 |
| `before` / `after` | 只记变化的键；密钥只记路径（`secret: "set" | "cleared"`）；建 = `before: null`，删 = `after: null` |
| `source` | `{ ip, userAgent, requestId, mcpKeyId? }`；后台整理没有 → `null` |
| `requestId` | 和响应头 `x-request-id` 同一个值，用来把操作和请求日志对上 |

### 1.5 设置键（P2；走 `PUT /settings`，合同 M9）

都在 `audit.*` 下；密钥只记路径（GET 回空串、`secrets` 里说有没有设）。

| 键 | 默认 | 说明 |
|---|---|---|
| `audit.anchorMinutes` | `5` | 链头变了之后隔多久打锚点；≥ 1 |
| `audit.witnessMinutes` | `60` | 钉钉见证间隔；`0` = 不发 |
| `audit.alertMinutes` | `30` | 链头变了却超过这么久没有新锚点 = 逾期；≥ 1 |
| `audit.sinks.objectLock.enabled` | `false` | 主锚点开关。开了之后 `bucket` / `accessKeyId` / `secretAccessKey` 必填 |
| `audit.sinks.objectLock.endpoint` `bucket` `region` `accessKeyId` `secretAccessKey`（密钥）`pathStyle` `allowHttp` `skipTlsVerify` `prefix` | — | 含义同 `storage.s3.*`，但是另一套值：独立桶、独立密钥。对象键 `{prefix}/anchors/{seq:012d}.json` |
| `audit.sinks.dingtalk.enabled` | `false` | 副锚点开关 |
| `audit.sinks.dingtalk.webhook` `secret`（密钥） | — | 自定义机器人 Webhook（`https://oapi.dingtalk.com/robot/send?access_token=…`）+ 加签密钥 |

### 1.6 P4 加的

- 错误码 `AUDIT_SINK_UNAVAILABLE`（503）：**不是接口错误**。worker 的保留期清理要把到期日志归档到 Object Lock 桶，桶写不进去时这一批不删，错误进日志（`归档目标写不进去，这一批先不删`）；主锚点没开就没有归档目标，清理退回「release 再删」。
- 角色拆分（可选，默认关）：`MT_DB_ROLE_SPLIT=1` + `MT_DB_APP_PASSWORD`（+ 可选 `MT_DB_APP_ROLE`，默认 `mt_app`）。启动顺序 owner 连接 → 迁移 → 建角色 / 授权 / 收权 → meta / data 池换成应用角色；ddl 池仍是 owner。应用角色改不了审计表、删不了链 / 锚点 / 清单、`ALTER TABLE … DISABLE TRIGGER` 要 owner——拿着应用连接串的人关不掉守卫。

## 2. 数据形状

### 2.1 AuditStatus

| 字段 | 类型 | 说明 |
|---|---|---|
| `chains` | ChainStatus[] | 五条链，顺序固定：`record_revision` `app_setting_log` `mcp_call` `llm_call` `audit_log` |
| `full` | boolean | 最近一次是不是从头校验 |
| `checkedAt` | string（RFC3339 UTC）\| null | 最近一次校验时间 |
| `ok` | boolean | 所有链无断点和游离行，且锚点校验通过 |
| `error` | string \| null | 校验本身没跑完的原因（比如 ddl 池连不上）；有它时 `chains` 可能是半截的，别当 ok |
| `anchor` | [AnchorHealth](#25-anchorhealth) | 锚点状况（worker 的锚点循环每轮更新；校验不重算它） |
| `anchorVerification` | object \| null | `{ ok, broken: number[], headMismatches: string[] }`，分别列出哈希或前身异常的锚点序号，以及与锚点不一致的链名 |
| `external` | [ExternalCheck](#26-externalcheck) \| null | 最近一次「核对外部锚点」的结果；没核对过是 `null`，之后的校验原样带着 |

数据库内校验检查锚点哈希、前身和最新锚点记录的链头。全量校验检查全部锚点，增量校验保留已发现的历史断点。迁移前的 v1 锚点仍可校验。

启用钉钉后，worker 发现校验异常会发送审计告警。发送失败会重试，异常恢复后可再次告警。

清理日志前会核对每行的链上哈希。缺少链行或内容不一致时，整批停止清理。

### 2.2 ChainStatus

| 字段 | 类型 | 说明 |
|---|---|---|
| `chain` | string | 链名 = 日志表名 |
| `seq` | number | 链头 seq：一共入链了多少条（含 release） |
| `head` | string | 链头哈希（hex） |
| `verifiedSeq` / `verifiedHead` | number / string | 校验到了哪一条、那一条的哈希。`seq ≠ verifiedSeq` 说明还有新行没对（正常，等下一 tick）或链被截短（红） |
| `ok` | number | 对得上的行数（增量累加） |
| `purged` | number | 行没了、但入链时间早于保留期截止：按期清理（黄） |
| `released` | number | 行没了、但删之前入过链 release：回收站彻底删除 / 测试重置（灰） |
| `brokenTotal` | number | 断点总数（含链头不一致那条） |
| `broken` | Broken[] | 断点明细，按 seq 排，最多 200 条 |
| `unlinked` | number | 日志表里有、链里没有的行数：触发器被绕过，或链行被删 |
| `lastVerifiedAt` | string | 这条链最后一次校验的时间 |

### 2.3 Broken

`{ seq: number, rowId: string | null, reason: AuditReason }`。`rowId` 只在链行 / 日志行的问题上有；链头不一致那条是 `null`。

| reason | 含义 | 谁能造成 | 页面 |
|---|---|---|---|
| `CHAIN_GAP` | 这一条的前一条 seq 对不上：中间有链行被删 | 关掉触发器删链行 | 红 |
| `CHAIN_BROKEN` | `prev_hash` 或 `hash` 和重算的不一样：链行被改，或前一条被换掉 | 关掉触发器改链行 | 红 |
| `CHAIN_HEAD_MISMATCH` | 链头 ≠ 链尾，或链头哈希 ≠ 链尾哈希：删了链尾又把链头改回去 | 同上 | 红 |
| `ROW_CHANGED` | 日志行还在，但规范化哈希和入链时不一样 | 关掉触发器改日志行（直接改会被守卫拒绝） | 红 |
| `ROW_MISSING` | 日志行不见了，既不是按期清理也不是登记过的释放 | 关掉触发器删日志行 | 红 |
| `UNKNOWN_ALGO` | 链行的 `algo` 不是 1：将来的算法版本，旧程序看不懂 | 升级后用旧版本跑 | 红 |

### 2.4 Anchor

`{ seq, heads: Record<chain, { seq, head }>, prevHash, hash, createdAt, published: { sink, at }[], archives: ArchiveManifest[] }`，哈希都是 hex。`heads` 是打包进去的链头；`published` 是已经发布到了哪里、什么时候（`sink` ∈ `objectLock` / `dingtalk`），空数组 = 还没发出去；`archives` 是这个锚点之前新记的归档清单（P4，迁移 0031），没有就是 `[]`（旧对象没这个字段，读成 `[]`）。

### 2.4a ArchiveManifest

`{ id, chain, day, objectKey, sha256, rows, bytes, seqFrom, seqTo, createdAt }`：一批到期日志归档到桶里的哪个对象（`{prefix}/archive/{chain}/{yyyy-mm-dd}/{uuid}.ndjson`，一行一条规范化 JSON）、正文哈希、几行、覆盖链上哪段 seq。`audit_archive` 只许追加；清单随下一个锚点离开数据库，锚点哈希 v2 把它算进去（清单为空时和 v1 逐字节相同）。

### 2.5 AnchorHealth

### 2.5 AnchorHealth

| 字段 | 类型 | 说明 |
|---|---|---|
| `latestSeq` | number | 最新锚点的 seq；一个都没有 = 0 |
| `latestAt` | string \| null | 最新锚点的时间 |
| `pending` | boolean | 链头比最新锚点新，等下一个节拍 |
| `overdue` | boolean | `pending` 且距最新锚点 ≥ `alertMinutes`：锚点循环没跑、或库写不进去。页面亮红条 |
| `sinks` | string[] | 启用中的锚点目标；空 = 数据库之外没有副本 |
| `unpublished` | number | 还没写到所有启用目标上的锚点数（目标挂了会涨） |
| `error` | string \| null | 最近一次写锚点 / 发布失败的原因 |

### 2.6 ExternalCheck

`{ ok, checkedAt, compared, mismatched: number[], missing: number[], extra: number[], error }`。`compared` 是比对了几个锚点；`mismatched` 桶里读回来的和库里记的不一样（含 `archives`）；`missing` 库里有、桶里没有；`extra` 桶里有、库里没有（探测 `seq+1…+50` 抓到的）。不 ok 时 `error` 一定有：没启用主锚点 / 配置不对 / 读桶失败 / 对不上。

### 2.7 ReconcileReport

`AuditStatus.reconcile`，没跑过是 `null`：`{ checkedAt, records, gapTotal, gaps: RecordGap[], error }`，`RecordGap = { tableId, tableName, recordId, version, revisions }`（最多 50 条明细）。worker 每 10 分钟一次，只看保留期内建的记录：`version` 是改过几次的累计（插入算第 1 次），变更历史里应正好有 `version` 行；对不上 = 有一次修改根本没进历史（链管不了这个：链只保证进了历史的行没被动过）。

## 3. 链的规则（迁移 0028 / 0029 / 0030 / 0031）


- **表**：`audit_chain(chain, seq, row_id, kind, algo, row_hash, prev_hash, hash, created_at)`，PK `(chain, seq)`，`UNIQUE (chain, row_id, kind)`——同一个 id 入链两次是幂等的。`audit_chain_head(chain PK, seq, hash)`。`audit_anchor(seq, heads jsonb, prev_hash, hash, created_at, published jsonb, archives jsonb)`。
- **入链**：`audit_chain_push(chain, kind, row_id, algo, canonical)`——锁链头、seq + 1、算 `hash = sha256(prev_hex | chain | kind | row_id | algo | row_hash_hex | created_at UTC 毫秒)`、写链行、更新链头。创世的 `prev_hash` 是 0x00。`kind = row` 是日志行，`kind = release` 是「这行要被显式删了」的登记。
- **`audit_log` 链（迁移 0030）**：普通 `AFTER INSERT` 行触发器；规范化 v1 是显式列清单（`createdAt` UTC 毫秒）。守卫：禁 UPDATE、禁 TRUNCATE；DELETE 在 P4 之前没禁（它没有保留期，正常不会删）。
- **触发器**：`record_revision` 用 **延迟约束触发器**（`DEFERRABLE INITIALLY DEFERRED`），提交时才入链——字段明细 `record_revision_field` 是表头之后同一个事务里插的，规范化要把明细算进去。其余三张表是普通 `AFTER INSERT` 行触发器。
- **规范化 v1**（`audit_canonical_*_v1`，`STABLE`，`SET timezone = UTC`）：`record_revision` = 表头 + 明细（按 `position, field_id` 排序的 jsonb_agg）；其余三张 = 显式列清单的 `jsonb_build_object`，键 camelCase。`llm_call` **排除** `overridden / final_value`——标注最终值是合法的修改（M9），不算篡改。`app_setting_log` 补了 `id uuid` 列（原来只有 `version` 做 PK，链要 uuid）。
- **守卫**（全部 `RAISE … ERRCODE 42501`）：`audit_chain` 任何 INSERT / UPDATE / DELETE（除非 `mt.audit_append = on`——只有 push 函数在事务里设）；`audit_chain_head` 同上 + 永不 DELETE；`audit_anchor` 禁 UPDATE / DELETE；`record_revision` / `record_revision_field` / `app_setting_log` / `mcp_call` 禁 UPDATE；`llm_call` 只允许改 `overridden / final_value`；六张表禁 TRUNCATE。日志表的 DELETE 由迁移 0031 的「没登记 release 就要删 → 42501」拦（见下）。
- **显式删除先 release**：回收站彻底删除记录 / 清空表（`trash::clean_records` / `purge_table`）删 `record_revision` 之前调 `audit_chain_release_rows`，校验时算 `RELEASED` 而不是 `ROW_MISSING`。测试重置 `clear_settings_for_tests` 同理。
- **保留期清理先 release 再删**（P3 起）：`history::prune` / `llm_calls::prune` / `mcp_calls::prune` 都走 `audit::release_then_delete`——同一个事务里挑出过期行、入链 `release`、再删。校验时算 `RELEASED`（灰），不是 `ROW_MISSING`。P4 起 release 之前先归档到 WORM（见下）。「行没了 + 链行 `created_at < 保留期截止` → `PURGED`」的口径只剩兜底（迁移之前就不在了的行）。
- **日志表的 DELETE 要先 release**（P4，迁移 0031）：`record_revision` / `app_setting_log` / `mcp_call` / `llm_call` / `audit_log` 的 `BEFORE DELETE` 触发器查 `audit_chain` 里有没有同 `row_id` 的 `release`——没有就 42501「没登记 release 就要删」。所以清理和测试重置都必须先 `audit_chain_release_rows`；`release_then_delete` / `prune_rows` 包好了这一步。
- **到期不是删，是搬进 WORM**（P4，方案 §7）：`audit::prune_rows`——同一个事务里把过期行按规范化 JSON（和 `row_hash` 对得上的那份）交给 `Archiver`（worker 用 `AnchorStore::archive` 写 NDJSON 到锚点桶，`If-None-Match` 只写一次），写不进去 → `AUDIT_SINK_UNAVAILABLE`、这一批不删；写进去 → 记 `audit_archive` 清单、release、删行。主锚点没开就没有归档目标，退回「release 再删」。`audit_anchor_insert` 将尚未进入任何锚点的清单按 ID 聚进 `archives`（迁移 0032 处理晚提交事务），锚点哈希 v2 = 清单为空 ? v1 : sha256(v1 输入 | archives::text)。
- **角色拆分**（P4，方案 §8.2）：`mt_db::role_split::bootstrap` 幂等：建 `mt_app`（已存在就改口令）、两张 schema 的 USAGE、所有表 SELECT / INSERT / UPDATE / DELETE、所有函数 EXECUTE、所有序列；`ALTER DEFAULT PRIVILEGES` 让以后迁移建的东西自动授权；然后收回链、链头、锚点和清单表的 INSERT，九张日志 / 审计表的 UPDATE（`llm_call` 除外，override 要用）和四张只许追加的表的 DELETE。拿着应用连接串的人仍然可以调 release 函数再删——删会在链上留下 release、锚点里仍有原行哈希，这是方案 §13 写明的边界。
- **回填**：迁移末尾按 `occurred_at / created_at / version` 顺序对存量行逐条 append（几万行秒级）。
- **锚点（迁移 0029；0031 改为 `audit_anchor_hash(prev, heads, archives, at)`）**：`= sha256(prev_hex | heads::text | at UTC 毫秒)`，清单为空时和这个一样；有清单时再接 `| archives::text`（v2，外部对象的 `algo` 沿用 1），在 SQL 里算、用库时钟，应用不参与。`audit_anchor_insert(heads)`：advisory lock 串行，`prev_hash` = 上一个锚点的 `hash`（创世 0x00）——锚点自己也是一条链。`audit_anchor_mark_published(seq, sink)` 往 `published` 追加 `{ sink, at }`，重复标记幂等。守卫：锚点行不可改、不可删；`published` 只能变多（新值得包含旧值），其它列一个字节都不能动。
- **写桶只写一次**：`AnchorStore::put` 用 `If-None-Match: *`，同序号对象已存在就拒绝——内容一样当「上次写成功但没标记」，内容不一样报错。Object Lock 桶要开版本，删除打的是删除标记：对象看不见了但原版本在保留期里删不掉；`check_external` 发现「不见了」只能报 `missing`，恢复要靠版本 id（MinIO 控制台 / mc）。所以密钥只给 Put / Get，不给 Delete。

## 4. 页面

系统设置 → **审计**（`/settings/audit`，管理员可见）：

- 状态卡：上次校验时间、从头 / 增量、全部一致 / 发现 N 处断点；按钮「校验新入链的行」「从头校验」（结果就地替换，红色亮断点）。五条链一张表：入链 / 已校验到 / 正常 / 按期清理 / 已释放 / 断点 / 游离；有断点的链下面列明细（哪条、什么原因、哪一行）。
- 锚点卡（P2）：最新锚点 #seq 和时间；链头欠着 → 黄字「等下一个节拍」；逾期 → 红条；一个目标都没启用 → 黄条「数据库之外没有副本」；还有几个锚点没写出去、最近一次写失败的原因。按钮「核对外部锚点」= `verify?external=1`，结果就地显示：全部一致（读了几个）/ 哪几个内容不一样、桶里没有、桶里多出来。
- 配置表单（面板下面）：「锚点节拍」（`anchorMinutes` / `alertMinutes`）、「主锚点 · Object Lock」（开关 + 端点 / 桶 / 密钥 / 前缀，开了才出）、「副锚点 · 钉钉审计群」（开关 + `witnessMinutes` / Webhook / 加签密钥）。保存走系统设置那条 `PUT /settings`。
- 锚点列表：序号、时间、哈希缩写、发布到了哪（各目标的时间）。
- 操作日志卡（P3，锚点列表下面）：按 Base / 动作 / 对象类型筛，表格列 时间 · 操作者 · 动作 · 对象 · 改了什么 · Base；「更早的操作」接着翻页。
- Base 设置 → **操作日志**页签（`/bases/:baseId/settings/audit`，P3）：同一个卡，固定只看这个 Base、不画 Base 列。

## 5. 验收

| 剧本 | 结果 |
|---|---|
| ① 存量回填后校验全绿 | `m10_audit`：全量校验四条链 `brokenTotal = 0`、`unlinked = 0`、`seq = verifiedSeq` |
| ② 改一格 → 链 +1 | `inserts_are_chained_and_full_verify_passes`：插入后链头前进、`row_hash` = 规范化 JSON 的 sha256（明细参与） |
| ③ 改一行历史 | `tampering…`：直接改被守卫拒绝（42501）；关掉触发器改 → `ROW_CHANGED` 精确到那一行；改回去恢复绿 |
| ④ 删一行链行 | 同上：后一条 `CHAIN_GAP`、`unlinked = 1`；放回去恢复绿 |
| ⑤ 链尾被删 + 链头回拨 | `incremental…`：增量校验报 `CHAIN_HEAD_MISMATCH`；恢复后绿 |
| ⑥ 彻底删除 → `RELEASED` | `release_marks_rows_released…`：release 幂等（同 id 两次只一条） |
| ⑦ 接口 | `m10_audit_api`：status 空 → 不 ok；`verify?full=1` 五条链；非管理员 403；参数严格 400；anchors 空列表 `nextCursor: null` |
| ⑧ 保留期清理不受守卫影响 | `llm_calls` 的 prune 用例：回拨要关守卫（事务内），清理照常删 |

P2（`crates/mt-worker/tests/m10_anchors.rs`、`m10_audit`、`m10_audit_api`、`mt-storage/tests/anchors_endpoint.rs`）：

| 剧本 | 结果 |
|---|---|
| ⑨ 链头变了且到点 → 打锚点 | `writes_anchor_when_heads_changed_and_due`：插一条 revision、钟拨过 `anchorMinutes` → `inserted: Some(seq)`，锚点 `hash` = 用行字段重算；没变再跑一轮 → `None` |
| ⑩ 钉钉见证带签名、按间隔发 | `witness_carries_a_valid_signature…`：假服务收到的 `sign` = HMAC-SHA256 重算；`last_published(dingtalk)` = 最新锚点；50 s 后第二轮不发 |
| ⑪ 逾期告警只发一次 | `overdue_alerts_once_through_dingtalk`：`alertMinutes = 1`、钟拨 2 min → `overdue`、通道里有「审计告警」；上一轮已逾期 → 不再发 |
| ⑫ external 是状态不是错误 | `external_check_without_sink_is_a_state_not_an_error`：没启用主锚点 → 200、`external.ok = false`、`error` 说没启用、`compared = 0`；再 `verify` 不带 `external` 仍保留 |
| ⑬ 锚点自己也是链、发布标记只追加 | `anchors_link_and_publish_marks_only_append`：第二个锚点 `prevHash` = 第一个的 `hash`；mark 两次只一条；改 `heads` / 删行 / `published` 回退 → 42501 |
| ⑭ 真 S3 合同（MinIO，Object Lock compliance 1 天） | `anchors_endpoint`：自己建桶 + 设保留期；`put` 同序号第二次 → `AlreadyThere`，内容不同 → 拒；DELETE 打删除标记 → `check_external` 报 `missing`；桶里多出来 → `extra`；库里有桶里没有 → `missing` |

P3（`crates/mt-db/tests/m10_audit.rs`、`crates/mt-api/tests/m10_audit_api.rs`）：

| 剧本 | 结果 |
|---|---|
| ⑮ 操作日志跟请求上下文走、同生共死 | `audit_log_entries_follow_the_request_context_and_chain`：没有上下文的调用不写；有上下文写且 `ip` / `requestId` 对；重名失败的那次没有日志；`row_hash` 可由行重算；UPDATE / TRUNCATE → 42501；游标 roundtrip |
| ⑯ 接口上做的操作都落到日志 | `operations_through_the_api_land_in_the_log`：建 Base → `action = create`、`actor.kind = user`、`source.requestId` 有；按 `baseId` 筛 → `baseName`；翻页接得上；登录失败 → `login_failed`、`actor.id = null`；参数不对 400；Viewer 403 |

P4（`crates/mt-db/tests/m10_audit.rs`、`crates/mt-db/tests/m11_role_split.rs`、`mt-storage/tests/anchors_endpoint.rs`）：

| 剧本 | 结果 |
|---|---|
| ⑰ 先归档再删 | `prune_with_archiver_archives_then_releases_then_deletes`：假目标收到 2 行规范化 JSON；`audit_archive` 有清单；行没了；链上 2 条 `release`；全量校验绿 |
| ⑱ 桶写不进去 → 不删 | `archiver_failure_keeps_rows_and_reports_sink_unavailable`：错误码 `AUDIT_SINK_UNAVAILABLE`，行还在，没 release |
| ⑲ 没登记 release 删不掉 | `log_rows_cannot_be_deleted_until_released`：直接 DELETE → 42501；release 后 → 删掉；改 `audit_archive` → 42501 |
| ⑳ 清单进锚点、哈希 v2 | `archives_ride_the_next_anchor_and_change_its_hash`：记一条清单 → 下一个锚点 `archives` 带它、外部对象 `algo` 沿用 1、哈希可由行字段重算；再打一个锚点 → `archives = []`、`algo = 1` |
| ㉑ 对账 | `reconcile_reports_records_whose_version_disagrees_with_history`：插一条 `version = 2` 没有历史的记录 → `gapTotal ≥ 1`、明细里有它（version 2 / 历史 0 行） |
| ㉒ 应用角色关不掉守卫 | `app_role_cannot_rewrite_audit_tables_or_disable_triggers`：`current_user = mt_app_test`；读链 / 插日志（照样入链）可以；改链、改链头、删锚点、删清单、改日志、删未 release 的日志、`DISABLE TRIGGER` 全部 42501；release 后删得掉 |
| ㉓ 归档对象 | `archive_objects_are_ndjson_and_read_back`（真 MinIO）：键在 `archive/{chain}/{day}/` 下、`.ndjson`；回执哈希 = 正文 SHA-256；读回一字不差 |

# M3 接口合同 v1（2026-12-10）

前后端都以本文为准；**改合同先改本文**。范围 = 技术方案 §7 的「M3 能自动」：
变更历史与事件流（§1）、出站 Webhook（§3）、自动化（§4）、按钮字段（§5）、站内通知（§6）。
本文按分片逐步补齐：§1、§3 已落地（含前端：记录详情的「历史」页签、Webhook 管理界面）；§4、§5 已落地（含前端：侧栏「自动化」、编辑器、运行日志抽屉、按钮字段与网格按钮单元格，mock 同步）；§6 已落地（含前端：铃铛与收件箱、点通知跳到记录的深链接，e2e 覆盖深链接）。至此本文各节全部落地。

沿用 [API-M1.md](API-M1.md) 的部分不再重复：通用约定（§0）、Record 的形状（§1）、筛选与排序（§3）、给前端的约定（§4）。
时间戳与 M1 一致：毫秒精度的 RFC3339 UTC 字符串。游标（cursor / since）是**不透明字符串**，客户端只回传、不解析。

## 0. 捕获管线（M3 各接口共同的背景）

- 每次记录写入（新增 / 修改 / 软删）在**同一个事务**里由数据库触发器把整行 before / after 写进缓冲；
  后台 drain 在事务外算出字段级 diff，写成 **L2 变更历史**（给人看，默认保留 24 个月）和 **L3 事件流**（给机器吃，保留 7 天）。
  所以历史和事件都是**最终一致**：写入接口返回 200 之后再过几十到几百毫秒才查得到。
  「保存后立刻打开历史」可能还看不到最新那一条，前端短暂重试即可。
- 只改排序（position）不进历史；数据原样保存（值没变）也不进历史。
- 元数据操作的连带修改（删选项时清掉记录里的值）记为 `isCascade: true`。
- 操作者 `actor`：`{ id, kind, name }`。kind = `user`（登录用户；M4 之前都是默认身份）| `public_form`（公开表单提交）|
  `automation`（自动化写入）| `system`（没有操作者的系统操作）。name 是账号当前的名字，可能为空。
- 保留期由后台 worker 分批清理：历史 `MT_HISTORY_RETENTION_DAYS`（默认 730）、事件 `MT_EVENT_RETENTION_DAYS`（默认 7）。

## 1. 变更历史（L2）

### 1.1 取一条记录的历史

`GET /api/v1/records/{recordId}/history?limit=50&cursor=&op=&fieldId=`

| 参数 | 说明 |
|---|---|
| limit | 1–200，默认 50 |
| cursor | 上一页的 nextCursor |
| op | 可选，只看某一种：insert / update / delete |
| fieldId | 可选，只看某个字段的变化（单元格的历史） |

**倒序**（最新的在前）。记录不存在、或还没有历史 → 空列表，不报 404。

```json
{ "revisions": [
    { "id": "…", "recordId": "…", "op": "update", "version": 7,
      "actor": { "id": "…", "kind": "user", "name": "owner" },
      "isCascade": false, "bulkId": null, "occurredAt": "2026-12-10T13:53:35.983Z",
      "fields": [
        { "fieldId": "…", "name": "金额", "type": "number", "before": 3000, "after": 5000 }
      ] }
  ],
  "nextCursor": null }
```

规则：

- `version` 是这次变更**之后**的记录版本；删除是软删占掉的那个版本。
- `fields`：新增 = 全部非空字段（before 为 null）；修改 = 只列变化的字段；删除 = 全部非空字段（after 为 null）。
  系统列（创建时间 / 更新时间）不进 fields。
- 软删之后再恢复（回收站，后续里程碑）记为一次普通的 update：全部非空字段 before 为 null、after 为值。
- 字段的 `name` / `type` 是**变更当时**的快照：字段以后改名或被删除，历史不变。
- `bulkId` 非空表示这次变更属于一次批量写（同一次批量里的各条共享同一个 id）。
- 翻页：每页最多 limit 条；`nextCursor` 为 null 表示已是最后一页。

### 1.2 取一张表的事件流（L3）

`GET /api/v1/tables/{tableId}/events?since=&limit=200&ops=`

| 参数 | 说明 |
|---|---|
| since | 上一次拿到的 nextCursor；没有 = 从还保留着最早的事件开始 |
| limit | 1–1000，默认 200 |
| ops | 可选，逗号分隔：insert,update,delete |

**正序**（发生顺序）。只保留 7 天，更早的取不到（不是错误）。表不存在 → 空列表。

```json
{ "events": [
    { "id": "…", "recordId": "…", "op": "update",
      "actor": { "id": "…", "kind": "user", "name": "owner" },
      "isCascade": false, "bulkId": null, "source": null,
      "changedFieldIds": ["…"],
      "before": { …Record… }, "after": { …Record… },
      "occurredAt": "2026-12-10T13:53:35.983Z" }
  ],
  "nextCursor": "…" }
```

规则：

- `before` / `after` 是整条记录、与记录接口同形状（data 以字段 id 为键，含全部当时的未删除字段）。
  新增没有 before，删除没有 after。
- `changedFieldIds`：修改 = 变化了的字段；新增 / 删除 = 非空的字段。
- `source`：事件来源。公开表单提交是 `{ "formViewId": "…" }`；自动化写入是 `{ "automationId": "…", "runId": "…" }`；普通写入为 null。
- 自动化写入的事件 kind 是 `automation` —— 这类事件**不会再触发任何自动化**（防环地基，说明书 §2.11.2）。
- 客户端拿它做「别人改了我就重新取」：记下 nextCursor，下次从 since 接着取；翻页规则同 §1.1。

### 1.3 参数校验（两个接口一样）

| 情况 | 状态码 / 错误码 | `details` |
|---|---|---|
| 路径里的 id 不是 UUID | 400 `VALIDATION_FAILED` | `field: "id"` |
| 出现不认识的查询参数；limit 越界或不是整数；op / ops 不是三种之一；fieldId 不是 UUID | 400 `VALIDATION_FAILED` | `field` = 出问题的参数名，`reason` 是人话 |
| cursor / since 不是本接口发过的游标 | 400 `CURSOR_INVALID` | `field` = `cursor` 或 `since` |

## 3. 出站 Webhook

### 3.1 工作方式

- Webhook 挂在某张表上。表里每发生一条事件（新增 / 修改 / 删除，与 §1.2 事件流同一来源），
  在**同一个事务**里给每个「启用且匹配」的 Webhook 生成一条待投递记录（`pending`），后台 worker 异步发送，不阻塞写接口。
- 匹配规则：`ops` 包含这条事件的 op；`fieldIds` 为空 = 任何字段变化都发，否则「本次变化的字段」里至少一个在名单里才发
  （新增 / 删除时「变化的字段」= 记录里全部非空字段）。
- **至少一次**：发出去了、但结果还没写回时进程挂了，会再发一遍。接收方按 `X-Mt-Delivery` 去重。
- 失败重试 `retries` 次（默认 3，0–5），间隔固定梯度 30 秒 / 2 分钟 / 10 分钟 / 30 分钟 / 2 小时；每次超时 10 秒。
  2xx = 成功；4xx（408 / 429 除外）= 不再重试；其余（5xx / 408 / 429 / 连不上 / 超时）= 重试。
- Webhook 被停用或删除后，还没发的投递记为 `skipped`。
- 投递日志默认保留 30 天（`MT_DELIVERY_RETENTION_DAYS`），由 worker 分批清理。

### 3.2 发出的请求

- 方法 POST / PUT / PATCH（默认 POST）；URL 与自定义 Header 原样使用。
  自动加 `Content-Type: application/json`（自己设了就不加）和 `User-Agent: mtable/<版本>`。
- `X-Mt-Webhook`（Webhook id）、`X-Mt-Delivery`（投递 id，去重用）、`X-Mt-Event`（insert | update | delete | test）、
  `X-Mt-Timestamp`（Unix 秒）。
- 设了密钥时加 `X-Mt-Signature: sha256=<hex>`，其中 hex = HMAC-SHA256(密钥, `<Unix 秒>.<请求体>`) 的十六进制。
  接收方用同一密钥对 `timestamp.body` 重算后比对。
- 请求体：`bodyTemplate` 为空 = 下面的默认载荷；否则在模板里替换 `{{…}}` 占位符（§3.3）。

默认载荷（也是投递日志里 `payload` 的形状）：

```json
{ "event": { "op": "update", "occurredAt": "2026-12-10T13:53:35.983Z",
             "tableId": "…", "tableName": "流水", "actor": { "id": "…", "kind": "user" },
             "changedFieldIds": ["…"] },
  "recordId": "…",
  "before": { "<字段id>": … }, "after": { "<字段id>": … } }
```

`before` / `after` 与 §1.2 一致：整条记录、字段 id 为键；新增没有 before，删除没有 after。

### 3.3 模板

- `{{<字段id>}}` → 该字段的显示文本：取 after，没有就取 before；空 = 空串；多选 = 逗号连接。
- 内置：`{{recordId}}`、`{{record.version}}`、`{{event.op}}`、`{{event.occurredAt}}`、`{{event.tableId}}`、`{{event.tableName}}`。
- 其余原样不动。模板最长 64 KB；`{{` 与 `}}` 不配对 → 400。

### 3.4 数据形状

Webhook：

```json
{ "id": "…", "tableId": "…", "name": "同步到 Home Assistant",
  "ops": ["insert", "update", "delete"], "fieldIds": null,
  "url": "https://…", "method": "POST", "headers": { "Authorization": "Bearer …" },
  "bodyTemplate": null, "hasSecret": false, "retries": 3, "active": true,
  "createdAt": "…", "updatedAt": "…" }
```

- `secret` **只写不读**：新建 / 修改时传，读回只有 `hasSecret`。修改时传空串 = 清掉密钥，不传 = 不变。

投递记录：

```json
{ "id": "…", "webhookId": "…", "eventId": "…" , "recordId": "…", "op": "update",
  "status": "success", "attempts": 1,
  "request": { "method": "POST", "url": "…", "headers": { … }, "body": "…" },
  "responseStatus": 200, "responseBody": "…", "error": null, "ms": 123,
  "nextAttemptAt": null, "createdAt": "…", "finishedAt": "…" }
```

- `status`：pending（待发）| sending（发送中）| success | failed（重试用完或被拒）| skipped（Webhook 已停用 / 删除）。
- `request` 是实际发出的（不含签名头与自动加的头）；还没发过 = null。`responseBody` 只留前 2 KB。
- `eventId` 为 null 的是「发送测试」产生的（`op` 也是 null，`X-Mt-Event: test`）。
- 失败要重试时 `nextAttemptAt` 有值；`error` 是人话（连接被拒 / 超时 / HTTP 503 …）。

### 3.5 接口

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | /api/v1/tables/{tableId}/webhooks | 列表（含已停用），按创建顺序 |
| POST | /api/v1/tables/{tableId}/webhooks | 新建 → 201 |
| PATCH | /api/v1/webhooks/{id} | 仅提交 `{"active":false}` 时允许停用仍引用已删除字段的 Webhook。重新启用或修改配置时需先修正监听字段 |
| DELETE | /api/v1/webhooks/{id} | 204；没发的投递在下一次扫描时作废 |
| POST | /api/v1/webhooks/{id}/test | 202 `{ "deliveryId": "…" }`：用表里最新一条记录（没有就用样例）排一次投递，前端拿 id 轮询投递日志看结果 |
| GET | /api/v1/webhooks/{id}/deliveries?limit=50&cursor=&status= | 投递日志，新的在前；limit 1–200，默认 50 |

### 3.6 校验

都是 400 VALIDATION_FAILED，`details.field` 指向出问题的字段：name 1–100；ops 非空且 ⊆ {insert, update, delete}；
fieldIds 必须是这张表里未删除的字段；url 必须是 http / https、长度 ≤ 2048；method ∈ POST / PUT / PATCH；
headers ≤ 20 个、键是合法的 Header 名、不能设 Host / Content-Length / Transfer-Encoding；bodyTemplate ≤ 64 KB 且占位符配对；
secret ≤ 256；retries 0–5。

**目标限制（WEBHOOK_TARGET_REJECTED 422）**：有写权限的人不该能拿 Webhook 探测内网，所以默认拒绝
回环 / 内网 / 链路本地 / 云元数据地址（按字面判断，不解析域名），`localhost` 这类主机名也拒。
自托管实例需要向局域网服务发送请求时，在系统设置里打开 `automation.webhookAllowPrivate`（原 `MT_WEBHOOK_ALLOW_PRIVATE=true`）放开——错误的 message 里会写这一句。

## 4. 自动化（Automation）

一条自动化 = **1 个触发器 + 1~N 个有序步骤**（不做画布）。挂在 Base 下，触发器落在某张表上。
执行语义取自说明书 §2.11.2：异步、至少一次、**自动化写入不再触发自动化**、日志不存值、草稿与发布分离。

### 4.1 数据形状

`GET /api/v1/bases/{baseId}/automations` → `{ "items": [ …Automation… ] }`（按创建时间正序）

```json
{
  "id": "…", "baseId": "…", "tableId": "…",
  "name": "超支提醒", "description": "",
  "trigger": { "type": "record_created", "config": { "condition": null } },
  "steps": [
    { "key": "notify", "type": "send_notification", "name": "提醒我",
      "config": { "to": { "kind": "base" }, "title": "超支了", "body": "「{{title}}」花了 {{amount}} 元", "recordId": null } }
  ],
  "active": false,
  "publishedAt": null,
  "hasDraft": false,
  "lastRunAt": null, "lastRunStatus": null,
  "nextRunAt": null,
  "createdAt": "…", "updatedAt": "…"
}
```

规则：

- `trigger` / `steps` 是**编辑中的版本**：有草稿返回草稿，没有就返回已发布的。引擎只跑已发布的版本。
- `publishedAt` 为 null = 从未发布；**已发布且 `active` 才会触发**。新建的 `active` 是 false；没发布的不能置 `active: true`。
- `tableId` 是触发器的上下文表：记录类触发器监听它，模板里的 `{{字段id}}` 默认取它。步骤可以操作别的表（可以跨 Base）。
- `steps` 整棵流程树 1–32 个节点，容器最多嵌套 3 层；`key` 在同一作用域内唯一（`^[a-z][a-z0-9_]{0,31}$`），供后面的步骤引用输出；按数组顺序执行。
- `lastRunAt` / `lastRunStatus` 给列表用，没有运行过都是 null。
- `nextRunAt`：定时 / 相对日期触发器的下一次时间（RFC3339，按服务端时区算出来的时刻）。**按线上的触发器算，已发布且 `active` 才有值**；有草稿时不跟着草稿变，发布后才重算；其余触发器恒为 null。界面用它显示「下次运行」。

### 4.2 触发器

`trigger = { "type", "config" }`。`condition` 一律是 [API-M1.md](API-M1.md) §3 的筛选树，按事件里的整行求值 —— 用的是列表筛选同一套编译器，所以语义和界面筛选完全一致。

| type | config | 何时触发 |
|---|---|---|
| `record_created` | `{ "condition": FilterGroup \| null }` | 表里新增一条记录，且 `after` 满足 condition |
| `record_updated` | `{ "watchFieldIds": ["…"] \| null, "condition": FilterGroup \| null }` | 修改记录：变化了的字段与监听字段有交集（null 或空 = 任意字段），且 `after` 满足 condition |
| `record_enters_condition` | `{ "condition": FilterGroup }` | 修改后 `after` 满足、`before` 不满足 —— 只在「从不满足变成满足」的那一次 |
| `schedule` | `{ "every": "day" \| "week" \| "month", "time": "09:00", "weekday": 1, "monthDay": 1 }` | 按服务端默认时区（`general.defaultTz`）：week 必须带 weekday（1 = 周一 … 7 = 周日），month 必须带 monthDay（1–28） |
| `form_submitted` | `{ "viewId": "…" }` | 这个表单视图收到一次提交（记录创建成功之后）。X2 的品牌图 / 跳转 / 回执配置不改变触发：回执邮件与点名成员通知都是提交成功后的附带动作，失败不影响触发 |
| `button_clicked` | `{ "fieldId": "…" }` | 这个按钮字段被点击（§5） |
| `relative_date` | `{ "fieldId": "…", "daysBefore": 0, "time": "09:00" }` | 每天 `time`：日期字段的日期 = 今天 + daysBefore（0–365）的每条记录各触发一次；同一条记录同一天只触发一次 |

规则：

- **自动化写入的记录、系统连带修改（isCascade）都不触发自动化**（事件 `actor.kind = automation`，防环地基）。自动化写入**照常扇出 Webhook**（§3），载荷里的 `actor.kind` 供接收方判断。
- 条件在事件落库的同一刻（drain 里）按 `after` / `before` 求值；运行时 `{{字段id}}` 取记录**运行当时**的值（排队通常只要几百毫秒，但记录可能已经又变了）。
- 只改排序、值没变的保存不产生事件，自然不触发。删除记录不触发（P1，不在本期）。
- `schedule` / `relative_date` 由 worker 每分钟扫一次 `nextRunAt`；发布或改动触发器时重算下一次。
- 一条自动化同一时刻只跑一个运行（§4.4），排队的按先后顺序。

### 4.3 步骤（动作）

`step = { "key", "type", "name"?, "config" }`。

#### 4.3.1 模板

步骤 config 里的**字符串值**都可以带 `{{…}}`：

| 写法 | 含义 |
|---|---|
| `{{<字段id>}}` | 触发记录里该字段的值（上下文表 `tableId` 的字段） |
| `{{record.id}}` `{{record.version}}` `{{record.tableId}}` | 触发记录本身 |
| `{{trigger.fieldId}}` `{{trigger.time}}` `{{trigger.date}}` `{{trigger.viewId}}` | 按触发器类型有值：按钮 → fieldId；定时 → time（本次触发时刻，RFC3339）；相对日期 → date（YYYY-MM-DD）；表单 → viewId；其余为空 |
| `{{steps.<key>.…}}` | 前面某个步骤的输出，点号路径：`{{steps.find1.count}}`、`{{steps.find1.records.0.<字段id>}}`、`{{steps.req.status}}`、`{{steps.req.body}}`、`{{steps.new.recordId}}` |
| `{{item.<字段id>}}` `{{item.id}}` `{{item.index}}` `{{item.tableId}}` | 当前循环项；只在 `loop.steps` 内可用，`index` 从 0 开始 |

- **整个值恰好是一个占位符 → 原样取值，保留类型**（数字还是数字，日期还是日期）；混在文字里 → 用显示文本替换（选项换成名字，多选逗号连接，日期按服务端时区，空 → 空串）。
- 字面量不走模板：数字、布尔、对象原样写入。
- 保存时校验：`{{` 必须配对、不能嵌套、不能为空；路径第一段必须是上下文表的字段 id、`record`、`trigger`，或 `steps`（后面的 key 必须是**排在前面**的步骤）。运行时路径不存在（例如 `records.5` 但只查到 2 条）→ 这一步失败，错误信息写路径名，不写值。

#### 4.3.2 步骤类型

| type | config | 输出 |
|---|---|---|
| `update_record` | `{ "tableId", "target", "fields": { "<fieldId>": 值 } }`；target = `{ "kind": "trigger" }`（触发记录）\| `{ "kind": "record", "recordId": "…" }`（可用模板）\| `{ "kind": "step", "stepKey": "find1" }`（更新「查询记录」查到的每一条，查不到 = 更新 0 条、不算失败；指向「新建记录」也兼容，更新建出的那一条） | `{ "updated": n }` |
| `create_record` | `{ "tableId", "fields": { … } }` | `{ "recordId": "…" }` |
| `find_records` | `{ "tableId", "filter": FilterGroup \| null, "sort": [{ "fieldId", "direction": "asc" \| "desc" }], "limit": 10 }`（1–100） | `{ "count": n, "records": [ …Record… ] }` |
| `branch` | `{ "source": { "kind": "trigger" } \| { "kind": "step", "stepKey", "index" } \| { "kind": "item" }, "condition": FilterGroup, "thenSteps": Step[], "elseSteps": Step[] }` | `{ "matched": boolean, "steps": […] }`；只执行命中的分支 |
| `loop` | `{ "findStepKey", "steps": Step[] }` | `{ "processed": n }`；按前置 `find_records` 的结果顺序逐条执行，最多 100 项 |
| `send_notification` | `{ "to": { "kind": "base" } \| { "kind": "users", "userIds": ["…"] }, "channels": ["in_app" \| "email" \| "dingtalk" \| "wecom"], "title", "body", "recordId": "…" \| null }` | `{ "notificationId": "…" \| null, "queued": n }`；省略 channels 等同 `["in_app"]` |
| `http_request` | `{ "url", "method": "GET" \| "POST" \| "PUT" \| "PATCH" \| "DELETE", "headers": { … } \| null, "body": "…" \| null }` | `{ "status": 200, "body": "…", "headers": { … } }` |

规则：

- `fields` 走记录接口同一套校验（必填、类型、选项 id）。以**自动化身份**写（历史与事件流里 `actor.kind = automation`，`source = { automationId, runId }`）。
- 表、字段在保存后被删：运行到这一步失败（「目标表已删除」/「字段已删除」），不改成静默跳过。
- `find_records` 的 filter 里的值也可以带模板（整个值是一个占位符时保留原类型；混在文字里是文本，服务端再按字段类型转成数字 / 勾选，`in` 等列表算子按逗号拆开）；`sort` 的字段要属于目标表。
- `branch` 来源可取触发记录、前面查询的指定索引或当前循环项；条件字段按来源表校验。容器内只能放查询、写入、通知、HTTP 或其他容器；分支/循环之间以及块外不能引用未处于当前作用域的输出。
- `loop` 只能引用之前的 `find_records`。每轮用 `{{item.*}}` 读取记录；单次运行所有实际执行动作合计最多 500 个。
- `send_notification`：`to.kind = base` 指当前空间成员，`users` 指定成员 ID；邮件发送前会复核成员仍在空间且对目标 Base 有完整读取权限。`recordId` 让站内通知能点回记录。站内通知在步骤事务内写入，邮件和机器人走异步投递队列；外发失败不会回滚记录写入，可在运行详情查看各渠道状态并单项重试失败投递。通知存在 `mt_meta.notification`，见 §6。
- `http_request`：超时 10 秒，不跟 3xx，不自动重试（失败就是这一步失败，整条运行失败）；内网地址和 Webhook 共用一把开关 `automation.webhookAllowPrivate`（保存时按同一规则拒）；body 非空且没自己设 content-type 时自动加 `application/json`；自动带 `user-agent: mtable/<版本>` 和 `x-mt-automation: <automationId>`；响应 body 只留前 8 KB 进输出；非 2xx → 步骤失败，错误只写状态码。

### 4.4 运行（Run）

```json
{ "id": "…", "automationId": "…",
  "status": "queued",
  "trigger": { "type": "record_updated", "recordId": "…", "fieldId": null, "time": null, "date": null, "viewId": null, "manual": false },
  "steps": [],
  "error": null,
  "createdAt": "…", "startedAt": null, "finishedAt": null }
```

- `status`：`queued` → `running` → `success` | `failed`；导入计划等需要人工检查的运行还会出现 `review`。排队 = 表当队列（`FOR UPDATE SKIP LOCKED`），不同自动化并行，**同一条自动化串行**（同一时刻只跑一个，按排队先后）。
- `trigger` 是这次运行的触发上下文：记录类 / 按钮 / 手动跑有 `recordId`；定时有 `time`；相对日期有 `recordId` + `date`；表单有 `recordId` + `viewId`。`manual: true` = 手动跑的。
- `steps` 在 queued 时是 `[]`，开始跑后逐步出现。每个步骤：`{ key, type, status: success | failed | skipped, ms, error, detail }`。`error` 是人话，**只写路径名和原因，不写值**；`detail` 只放状态码这类非业务值（`http_request` 的 `{ "status": 500 }`）。
- **Run API 的日志不包含步骤输入输出值**；成功动作的输出由内部检查点保存，用于失败续跑，不通过 `steps[].detail` 返回。检查点随运行日志保留策略一并删除。
- 失败不自动重跑。`resume` 使用同一 `runId`，跳过已有成功检查点并从失败处继续。重试沿用原触发数据与成功查询结果。已有导入节点检查点的运行会按原版本继续。其他运行在定义变化后拒绝使用旧检查点。副作用完成后、检查点写入前进程崩溃仍可能造成该动作重复。外部 HTTP 超时也可能处于远端已处理但本地未知的状态，因此不承诺恰好一次。
- 一条流程树最多 32 个节点、容器最多嵌套 3 层，单次运行最多执行 500 个动作；每个 HTTP 请求超时 10 秒。
- 普通流程执行上限为 120 秒，超过 300 秒仍未结束才按失联回收。包含数据处理、筛选、关联、去重、删列或导入节点的流程（含分支和循环内部）执行上限为 3600 秒，另给调度、检查点和结果写回留出一小时，达到 7200 秒才按失联回收。认领时按已发布版本确定阈值，后续发布不会缩短本次运行的时限。升级前已经开始的运行缺少版本快照，统一按 7200 秒回收。
- 没有配额：排队本身就是节流；每 Base 每分钟配额等多人之后再定（M4 后）。保留期 `MT_RUN_RETENTION_DAYS`（默认 30），worker 分批清。

### 4.5 接口

| 方法与路径 | 说明 |
|---|---|
| `GET /api/v1/bases/{baseId}/automations` | 列表 |
| `POST /api/v1/bases/{baseId}/automations` | 新建：`{ tableId, name, description?, trigger, steps }` → 201。`active` 默认 false、未发布；首次发布前 `PUT` 直接改这个版本 |
| `GET /api/v1/automations/{id}` | 单条 |
| `PUT /api/v1/automations/{id}` | 整体替换编辑中的版本：`{ tableId, name, description?, trigger, steps }` → 200。**已发布的存成草稿**（`hasDraft: true`，线上不变） |
| `POST /api/v1/automations/{id}/publish` | 发布：有草稿就把草稿变成线上版本，没有就把当前版本标为已发布 → 200。发布时再校验一遍（表单视图 / 按钮字段 / 目标表已删 → 400，不发）；校验期间草稿若被并发修改，返回 409 `WRITE_CONFLICT`，不发布旧版本 |
| `DELETE /api/v1/automations/{id}/draft` | 丢弃草稿 → 200（没有草稿也 200） |
| `PATCH /api/v1/automations/{id}` | `{ name?, description?, active? }` → 200 |
| `DELETE /api/v1/automations/{id}` | 软删 → 204。绑定它的按钮字段点击报 409 `AUTOMATION_NOT_ACTIVE` |
| `POST /api/v1/automations/{id}/run` | 手动跑一次：`{ recordId? }` → 202 `{ runId }`。记录类 / 按钮触发器必须带 recordId（表里的任一记录，上下文用它）；定时 / 相对日期不要带 |
| `GET /api/v1/automations/{id}/runs?limit=&cursor=&status=` | 运行日志：`{ runs: [Run], nextCursor }`，新的在前，默认 50、上限 200；status = queued / running / review / success / failed |
| `GET /api/v1/automations/{id}/runs/{runId}` | 单次运行 |
| `GET /api/v1/automations/{id}/runs/{runId}/deliveries` | 该次运行的邮件与机器人逐项投递状态（渠道、路径、状态、尝试次数、脱敏错误） |
| `POST /api/v1/automations/{id}/runs/{runId}/deliveries/{deliveryId}/retry` | 仅重试这一条失败的外发投递 → 202 `{ deliveryId }`；按当前配置发送 |
| `POST /api/v1/automations/{id}/runs/{runId}/rerun` | 用同一触发上下文再排一次 → 202 `{ runId }`。待核对运行返回 409 `WRITE_CONFLICT`，请在原运行中确认并继续 |
| `POST /api/v1/automations/{id}/runs/{runId}/resume` | 续跑失败运行，沿用原 `runId` 与可用检查点 → 202 `{ runId }` |

- 删表、删 Base 时它下面的自动化一并软删（同 Webhook）；列表只含未删除的。
- 手动跑不受 `active` 约束，但要求已发布（跑的是线上版本）；没发布 → 409 `AUTOMATION_NOT_PUBLISHED`。
- 续跑要求当前用户仍有该 Base 的完整执行权限；续跑后 worker 以该用户身份再次检查权限。
- 单项重试也要求当前用户有完整执行权限。已成功投递会立刻清除消息正文；失败消息仅为手动重试暂存，随 `retention.notificationDays` 清理。

### 4.6 校验

| 情况 | 状态码 / 错误码 | `details` |
|---|---|---|
| 路径里的 id 不是 UUID；步骤树节点不是 1–32 个或容器超过 3 层；key 不合法或同一作用域重复；trigger.type / step.type 不认识；config 里出现未知的键或取值越界（time 不是 HH:MM、daysBefore 超 365、limit 超 100） | 400 `VALIDATION_FAILED` | `field` 精确到路径：`steps[2].config.tableId`、`trigger.config.daysBefore` |
| tableId 不属于这个 Base；viewId 不是这张表的表单视图；fieldId 不是这张表的字段（button_clicked 的要是按钮字段，relative_date 的要是日期 / 日期时间字段）；steps 里的 tableId 不存在、字段不属于目标表；模板路径不合法 | 400 `VALIDATION_FAILED` | 同上，`reason` 是人话 |
| condition / filter 不是合法的筛选树（规则数、嵌套层数同 API-M1 §3） | 400 `VALIDATION_FAILED` | `field` 指到那个 filter |
| name 为空或超过 100 字符；description 超过 500 | 400 `VALIDATION_FAILED` | `field: "name"` / `"description"` |
| 自动化不存在（或已删） | 404 `RESOURCE_NOT_FOUND` | — |
| `PATCH active: true` 但未发布；手动跑但未发布 | 409 `AUTOMATION_NOT_PUBLISHED` | — |
| 手动跑：记录类 / 按钮触发器没带 recordId | 400 `VALIDATION_FAILED` | `field: "recordId"` |
| 手动跑的 recordId 不在表里 | 404 `RESOURCE_NOT_FOUND` | — |
| runId 不属于这条自动化 | 404 `RESOURCE_NOT_FOUND` | — |
| runs 的 limit / status 不合法 | 400 `VALIDATION_FAILED` | `field` = 出问题的参数 |
| cursor 不是本接口发过的 | 400 `CURSOR_INVALID` | `field: "cursor"` |

### 4.7 自动化配置导入与导出

- 在侧栏自动化的菜单中选择「导出配置」，下载 `.mtable-automation.json` 文件。导出编辑中已保存的版本，包含触发器、步骤和画布。
- 在目标空间的自动化栏选择「导入自动化」，上传文件并核对表、字段、视图、选项及其他资源的映射。同名且类型相同的资源会自动匹配，可在下拉框中调整。
- 固定记录通过目标表的记录选择器映射。模型连接和通知成员需要选择目标环境中可用的资源。关联字段的目标表必须与映射一致。
- 导入会创建一条停用、未发布的自动化。核对配置后可在编辑器中发布并启用。已有自动化和运行日志保持不变。按钮触发的流程需要在目标按钮字段中重新绑定。
- 文件使用 `mtable.automation` 格式，当前版本为 1，大小上限为 2 MB。文件可能包含接口密钥、变量默认值和业务数据，应妥善保管。模型连接的密钥不会随配置导出。

## 5. 按钮字段（Button）

- 字段类型 `button`。options：`{ "label": "完成", "color": "blue", "automationId": "…", "confirm": "确定要标记完成吗？" }`。
  `color` = blue | green | red | yellow | purple | gray（默认 blue）；`label` 1–20 字符；`automationId` 可为 null（有点击时报 409），有值时必须是同一个 Base 里未删除的自动化（保存字段时校验）；`confirm` 有值时前端先弹确认。
- **没有值**：记录的 `data` 里不出现这个键；不可筛选 / 排序 / 分组 / 汇总；表单、导入导出、自动化的 fields 里都不出现；历史里也不会有它。
- 点击：`POST /api/v1/records/{recordId}/buttons/{fieldId}/click` → 202 `{ "runId": "…", "merged": false }`。
  - 字段不是按钮、不属于这条记录的表 → 400 / 404；记录已删 → 404。
  - 没绑定自动化 → 409 `BUTTON_UNBOUND`；自动化没发布 / 已停用 / 已删 → 409 `AUTOMATION_NOT_ACTIVE`，message 说明是哪一种。
  - **防重**：同一个人、同一条记录、同一个字段 1 秒内的重复点击合并成一次（返回同一个 runId，`merged: true`）。
  - 运行以自动化身份写记录；触发上下文 `trigger = { type: "button_clicked", recordId, fieldId, manual: false }`。
- 自动化被删后按钮不自动改配置（点击时报 409）；改绑或删字段由用户决定。删按钮字段不影响自动化。

## 6. 站内通知（M3-D）

存储随 M3-C 落地：`mt_meta.notification { id, user_id, base_id, automation_id, run_id, title, body, table_id, record_id, read_at, created_at }`，每个收件人一行。
现在的来源只有自动化的 `send_notification` 步骤（`to.kind = base` = 这个 Base 的所有成员，M4 之前就是默认用户；`to.kind = users` = 指定的人）。
说明书 §2.8 的另两种触发（@提及、我关注的记录被改）随 M4 的评论一起做；「表单收到新提交」用自动化（`form_submitted` + `send_notification`）。
渠道只做站内；邮件、IM 等 M4 之后。

### 6.1 形状

`Notification`：

```json
{
  "id": "…", "userId": "…",
  "baseId": "…", "baseName": "家庭账本",
  "automationId": "…" | null, "automationName": "…" | null,
  "runId": "…" | null,
  "title": "本月餐饮已超支", "body": "…" | null,
  "tableId": "…" | null, "recordId": "…" | null,
  "readAt": "…" | null, "createdAt": "…"
}
```

- `baseName` / `automationName` 是读的时候关联出来的（Base、自动化已删 → null），方便列表直接显示「哪个 Base、哪条自动化发的」。
- `tableId` + `recordId` = 点进去看的那条记录；没有链接两个都是 null。

### 6.2 接口（都只看「我」的通知；M4 之前「我」= 默认用户）

| 方法与路径 | 说明 |
|---|---|
| `GET /api/v1/notifications?limit=&cursor=&unread=` | 列表：新的在前，默认 30、上限 100；`unread=true` 只看未读 → `{ items, nextCursor, unreadCount }`（unreadCount 是我全部的未读数，不受筛选和分页影响） |
| `GET /api/v1/notifications/unread-count` | `{ count }` |
| `POST /api/v1/notifications/{id}/read` | 标记已读 → 200 `Notification`；已读过也 200 |
| `POST /api/v1/notifications/read-all` | 全部标为已读 → 200 `{ updated }`（这次改了几条） |
| `DELETE /api/v1/notifications/{id}` | 从我的收件箱删掉 → 204（直接删这一行，不进回收站） |

- 点开一条通知：前端跳到 `/bases/{baseId}/{tableId}?record={recordId}`——表页认这个 query，打开这条记录的详情抽屉（M3-D 新增的深链接，别的入口以后也能用）；没有 tableId / recordId 就跳到 Base。
- 实时：M3-D 没有推送，前端每 30 秒轮询一次未读数、窗口重新获得焦点时也拉一次；M4 的 SSE 接上后换成推送。
- 保留期 `MT_NOTIFICATION_RETENTION_DAYS`（默认 90），worker 连同运行日志、投递日志一起清。
- 校验：未知参数、limit 不在 1–100、unread 不是 true / false → 400 `VALIDATION_FAILED`（`field` 指到参数名）；cursor 不是本接口发过的 → 400 `CURSOR_INVALID`；id 不是我的（或已删）→ 404 `RESOURCE_NOT_FOUND`。

# M6 接口合同 v1（2026-12-11）

前后端都以本文为准；**改合同先改本文**。这一版加两件事：

- **MCP 服务端**（§1）：外部智能体（Claude Desktop / Cursor / 自研脚本）通过 MCP 协议读写数据；认证用一个 key，**一个 key 只能操作它绑定的那一个 Base**。
- **LDAP 登录**（§2）：不再靠本地密码自助注册，直接用目录里的账号登录。

沿用 [API-M1.md](API-M1.md) 的通用约定（§0）与值格式（§1）、[API-M4.md](API-M4.md) §0 的身份与角色。

落地状态（随分片更新）：**M6-A MCP 已落地**（2026-12-11：后端 11 个工具 + key 管理接口 + 集成测试；前端 Base 设置「MCP」页签；mock；e2e 一步）；**M6-B LDAP 已落地**（2026-12-12：目录客户端、登录接目录、status / me 新字段、改密码 409、集成测试、登录页与密码页签、mock、真目录联调与 e2e 一步）。**M6-C 收尾已完成**（2026-12-12：文档四处、e2e ⑮⑯、真机冒烟、验收 8 条真跑，见 §4）。

## 0. 总则

### 0.1 这一块管什么

| 能力 | 一句话 | 做到哪 |
|---|---|---|
| MCP 服务端 | 一个 JSON-RPC 端点，15 个工具覆盖表与字段管理、记录读写和统计 | P0 全做 |
| Base 绑定的 key | key 里写死 baseId；越界的表 / 记录一律 404，换不来会话 | P0 全做 |
| LDAP 登录 | 目录账号 + 目录密码直接登录，首次登录自动建号 | P0 全做 |
| 目录同步 | 批量建号 / 停用 / 改角色 | **不做**（P1） |
| OIDC / OAuth / 多目录 | — | 不做 |

### 0.2 决定（先说结论，理由在这里）

| # | 决定 | 理由 |
|---|---|---|
| D1 | MCP 传输 = **单个 `POST /api/v1/mcp`，JSON-RPC 2.0，无状态**：没有会话表、没有 SSE 长连接；`GET` / `DELETE` 回 405 且带 `Allow: POST` | 初版面向单进程部署，工具采用秒级请求和响应。MCP 规范允许服务端拒绝 GET 的流（NocoDB 也这么做），省掉会话清理与心跳 |
| D2 | **不引 `rmcp`，手写 JSON-RPC 子集**：旧版握手与新版 `server/discover`、`ping`、`tools/list`、`tools/call` | 工具 schema 自行维护，旧版与新版分别处理协议元数据 |
| D3 | key 前缀 **`mtk_`**，**只被 `/api/v1/mcp` 认** | 它换不来会话，也调不动别的接口（`mt_auth::parse_bearer` 只认 `mt_` 前缀，`mtk_` 天然被当成没带凭据）；泄露的影响面就只有一个 Base |
| D4 | 一个 key **绑一个 Base**（`base_id NOT NULL`），并绑**创建人** | 越界操作不可能发生；写操作算在创建人头上，审计有据 |
| D5 | MCP 工具**不接 baseId 参数**：Base 来自 key | 少一个能被搞错的参数，也就不存在「传错 Base 悄悄改别人数据」 |
| D6 | 工具参数用**字段名**（不是字段 id），筛选 / 排序 / 分组用简化语法（§1.5），服务端翻成 FilterGroup | 让模型不用先背一串 uuid；字段名在同一表内唯一 |
| D7 | 写操作的操作者种类记 **`mcp`**（`actorKind: "mcp"`） | 「这条是谁改的」要能一眼看出来是智能体改的，而不是某个人手工改的 |
| D8 | LDAP 用 **`ldap3` 0.12 + rustls**（`tls-rustls-ring`，不拖 openssl），客户端放在 `mt-auth` 并抽成 trait | trait 让 CI 与集成测试用假目录跑，不需要在 runner 里起 LDAP；真目录联调走本机容器 |
| D9 | 登录顺序：**先本地密码，再 LDAP** | 引导 owner 永远能用自己的密码进来（break-glass），目录挂了也不至于把自己锁在外面 |
| D10 | LDAP 登录成功即**建号**（`source = ldap`、无本地密码），角色取 `MT_LDAP_DEFAULT_ROLE`（默认 editor）；同邮箱的已有账号自动绑上 DN | 用户第一次登录就可用，不用管理员先建号 |
| D11 | **owner 只来自 `/auth/setup`**（本地密码），LDAP 不自动认领 owner | 保留本地管理员入口，目录服务不可用时仍能登录修复配置 |

### 0.3 上限（都是环境变量，括号里是默认值）

| 项 | 上限 | 超了 |
|---|---|---|
| MCP 单次查询返回 | 200 行（`limit` 上限 200） | 400 `VALIDATION_FAILED` |
| MCP 单次批量写 | 100 条 | 400 `VALIDATION_FAILED` |
| MCP 查询结果 | 1 MB（结构化结果） | 缩小页大小并设置 `truncated: true`，游标从实际返回位置继续 |
| MCP 每 key 调用频率 | 120 次 / 分钟（`MT_MCP_RATE_PER_MIN`） | 429 `RATE_LIMIT_EXCEEDED` |
| MCP 一个 Base 的 key 数 | 20 个未撤销 | 409 `MCP_KEY_LIMIT` |
| MCP key 有效期 | 最长 365 天，默认 90 天 | 400 `TOKEN_EXPIRY_REQUIRED` |
| LDAP 连接 / 搜索 / 绑定 | 5 秒总超时（`MT_LDAP_TIMEOUT_SECS`） | 503 `LDAP_UNAVAILABLE` |

### 0.4 本里程碑新增的错误码（注册表只增不改；先加进 `mt-core/src/error.rs`）

| code | HTTP | 场景 |
|---|---|---|
| `MCP_KEY_INVALID` | 401 | MCP key 不存在 / 过期 / 已撤销 / 绑定的 Base 进了回收站 |
| `MCP_BASE_MISMATCH` | 404 | 工具参数里的表 / 记录 / 视图不属于这个 key 绑定的 Base |
| `MCP_KEY_LIMIT` | 409 | 这个 Base 的未撤销 key 已有 20 个 |
| `LDAP_UNAVAILABLE` | 503 | 目录连不上 / 超时 / 协议错（可重试） |
| `LDAP_MANAGED` | 409 | 这个账号的密码由目录管（`source = ldap` 且没有本地密码），不能在 mtable 里改 |

其余复用：`AUTHENTICATION_REQUIRED`（没带 key）、`RATE_LIMIT_EXCEEDED`、`INVALID_CREDENTIALS`、`FORBIDDEN`、`RESOURCE_NOT_FOUND`、`VALIDATION_FAILED`、`TOKEN_PRIVILEGE_REFUSED`、`CONFIG_INVALID`、`DUPLICATE_VALUE`。

---

## 1. MCP 服务端

### 1.1 端点与传输

`POST /api/v1/mcp`，请求体是**一条** JSON-RPC 2.0 消息（不支持批量数组；收到数组回 -32600）。响应是 JSON。

- 只接受 `application/json` 或 `application/*+json`，其余回 415 `UNSUPPORTED_MEDIA_TYPE`。
- 请求体上限 1 MB。
- `GET` / `DELETE` / `PUT` → **405**，头带 `Allow: POST`，体是 JSON-RPC 形状的错误（`{"jsonrpc":"2.0","error":{"code":-32000,"message":"Method not allowed."},"id":null}`）。实现上这一条路由用 `any(mcp::endpoint)`，方法判断在处理器里做，不靠 axum 的 405 兜底（那会回 `METHOD_NOT_ALLOWED` 的普通形状）。
- 无状态：没有 `Mcp-Session-Id`，服务端不记任何会话；`initialize` 每次都可以重新来一遍。

支持的方法：

| method | 说明 |
|---|---|
| `initialize` | 旧版客户端协商 `2025-06-18` 或 `2025-11-25`，未知版本回 `2025-11-25` |
| `server/discover` | 新版 `2026-07-28` 的发现方法，返回支持版本和能力 |
| `notifications/initialized` | 通知，无 `id`，回 **202 空体** |
| `ping` | 回 `{}` |
| `tools/list` | 返回当前凭据可用的工具及 `inputSchema`、`outputSchema`、`annotations` |
| `tools/call` | `params {name, arguments}` → `result {content:[{type:"text",text}], structuredContent?, isError?}` |

错误码：JSON 解析失败 → `-32700`；不是对象 / 缺 `method` → `-32600`；方法不认识 → `-32601`；`tools/call` 缺 `name` 或 `name` 不是认识的工具 → `-32602`（规范里 unknown tool 属于 invalid params）。

新版请求在 `params._meta` 中携带 `io.modelcontextprotocol/protocolVersion` 和 `io.modelcontextprotocol/clientCapabilities`，并发送匹配的 `MCP-Protocol-Version`、`Mcp-Method` 请求头。调用工具时还需 `Mcp-Name`。头与正文不匹配回 HTTP 400、`-32020`，不支持的版本回 `-32022`。新版结果带 `resultType`。工具目录按凭据过滤，缓存范围为 `private`。显式提供的 `Origin` 必须与站点同源或在允许列表中。

### 1.2 认证

两种头都认，**任选一个**：

- `Authorization: Bearer mtk_…`
- `X-API-Key: mtk_…`（有些 MCP 客户端只让自定义头）

解析顺序：`X-API-Key` 优先，其次 `Authorization`。

- 没有 key → **401** `AUTHENTICATION_REQUIRED`（这样「所有 `/api/v1` 路由匿名访问都是 401」的契约测试照旧成立）。
- key 不对 / 过期 / 撤销 / 绑定的 Base 进了回收站 → **401** `MCP_KEY_INVALID`。
- key 只在这里被认：拿 MCP key 调 `/api/v1/bases` 之类 → 401 `AUTHENTICATION_REQUIRED`（`parse_bearer` 只认 `mt_` 前缀）。
- 跨站防护（API-M4 §0.5）：带 `X-API-Key` 或 `mtk_` Bearer 的请求**不做 Origin 检查**（这类凭据不可能被浏览器自动带上，没有 CSRF 面）。

### 1.3 key 的管理接口

都在 **Base 设置**里，**只认登录会话**（个人令牌不行：不能让一个令牌再发一个 key）。

| 接口 | 至少 | 说明 |
|---|---|---|
| `GET /api/v1/bases/{id}/mcp-keys` | editor | 这个 Base 的 key 列表（不含明文）：`id` / `name` / `scopes` / `createdBy {id,name}` / `createdAt` / `lastUsedAt` / `expiresAt` / `revokedAt` |
| `POST /api/v1/bases/{id}/mcp-keys` | editor | `{name, scopes, expiresAt}` → 201，响应里 `token` 是**唯一一次**出现的明文 |
| `DELETE /api/v1/mcp-keys/{id}` | 创建人或 admin | 撤销 → 204（立刻生效） |

请求体：

~~~json
{ "name": "记账助手", "scopes": ["read"], "expiresAt": "2027-03-01T00:00:00.000Z" }
~~~

- `scopes` 只能是 `["read"]` 或 `["read","write"]`（与个人令牌同一套规矩）；`["read","write"]` 才允许 `createRecords` / `updateRecords` / `deleteRecords`，只读 key 调它们 → 工具层 `isError: true` + 403 `FORBIDDEN`。
- `name` 1–50 字；`expiresAt` 必须晚于现在、不超过 365 天（复用 `TOKEN_EXPIRY_REQUIRED`）。
- 一个 Base 最多 20 个未撤销的 key → 409 `MCP_KEY_LIMIT`。
- 权限上限：key 的实际能力 = `min(创建人当前角色, editor)`，再被 `scopes` 砍一刀。创建人后来被降级 / 移出空间，key 立刻跟着降（每次请求都查库，不缓存角色）。

### 1.4 工具清单

**通用约定**：所有工具的参数里**没有 baseId**；`table` 参数既收表 id 也收表名（同一个 Base 内表名唯一）。所有 id 都是 UUID 字符串。

| # | 工具 | 参数 | 返回 |
|---|---|---|---|
| 1 | `getBaseInfo` | — | `{base:{id,name,icon}, tables:[{id,name,primaryFieldId,fieldCount}]}` |
| 2 | `listTables` | — | `{tables:[{id,name,description,primaryFieldId,viewCount}]}`（不数行；要行数用 `countRecords`） |
| 3 | `getTableSchema` | `{table}` | `{table:{id,name,description,primaryFieldId}, fields:[{id,name,type,options,isPrimary,isRequired,isUnique,description,...}], views:[{id,name,kind}]}` |
| 4 | `listViews` | `{table}` | `{views:[{id,name,kind,filter,sort,visibleFields}]}`（帮模型理解这张表平时怎么被看的） |
| 5 | `queryRecords` | `{table, view?, filter?, conj?, sort?, limit?, cursor?, fields?, valueFormat?}` | `{records:[{id,version,createdAt,updatedAt,fields:{字段名:值}}], page:{limit,nextCursor,total}, truncated}` |
| 6 | `getRecord` | `{table, recordId, fields?, valueFormat?}` | `{record:{…}}` |
| 7 | `countRecords` | `{table, view?, filter?, conj?}` | `{count}` |
| 8 | `aggregate` | `{table, view?, aggregates:[{field, fn}], groupBy?:{field, granularity?}, filter?, conj?}` | `{groups:[{key, count, values:{"字段名#函数":值}}]}` |
| 9 | `createRecords` | `{table, records:[{字段名:值}]}` | `{created:[{id,version}], errors?:[{index,reason,message}]}` |
| 10 | `updateRecords` | `{table, records:[{id, fields:{…}, expectedVersion?}]}` | `{updated:[{id,version}], errors?:[…] }` |
| 11 | `deleteRecords` | `{table, recordIds:[…], expectedVersions?:[int]}` | `{deleted:[id], errors?:[…] }` |
| 12 | `createTable` | `{name, description?, primaryFieldName?, primaryFieldType?, fields?}` | 与 `getTableSchema` 相同 |
| 13 | `updateTable` | `{table, changes:{name?, description?}}` | 与 `getTableSchema` 相同 |
| 14 | `createField` | `{table, field:{name,type,options?,isRequired?,isUnique?,defaultValue?,description?}}` | `{field}` |
| 15 | `updateField` | `{table, field, changes:{name?,options?,isRequired?,isUnique?,defaultValue?,description?}}` | `{field}` |

- 工具 9–15 需要 `write` scope 和至少编辑者角色，其余只要 `read`。创建人移出空间后 key 立即失效。
- 值格式与 REST 完全一致（API-M1 §1 的表）：文本是字符串、数字是数字、勾选是布尔、日期 `YYYY-MM-DD`、日期时间 ISO 字符串、单选 / 多选**可以给选项名**（服务端翻成选项 id；多选给数组或逗号分隔的字符串都行）、附件字段给文件 id 数组、`autoNumber` / `createdAt` / `updatedAt` / `button` 传了也忽略。
- `fields`（queryRecords）：要哪些列，给字段名数组；不给 = 这个 key 看得见的全部字段。
- `view` 接受同一张表的视图名或 id。视图筛选与请求筛选同时生效，查询默认使用视图排序，显式 `sort` 覆盖该排序。
- `valueFormat` 可取 `ids`（默认）或 `names`，控制单选和多选的读取格式。`getRecord` 也支持 `fields`。
- 未知参数和错误类型会返回 `VALIDATION_FAILED`。查询超过 1 MB 时缩小页大小并设置 `truncated: true`，继续使用返回的 `page.nextCursor`。单条仍超限时需缩小 `fields`。
- 工具 9 的 `records` 里出现不认识的字段名 → 这一条进 `errors`（`reason: "field_unknown"`），其余照写，不是整批回滚。
- 工具 10 的 `expectedVersion`：给了就做乐观锁，冲突的那条进 `errors`（`reason: "version_conflict"`，附 `currentVersion`）。

结构工具沿用 REST 的字段校验和约束。主字段可选 `singleLineText` 或 `autoNumber`，默认为单行文本。建表时可以预置普通字段，关联、汇总和按钮字段需要建表后通过 `createField` 添加。修改字段时 `field` 接受字段名或 id，已有字段的类型、关联指向和汇总口径不可修改。传 `description: null` 可清空描述，省略属性保留原值。

例如，先建客户表，再给流水表添加关联字段。

~~~json
{"name":"createTable","arguments":{"name":"客户","primaryFieldName":"客户名","fields":[{"name":"额度","type":"number","options":{"precision":2}}]}}
~~~

~~~json
{"name":"createField","arguments":{"table":"流水","field":{"name":"客户","type":"link","options":{"tableId":"目标表 UUID","multiple":false}}}}
~~~

关联与汇总引用使用同一 Base 内的表和字段 id。当前不提供删除表或字段、视图管理、自动化及仪表盘工具。

### 1.5 参数语法（给模型用的简化写法）

**筛选**：`filter` 是数组，每个元素 `{field, op, value}`；`conj` 是 `"and"`（默认）或 `"or"`；不支持嵌套（要嵌套就用 REST 接口）。

~~~json
{ "table": "流水", "conj": "and",
  "filter": [ { "field": "状态", "op": "eq", "value": "待办" },
              { "field": "金额", "op": "gte", "value": 100 } ] }
~~~

- `field` 用字段名（也接受字段 id）。
- `op` 使用工具 schema 中的白名单，按字段类型限制。包括 `eq`、`neq`、`contains`、`gte`、`is_between` 等。
- `is_empty`、`is_not_empty`、`is_checked`、`is_not_checked` 无需 `value`。`in`、`not_in` 和 `is_between` 使用数组。
- 不认识的字段名 / 算子 → 工具层失败（`isError: true`），`structuredContent {code:"VALIDATION_FAILED", details:{field, reason}}`，`reason` = `field_unknown` / `op_not_allowed` / `value_required`。

**排序**：`sort` 是数组 `{field, direction}`，`direction` 是 `"asc"` / `"desc"`，最多 3 个键（与 REST 的 `MAX_SORT_KEYS` 一致）。

**分组**：`groupBy` 是 `{field, granularity?}`，`granularity` 只对日期类字段有意义（`day` / `week` / `month` / `quarter` / `year`，与 REST 同名）。

**聚合**：`fn` 取 `count` `empty` `distinct` `sum` `avg` `min` `max` `checked` `unchecked` `earliest` `latest`（REST 的白名单），不适用该字段类型的 → 工具层失败 `VALIDATION_FAILED`。

### 1.6 返回与错误

成功：

~~~json
{ "jsonrpc": "2.0", "id": 3,
  "result": {
    "content": [ { "type": "text", "text": "{\"records\":[…]}" } ],
    "structuredContent": { "records": [ … ], "page": { … } },
    "isError": false
  } }
~~~

- `content[0].text` 是 `structuredContent` 的 JSON 字符串（只读 text 的老客户端也能用）。
- 错误的文本同样包含 JSON，保留错误码、消息和批量失败详情。
- **工具级失败**（字段名不认识、权限不够、记录不存在、乐观锁冲突、越界）**不进 JSON-RPC error**，而是 `result.isError = true` + `content[0].text` 写一句人话 + `structuredContent {code, message, details}`。这样模型能自己看懂并重试。
- **协议级失败**（JSON 坏了、方法不认识、没认证）才是 JSON-RPC `error`，HTTP 状态码照常表达（401 / 405 / 415）。
- 批量写里个别条目失败：`isError: false`，`structuredContent.errors` 里逐条列；全部失败才 `isError: true`。

### 1.7 权限、审计与限流

- 每一次工具调用都走与 REST 相同的判定点：`scope::for_table` / `for_record` → `records::*_in`。所以将来配了字段掩码 / 行级条件，MCP 自动跟着生效。
- 写操作的 `actor`：`user_id` = key 的创建人，`kind = ActorKind::Mcp`。历史、事件流、自动化、Webhook 都照常。
- 每个 key 一个内存限流桶（`MT_MCP_RATE_PER_MIN` 次 / 分钟，实现照抄 `LoginThrottle`）；超了 429 `RATE_LIMIT_EXCEEDED`。
- `last_used_at` 每次调用异步更新（不阻塞响应），5 分钟内不重复写。
- 失败都记 `tracing::warn`（key id、工具名、错误码），**不记**请求体里的值。

### 1.8 数据模型（migration 0014 的一部分）

~~~sql
CREATE TABLE mt_meta.mcp_token (
    id           uuid        PRIMARY KEY,
    base_id      uuid        NOT NULL REFERENCES mt_meta.base (id),
    user_id      uuid        NOT NULL REFERENCES mt_meta.app_user (id),
    name         text        NOT NULL,
    token_hash   text        NOT NULL,
    scopes       text[]      NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    last_used_at timestamptz,
    expires_at   timestamptz NOT NULL,
    revoked_at   timestamptz,
    CONSTRAINT mcp_token_token_unique UNIQUE (token_hash)
);
CREATE INDEX mcp_token_base_idx ON mt_meta.mcp_token (base_id);
COMMENT ON TABLE mt_meta.mcp_token IS 'MCP key：一个 key 只能操作它绑定的那一个 Base。库里只存 SHA-256 摘要。';
~~~

同一版里放开操作者种类：`record_revision` 与 `change_event` 的 `actor_kind` CHECK 加上 `'mcp'`。

### 1.9 分片

| 片 | 内容 |
|---|---|
| M6-A1 | 错误码、migration 0014（`mcp_token` + actor_kind 放开）、`ActorKind::Mcp` 与前端标签 |
| M6-A2 | `mt-core` 的 `mcp` 模块：JSON-RPC 形状、11 个工具的 `inputSchema`、参数解析（字段名 → id、简化筛选 → FilterGroup、值归一）与单测 |
| M6-A3 | `mt-db` 的 `mcp_keys`：建 / 列 / 撤销 / 按摘要取（含 Base 是否还在）/ `touch` |
| M6-A4 | `mt-api` 的 `/mcp` 端点 + 11 个工具的实现 + Origin 豁免 + 限流 |
| M6-A5 | key 管理三个接口 + 集成测试 |
| M6-A6 | 前端 Base 设置「MCP」页签 + mock + e2e |

### 1.10 一个 tools/list 的样例（形状照这个来）

~~~json
{ "name": "queryRecords",
  "description": "按条件查记录。table 收表名或表 id；filter 是 [{field, op, value}] 数组；limit 最多 200。",
  "inputSchema": {
    "type": "object",
    "properties": {
      "table":  { "type": "string", "description": "表名或表 id" },
      "filter": { "type": "array", "items": { "type": "object",
        "properties": {
          "field": { "type": "string" },
          "op":    { "type": "string", "enum": ["eq","neq","like","nlike","in","gt","lt","gte","lte","blank","notblank","checked","notchecked","allof","anyof","nallof","nanyof"] },
          "value": {}
        },
        "required": ["field","op"] } },
      "conj":   { "type": "string", "enum": ["and","or"], "default": "and" },
      "sort":   { "type": "array", "items": { "type": "object",
        "properties": { "field": {"type":"string"}, "direction": {"type":"string","enum":["asc","desc"]} },
        "required": ["field","direction"] } },
      "limit":  { "type": "integer", "minimum": 1, "maximum": 200 },
      "cursor": { "type": "string" },
      "fields": { "type": "array", "items": { "type": "string" } }
    },
    "required": ["table"]
  } }
~~~

其余 10 个工具同形：`type: "object"` + `properties` + `required`；不放 `additionalProperties`（客户端实现差异大）。

---

## 2. LDAP 登录

### 2.1 配置（全是环境变量；不设 `MT_LDAP_URL` 就完全不启用）

| 变量 | 默认 | 说明 |
|---|---|---|
| `MT_LDAP_URL` | 空 = 关闭 | `ldap://host:389` 或 `ldaps://host:636`；也接受 `ldap://host`（默认 389） |
| `MT_LDAP_STARTTLS` | `false` | `true` = 连上后发 StartTLS 再绑 |
| `MT_LDAP_NO_TLS_VERIFY` | `false` | 跳过证书校验（**只给内网自签证书调试**；为 true 时启动打一条 warn） |
| `MT_LDAP_BIND_DN` | 空 = 匿名搜索 | 服务账号 DN，用于搜索用户 |
| `MT_LDAP_BIND_PASSWORD` | 空 | 服务账号密码 |
| `MT_LDAP_BASE_DN` | **必填**（启用时） | 搜索起点，如 `ou=people,dc=example,dc=org` |
| `MT_LDAP_USER_FILTER` | `(|(mail={login})(uid={login}))` | 用户过滤；`{login}` 替换成登录名（做了 LDAP 转义） |
| `MT_LDAP_ATTR_MAIL` | `mail` | 取邮箱的属性 |
| `MT_LDAP_ATTR_NAME` | `displayName` | 取显示名的属性（没有就退回 `cn`，再没有就用登录名） |
| `MT_LDAP_EMAIL_DOMAIN` | 空 | 目录里没有邮箱属性时用 `<uid>@<这个域名>` 造一个；空 = 没有邮箱就拒绝登录 |
| `MT_LDAP_DEFAULT_ROLE` | `editor` | 第一次登录建号时给的角色（viewer / commenter / editor / admin；owner 不允许） |
| `MT_LDAP_TIMEOUT_SECS` | `5` | 连接 / 搜索 / 绑定的总超时 |
| `MT_LDAP_LOGIN_HINT` | 空 | 登录页那一行灰字（§3.2） |

启用时启动期校验：`MT_LDAP_URL` 与 `MT_LDAP_BASE_DN` 必须同时有；URL 解析不了、角色不认识、超时不是正整数 → 退出码 2（`CONFIG_INVALID` + `details {key,value}`，与其它配置同形）。

### 2.2 登录流程

`POST /api/v1/auth/login` 的体不变：`{ email, password }`（`email` 这一格既收邮箱也收目录里的登录名 —— 启用 LDAP 时前端把标签改成「账号或邮箱」）。

顺序（**先本地，后目录**）：

1. 限流照旧（IP + 登录名，15 分钟 10 次）。被挡住直接 429 `RATE_LIMIT_EXCEEDED`。
2. 按邮箱找本地账号；这个账号**有本地密码**且校验通过 → 正常登录（不看目录）。
3. 否则（账号不存在 / 没有本地密码 / 本地密码不对）且启用了 LDAP：走目录。
   1. 服务账号（或匿名）bind → 用 `MT_LDAP_USER_FILTER` 在 `MT_LDAP_BASE_DN` 下搜索，最多取 1 条；
   2. 用搜到的 DN + 用户给的密码做 simple bind：成功 = 凭据正确；
   3. 取出邮箱 / 显示名；
   4. 按邮箱找账号：有 → 绑上 DN（`source` 保持 `local` 若有本地密码，否则改成 `ldap`）、刷新显示名；没有 → 建号（`source = ldap`、无本地密码、`MT_LDAP_DEFAULT_ROLE`）并加入空间；
   5. 账号 `status = disabled` → 403 `FORBIDDEN`「账号已停用」（目录里能绑也不放行，停用是本地决定）；
   6. 发会话，回 `Me`（与本地登录完全同形）。
4. 目录里查不到 / 密码不对 / 有多个同名 → 统一 401 `INVALID_CREDENTIALS`「账号或密码不对」（不区分是哪一种，与本地登录一致）。
5. 目录连不上 / 超时 / 协议错 → 503 `LDAP_UNAVAILABLE`（**不回 401**：不能让人以为是密码错）。

要点：**本地密码永远优先**。引导 owner 用 `/auth/setup` 设的本地密码随时能进来，目录挂了也锁不住（break-glass）。

### 2.3 实例状态与「我是谁」

`GET /api/v1/auth/status` 多一项：

~~~json
{ "setupRequired": false, "ldap": { "enabled": true, "defaultRole": "editor", "hint": "用公司目录的账号登录" } }
~~~

- 没启用 LDAP 时**不带** `ldap` 这个键（前端据此判断，不看 `enabled: false`）。
- `setupRequired` 语义不变（引导用户还没有本地密码）：启用 LDAP 也不改它 —— 第一次部署仍然先走 `/auth/setup` 设 owner 的本地密码，这是唯一的 owner 来源（D11）。
- `hint` 来自 `MT_LDAP_LOGIN_HINT`，默认空。

`GET /api/v1/auth/me` 的 `user` 多一个 `source: "local" | "ldap"`，前端据此决定密码页签显示「改密码」还是「密码由目录管理」。

### 2.4 改密码

`PUT /api/v1/auth/me/password`：`source = ldap` **且** 没有本地密码 → **409** `LDAP_MANAGED`「这个账号的密码由目录管理，请到目录里改」。有本地密码的（包括绑了 DN 的 owner）照旧能改。

### 2.5 数据模型（migration 0014 的另一半）

~~~sql
ALTER TABLE mt_meta.app_user
    ADD COLUMN source  text NOT NULL DEFAULT 'local' CHECK (source IN ('local', 'ldap')),
    ADD COLUMN ldap_dn text;
-- 一个 DN 只绑一个账号；解绑后可以再绑
CREATE UNIQUE INDEX app_user_ldap_dn_unique ON mt_meta.app_user (ldap_dn) WHERE ldap_dn IS NOT NULL;
COMMENT ON COLUMN mt_meta.app_user.source IS '账号来源：local = 有本地密码；ldap = 密码在目录里，本地改不了';
COMMENT ON COLUMN mt_meta.app_user.ldap_dn IS '绑定的目录 DN；LDAP 登录按邮箱找到账号后写入，用来排查「这个人是目录里的谁」';
~~~

既有账号一律 `source = local`（DEFAULT 就是它，不用回填）。

### 2.6 目录客户端（mt-auth）

~~~rust
pub struct DirUser {
    pub dn: String,
    pub email: String,
    pub name: String,
}

/// 目录只回答一件事：这组凭据是不是真的，真的话这个人是谁。
pub trait Directory: Send + Sync {
    fn authenticate<'a>(&'a self, login: &'a str, password: &'a str)
        -> BoxFut<'a, Result<Option<DirUser>, AppError>>;
}

pub struct LdapDirectory { cfg: LdapConfig }                            // ldap3 0.12 + tls-rustls-ring
pub struct StaticDirectory { users: Vec<(String, String, DirUser)> }   // 测试与 mock 用
~~~

- 空密码直接返回 `Ok(None)`（LDAP 的空密码 bind 是匿名绑定，会「成功」——必须自己挡）。
- 密码里的非 ASCII 原样发（simple bind 走 UTF-8 字节），不做转义。
- 搜索时 `{login}` 用 `ldap_escape` 转义（ldap3 提供），防过滤器注入。
- 整个流程用 `tokio::time::timeout` 包住。
- 放 `mt-auth`：它是唯一碰凭据的 crate，mt-db 与 mt-api 都依赖它。

### 2.7 分片

| 片 | 内容 |
|---|---|
| M6-B1 | 错误码、migration 0014 的 app_user 两列、`mt-auth` 的 `Directory` trait + `LdapDirectory` + `StaticDirectory` + 单测（转义、空密码、超时、多结果） |
| M6-B2 | `mt-db` 的账号来源读写：按邮箱找 / 建 LDAP 账号 / 绑 DN / 刷新显示名 / 建号即入空间 |
| M6-B3 | `mt-api` 登录接目录 + `status` / `me` 的新字段 + 改密码 409 + 集成测试（假目录） |
| M6-B4 | 前端登录页（账号或邮箱、提示语）+ 账号设置里 LDAP 账号的密码提示 + mock |
| M6-B5 | 真目录联调（本机 OpenLDAP 容器）+ 文档 |

### 2.8 实现约定（落地时定下来的细节）

- **启用但配置不完整就起不来**：`MT_LDAP_URL` 给了、`MT_LDAP_BASE_DN` 没给 → 退出码 2（`CONFIG_INVALID`，`details {key, value}`）。宁可起不来，也别带着半套配置跑：那样所有人都会被 503 挡在门外，还查不出原因。
- **`MT_LDAP_USER_FILTER` 里没有 `{login}` 占位**时不报错，只打一条 warn（每次都用同一个过滤器搜，登录名不参与筛选）。给自定义过滤器留余地，但让运维知道自己在干什么。
- **`MT_LDAP_EMAIL_DOMAIN` 允许带前导 at 符号**（`@example.org` 与 `example.org` 等价）。
- **`MT_LDAP_NO_TLS_VERIFY = true`** 时启动打一条 warn。
- **建号那一刻就把 DN 写进 `ldap_dn`**（不是「下次登录再补」），排查「这个人是目录里的谁」时一条 SQL 就够。
- **目录账号的显示名每次登录都按目录刷新**（`displayName` → `cn` → 登录名），本地改的名字会被覆盖 —— 目录是这类账号的唯一事实来源。
- **停用（`status = disabled`）优先于目录**：目录里能绑也不放行，回 403 `FORBIDDEN`「账号已停用」。
- **mock（`MT_MOCK=1`）**：`/auth/status` 恒回 `ldap.enabled = true`（hint 写明 mock 账号），固定目录账号 `ldap-user` / `ldap-pass`，第一次登录建号（`source = ldap`、`editor`）；`PUT /auth/me/password` 对这类账号回 409 `LDAP_MANAGED`。
- **e2e**：`web/scripts/e2e.mjs` 最后一步先看 `/auth/status` 有没有 `ldap` —— 有才跑（`MT_E2E_LDAP_LOGIN` / `MT_E2E_LDAP_PASSWORD` / `MT_E2E_LDAP_NAME`，默认 `zhangsan` / `zhangsan-pw` / `张三`），没接目录的部署跳过并打印一行说明。CI 没接目录，所以这一步在 CI 里是跳过的；真目录联调在本机做。
- **登录页**：`hint` 为空时前端显示默认的「用目录账号登录」（后端不替前端编这句话）。`data-login-hint` 与 `data-login-ldap="1"` 只在接了目录时出现；`data-login-form` 的标签文字从「邮箱」变成「账号或邮箱」，`type` 从 `email` 变成 `text`（登录名不一定是邮箱）。`data-login-email` / `data-login-password` 两个钩子名字不变（e2e 与冒烟脚本都按它们找）。
- **账号设置的密码页签**：`me.user.source === 'ldap'` 时整块换成 `data-account-password-ldap` 的说明（不发请求），否则照旧是表单 `data-account-password`。
- **`/auth/me` 的 `user.source`** 是必填字段（前端据此分支），本地账号回 `"local"`。`/auth/status` 的 `ldap` 键**只在启用时出现**（没启用时连键都没有，不是 `enabled: false`）。`ldap.defaultRole` 原样回 `MT_LDAP_DEFAULT_ROLE`（`owner` 配不出来，启动就拒）。
- **目录登录不写额外字段**：`via` 仍是 `session`。
- **登录失败的限流 key 用登录名归一化后的值**（小写去空白）：目录账号用 uid 登录时也是同一套计数，试错照样被限。
- **本机真目录联调**（2026-12-12 实测）：OpenLDAP 容器 `mtable-ldap`（`ldap://127.0.0.1:3890`，`ou=people,dc=mtable,dc=test`，`cn=admin,dc=mtable,dc=test` / `adminpass`），`zhangsan` / `zhangsan-pw`（张三、`zhangsan@mtable.test`）、`lisi` / `lisi-pw`。实测：uid 与邮箱都能当登录名、错密码与不存在都 401、`source = ldap`、`LDAP_MANAGED` 409、本地 owner 密码照旧能进、把 URL 指到死端口回 503。`crates/mt-auth/tests/ldap_live.rs` 跑真目录（`MT_TEST_LDAP_URL` 没设就跳过）。

---

## 3. 给前端的约定

### 3.1 MCP 的 key 管理页

入口：**Base 设置 →「MCP」页签**（`/bases/:baseId/settings/mcp`），与「导入导出」「回收站」并列。

- 列表每行：名字、能力（只读 / 可读写）、创建人、创建时间、最近使用、过期时间、撤销按钮。撤销要二次确认（弹窗写明「用这个 key 的智能体立刻失效」）。
- 顶部「新建 key」：名字、能力（单选：只读 / 可读写）、有效期（30 / 90 / 180 / 365 天，与个人令牌同一套选项）。
- 建完弹出**唯一一次**的明文 + 复制按钮 + 一段可直接粘的配置样例：

~~~json
{ "mcpServers": { "mtable": { "type": "http",
  "url": "http://<你的地址>/api/v1/mcp",
  "headers": { "X-API-Key": "mtk_…" } } } }
~~~

- 空态一句话：「还没有 key。建一个之后，Claude Desktop / Cursor 这类智能体就能读写这个 Base 的数据。」
- 只读成员看不到这个页签（editor 起）。

### 3.2 登录页

- 启用 LDAP 时：标签「账号或邮箱」，下面一行灰字（`hint` 或默认「用目录账号登录」），不再显示「去设置」链接（`setupRequired` 为 true 时仍然显示）。
- 登录失败的提示与现在一致（不区分账号不存在 / 密码错）；`LDAP_UNAVAILABLE` 单独一句「目录暂时连不上，稍后再试或联系管理员」。
- 账号设置 → 密码页签：`source = ldap` 且没有本地密码时整块换成说明文字，不发请求。

### 3.3 mock（`MT_MOCK=1`）

- `/api/v1/mcp` 回一个最小实现：`initialize` / `tools/list` / `tools/call`，11 个工具都作用在内存 Base 上；key 校验只认 mock 里建出来的那几个。
- key 管理三个接口走内存。
- 登录：mock 的目录用固定账号（`ldap-user` / `ldap-pass`），第一次登录建号；`/auth/status` 回 `ldap.enabled = true`。

---

### 3.4 目录登录（M6-B 落地）

- 登录页：`getAuthStatus()` 回 `ldap` 就切换文案（§2.8）。没接目录的部署一切照旧。
- 账号设置的密码页签：`me.user.source === 'ldap'` → 换成说明（`data-account-password-ldap`），不发请求。
- 类型：`MeUser.source: 'local' | 'ldap'`（必填）、`AuthStatus.ldap?: LdapStatus`（`LdapStatus { enabled, defaultRole, hint }`）。
- 错误文案：`LDAP_MANAGED` → 「密码由目录管理」；`LDAP_UNAVAILABLE` → 「目录暂时连不上，稍后再试或联系管理员」。
- 这些都在 `web/src/api/auth.ts`、`web/src/features/auth/LoginPage.tsx`、`web/src/features/auth/AccountDrawer.tsx` 里；mock 在 `web/mock/handlers-auth.ts`。
## 4. 落地顺序与验收

| 片 | 内容 | 闸门 |
|---|---|---|
| M6-A1…A6 | MCP（见 §1.9） | 每片 cargo fmt / clippy / test 全绿；A4 之后集成测试覆盖 11 个工具 + 越界 + 只读 key |
| M6-B1…B5 | LDAP（见 §2.7） | 同上；B3 之后集成测试用假目录覆盖「建号 / 绑 DN / 停用 / 目录挂了 503 / 本地密码优先」，B5 用真目录跑一遍 |
| M6-C | 收尾：文档（README、说明书 §2.6、技术方案 §7、页面清单 p16）、e2e 两步、真机冒烟 | 全绿 |

### 验收（合同级，逐条真跑）

1. **key 只能碰一个 Base**：给 Base A 建 key，用 `queryRecords{table:"B 的表"}` → `isError: true` + 404 `MCP_BASE_MISMATCH`；用这个 key 调 `/api/v1/bases` → 401。
2. **智能体真能干活**：用 curl 按 JSON-RPC 走完 initialize → tools/list → getTableSchema → createRecords → queryRecords（带筛选排序）→ aggregate → updateRecords → deleteRecords，数据在界面上立刻能看到，历史里操作者是「智能体」（`actorKind: "mcp"`）；再用 Claude Desktop 手测一次。
3. **只读 key 写不了**：`scopes: ["read"]` 的 key 调 `createRecords` → `isError: true` + 403 `FORBIDDEN`。
4. **撤销立刻生效**：撤销后同一个 key 再调 → 401 `MCP_KEY_INVALID`。
5. **LDAP 登录**：目录里的账号（本机 OpenLDAP 容器里造的 `zhangsan`）第一次登录 → 建号、成为成员、能进 Base；第二次直接进；把目录里密码改了之后旧密码登不进、新密码能进。
6. **本地密码优先**：引导 owner 在启用 LDAP 后仍能用自己的本地密码登录（把 `MT_LDAP_URL` 指向黑洞地址也不影响）。
7. **目录挂了不误判**：把 `MT_LDAP_URL` 指向不存在的端口 → 登录回 503 `LDAP_UNAVAILABLE`，不是 401。
8. **LDAP 账号改不了密码**：LDAP 建出来的账号 `PUT /auth/me/password` → 409 `LDAP_MANAGED`。

### 验收结果（2026-12-12 真跑）

| 条 | 怎么验的 | 结果 |
|---|---|---|
| 1. key 只碰一个 Base | 集成测试 `m6a_mcp` + 真机冒烟 + e2e ⑮：越界的表 404 `MCP_BASE_MISMATCH`、按 id 越界同码；MCP key 调 `/api/v1/bases` → 401 `AUTHENTICATION_REQUIRED` | ✅ |
| 2. 智能体真能干活 | e2e ⑮：initialize → tools/list（11 个）→ getTableSchema → createRecords（金额 66）→ 界面不刷新就看到；集成测试还覆盖 queryRecords / aggregate / updateRecords（带 expectedVersion）/ deleteRecords，历史 `actorKind = "mcp"`（`drain_once` 之后查 `revisions`） | ✅（用 curl 验证协议，未在 Claude Desktop 手动测试） |
| 3. 只读 key 写不了 | 集成测试：`scopes: ["read"]` 调 createRecords → `isError: true` + `FORBIDDEN`，读照常 | ✅ |
| 4. 撤销立刻生效 | 集成测试 + e2e ⑮：撤销后同一个 key → 401 `MCP_KEY_INVALID` | ✅ |
| 5. LDAP 登录 | 本机真目录（OpenLDAP 容器）：`zhangsan` 第一次登录建号、`source = ldap`、`role = editor`、绑上 `ldap_dn`；第二次（换用邮箱当登录名）直接进、库里仍只有 1 个账号；`ldappasswd` 改目录密码后旧密码 401、新密码 200（已改回） | ✅ |
| 6. 本地密码优先 | 把 `MT_LDAP_URL` 指到 `ldap://127.0.0.1:1` 另起一个实例：owner 本地密码 200 | ✅ |
| 7. 目录挂了不误判 | 同上实例：目录账号登录 → 503 `LDAP_UNAVAILABLE`（「目录连不上（建立连接）：Connection refused」），不是 401 | ✅ |
| 8. LDAP 账号改不了密码 | 真机冒烟 + e2e ⑯：`PUT /auth/me/password` → 409 `LDAP_MANAGED`；前端密码页签整块换成说明 | ✅ |

真机冒烟脚本（不入库）：`/tmp/m6b-smoke.mjs` 对 vite 5199 → API 8181，全绿（登录页标签与提示语、目录账号直接进、密码页签说明、显示名取自目录）；截图 `/tmp/m6b-smoke-1-login.png`、`-2-password.png`、`-3-profile.png`。

e2e `web/scripts/e2e.mjs` ⑯ 接入测试目录后，17 个步骤全部通过。

### 明确不做

- 目录同步（批量导入 / 停用 / 改角色）、组到角色的映射、多目录、OIDC。
- MCP 的 resources / prompts / sampling / elicitation / 流式（SSE）。
- MCP 创建和修改视图，以及自动化与仪表盘管理。
- 附件上传 / 下载的 MCP 工具（P1）。

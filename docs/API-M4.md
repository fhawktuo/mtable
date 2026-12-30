# M4 接口合同 v1（2026-12-11）

前后端都以本文为准；**改合同先改本文**。范围 = 技术方案 §7 的「M4 能协作」，验收是「两个账号同时编辑不打架」：
身份与会话（§1）、成员与邀请（§2）、权限判定点（§3）、实时（§4）、评论（§5）、关注与系统通知（§6），
给前端的约定（§7）与落地顺序（§8）。

沿用 [API-M1.md](API-M1.md) 的通用约定（§0）、Record 形状（§1）、筛选排序（§3）、给前端的约定（§4）；
操作者 `actor` 与变更捕获见 [API-M3.md](API-M3.md) §0。

落地状态（随分片更新）：§1–§6 全部落地（M4-A 身份与会话、M4-B 成员与邀请、M4-C 权限钩子、M4-D 实时、M4-E 评论与通知、收尾验收，2026-12-11）；
只有 §1.7 可信代理登录没做（后置）。验收结果见 §8。

## 0. 身份、角色与总则

### 0.1 两种凭据

| 凭据 | 形态 | 谁用 |
|---|---|---|
| 会话 | Cookie `mt_session=<随机串>`（HttpOnly、SameSite=Lax；https 下带 Secure） | 浏览器 |
| 个人令牌 | `Authorization: Bearer mt_<随机串>` | 脚本、定时任务 |

- 两种凭据在库里都**只存哈希**（SHA-256），明文只在创建时出现一次。
- 公开面（公开表单 `/public/forms/*`、登录 / 设置 / 邀请的接受、`/healthz`、`/readyz`）不要凭据。
- SSE（§4）只认 Cookie：浏览器的 `EventSource` 带不了请求头。

### 0.2 角色（空间级）

一个部署目前只有一个空间（启动引导写入的「我的空间」）。角色挂在空间的成员上，**空间里的成员能看到全部 Base**；
Base 级单独授权另行规划。按表和角色配置数据权限见 §3。

| 角色 | 能做 |
|---|---|
| viewer | 只读：看 Base、表、视图、记录、历史、仪表盘、自动化的配置与运行日志、评论 |
| commenter | viewer 的全部 + 发评论、表情回应、解决讨论、关注记录 |
| editor | commenter 的全部 + 增删改 Base / 表 / 字段 / 视图 / 仪表盘、增删改记录、管理自动化与 Webhook、生成视图分享链接 |
| admin | editor 的全部 + 管理成员与邀请（**不能动 owner**） |
| owner | admin 的全部 + 授予 / 收回 owner、改其它 owner 的角色、移除 owner |

任何人都能改自己的资料与密码、管理自己的会话与令牌。

与说明书 §2.6 的出入：那里 Workspace 一行写的是 owner / creator / editor / commenter / viewer / no-access；
这里的取值以库里的约束为准（建表时就是这五个）：**creator 与 editor 合并**（都能建 Base、改结构），管成员的叫 admin，
「no-access」就是「不是成员」。



### 0.3 判定规则（都在服务端）

1. **每个接口都判**，前端只是不显示入口。做法：路由按「最低角色」分组（公开 / 登录即可 / 只认会话 / viewer / commenter / editor / admin），
   每组进门前先过一道门（`crates/mt-api/src/identity.rs`），不够格在门上就被挡掉；处理函数里用 `Ident` 取身份，
   拿不到身份的类型上就编译不过。`crates/mt-api/src/lib.rs` 的 `router` 里「哪个接口在哪一组」是唯一出处；
   另有一条契约测试把每个路由匿名打一遍，不在公开清单里的必须 401（§3.1）。
2. **不可读 = 404**：空间里不存在或已删除的资源，与「存在但你无权看」不区分（`RESOURCE_NOT_FOUND`），防枚举。
3. **角色不足 = 403** `FORBIDDEN`，`message` 写明「需要 xx 权限」。
4. **没登录 = 401** `AUTHENTICATION_REQUIRED`；带着 Cookie 但会话已过期 / 被撤销 = 401 `SESSION_EXPIRED`
   （前端两种都当「需要重新登录」）。
5. **不是成员**：已登录但不在任何空间 → `GET /auth/me` 返回 `workspace: null`；访问业务接口一律 403 `FORBIDDEN`。
6. **停用的账号**（`status = disabled`）：登录 403，全部会话立即失效，令牌也失效。
7. **个人令牌**：能力上限是 **editor**（即使本人是 admin / owner），并且受 scope 限制（`read` = 只读；`read, write` = 可写）。
   成员、邀请、会话、令牌这些管理类接口一律不接受令牌（403 `TOKEN_PRIVILEGE_REFUSED`）；改自己的资料 / 密码也只认会话（`GET /auth/me` 两种凭据都行）。
   本人角色低于令牌能力时按本人角色算（viewer 的令牌写不了）。
   `write` scope 只对「最低角色 ≥ commenter」的组才要求：只读令牌可以调 viewer 组的全部接口——包括用 POST 做的查询（search / stats / kanban / events）
   和给自己的通知标已读。
8. **自动化以创建者身份执行，每次运行重新判权**（技术方案 D10）：创建者已不是成员、或角色低于 editor，
   这次运行直接失败，`error` 写「创建者已不在空间或权限不足」。公开表单提交不需要登录，操作者 `kind = public_form`。

### 0.4 本里程碑新增的错误码（注册表只增不改；改码先改 `mt-core/src/error.rs` 再同步说明书 §8）

| code | HTTP | 场景 |
|---|---|---|
| `INVALID_CREDENTIALS` | 401 | 邮箱或密码不对（两种情况同一句话、同一状态码） |
| `SETUP_CLOSED` | 409 | 首次设置已完成，`/auth/setup` 关闭 |
| `ACCOUNT_EXISTS` | 409 | 接受邀请时要建的邮箱已有账号（应登录后再加入） |
| `INVITE_UNAVAILABLE` | 404 | 邀请链接不存在、已过期、已撤销或已使用（四种不区分） |

已有的会用到：`AUTHENTICATION_REQUIRED` / `SESSION_EXPIRED`（401）、`FORBIDDEN` / `ADMIN_REQUIRED` /
`ORIGIN_REJECTED` / `TOKEN_PRIVILEGE_REFUSED`（403）、`LAST_OWNER`（409）、`TOKEN_EXPIRY_REQUIRED`（400）、
`RATE_LIMIT_EXCEEDED`（429）、`DUPLICATE_VALUE`（409，邮箱已被占用）。

### 0.5 跨站请求防护

- Cookie 是「自动带上」的凭据，所以**用 Cookie 发的非 GET 请求必须带 `Origin`，且与请求对外的来源同源**
  （scheme + host + port 一致；对外来源 = `X-Forwarded-Proto` / `X-Forwarded-Host`，没有就取 `Host`）。
  另可在系统设置里给 `general.allowedOrigins`（逗号分隔的完整来源，原 `MT_ALLOWED_ORIGINS`；API-M9）追加白名单。不符 → 403 `ORIGIN_REJECTED`。
- 用 `Authorization: Bearer` 的请求不受此限（令牌不是浏览器自动带的）。
- 没有 `Origin` 的 Cookie 请求：浏览器对 POST / PUT / PATCH / DELETE 一定带 `Origin`，所以同样 403。

## 1. 账号与会话

### 1.1 实例状态（公开）

`GET /api/v1/auth/status` → 200

```json
{ "setupRequired": true }
```

`setupRequired` = 这个空间还没有任何成员设过密码（新装实例 true；设过一次之后永远是 false）。

### 1.2 首次设置（公开；仅 `setupRequired = true` 时可用）

`POST /api/v1/auth/setup`

```json
{ "email": "me@example.com", "name": "张三", "password": "至少 8 位" }
```

给启动引导写入的默认 owner 设邮箱、名字、密码，并直接登录（`Set-Cookie`）。→ 201，响应体同 `GET /auth/me`。

- 邮箱 5–254 字符、合法、不区分大小写地唯一；名字 1–50 字符；密码 8–128 字符，不要求复杂度。
- 已设置过 → 409 `SETUP_CLOSED`。旧实例（M3 及以前的数据）升级后：打开页面先看到这一屏，设完密码数据原样都在。

### 1.3 登录 / 登出（公开）

`POST /api/v1/auth/login` `{"email": "…", "password": "…"}` → 200，响应体同 `GET /auth/me` + `Set-Cookie`。

- 邮箱不存在与密码错误都回 401 `INVALID_CREDENTIALS`「邮箱或密码不对」；账号查不到时也照样跑一次密码哈希（不暴露时序）。
- 同一 `IP + 邮箱` 15 分钟内错 10 次 → 429 `RATE_LIMIT_EXCEEDED`，提示「试错次数太多，请 15 分钟后再试」（进程内计数）。
- 停用的账号 → 403 `FORBIDDEN`「账号已停用」。

`POST /api/v1/auth/logout` → 204。撤销当前会话、清 Cookie；没登录也回 204。

### 1.4 我是谁

`GET /api/v1/auth/me` → 200

```json
{
  "user": { "id": "…", "name": "张三", "email": "me@example.com", "createdAt": "…" },
  "workspace": { "id": "…", "name": "我的空间", "slug": "default", "role": "owner" },
  "via": "session"
}
```

`workspace` 为 `null` = 账号在、但不在任何空间。`via` = `session` | `token`。

`PATCH /api/v1/auth/me` `{"name": "…", "email": "…"}` → 200（同上）。邮箱已被别的账号占用 → 409 `DUPLICATE_VALUE`，
`details.field = "email"`。

`PUT /api/v1/auth/me/password` `{"currentPassword": "…", "newPassword": "…"}` → 204。
`currentPassword` 不对 → 400 `VALIDATION_FAILED`，`details.field = "currentPassword"`。
改完**撤销其它全部会话**（当前这个保留）。

### 1.5 会话

| 接口 | 说明 |
|---|---|
| `GET /api/v1/auth/sessions` | 当前账号的全部有效会话，新的在前 |
| `DELETE /api/v1/auth/sessions/{id}` | 撤销一个 → 204；撤销当前这个等于登出 |

```json
{ "items": [
    { "id": "…", "current": true, "createdAt": "…", "lastSeenAt": "…",
      "expiresAt": "…", "absoluteExpiresAt": "…", "ip": "192.168.1.20", "userAgent": "Mozilla/5.0 …" }
] }
```

- **闲置 12 小时**过期（`expiresAt` 随使用往后推，最多每 5 分钟写一次库）；**绝对期限 30 天**
  （`absoluteExpiresAt`，登录时定死，不往后推）。过期或被撤销后再用 → 401 `SESSION_EXPIRED`。
- 会话不是成员也能存在（被移出空间后仍登录着，只是什么都看不了，见 §0.3 第 5 条）。

### 1.6 个人令牌

| 接口 | 说明 |
|---|---|
| `GET /api/v1/auth/tokens` | 本人全部未过期的令牌 → `{ "items": [...] }`，不带 `token` |
| `POST /api/v1/auth/tokens` | `{"name": "同步脚本", "scopes": ["read", "write"], "expiresAt": "2027-06-01T00:00:00.000Z"}` → 201 |
| `DELETE /api/v1/auth/tokens/{id}` | 撤销 → 204 |

```json
{ "id": "…", "name": "同步脚本", "scopes": ["read", "write"],
  "createdAt": "…", "lastUsedAt": null, "expiresAt": "2027-06-01T00:00:00.000Z",
  "token": "mt_只在创建时出现一次" }
```

- `name` 1–50 字符；`scopes` 是 `read`、`read + write` 两种之一（不能只有 `write`）。
- **必须填过期时间**，且不超过一年：没填或超了 → 400 `TOKEN_EXPIRY_REQUIRED`。
- 令牌的请求超过 scope（如 `read` 令牌发写请求）→ 403 `TOKEN_PRIVILEGE_REFUSED`。
- 限定 Base、IP 白名单：本里程碑不做。

### 1.7 可信代理登录（可选；默认关闭，M4 最后一片）

> **状态：没做**（2026-12-11 验收时将此功能推迟，以下为预留约定）。

其他应用已使用反向代理统一认证时，可以不再输一次密码：

- `MT_AUTH_PROXY_HEADER`（如 `Remote-Email`）设了才启用；请求带了这一个头，就按头里的邮箱找人：
  已有且未停用的账号 → 直接以它的身份处理这次请求（不建会话）。
- 设了 `MT_AUTH_PROXY_SECRET` 时，请求还必须带 `X-MT-Auth-Key: <同一个值>`，否则当没有头（防内网直连伪造）。
- 头里的邮箱没有账号：设了 `MT_AUTH_PROXY_DEFAULT_ROLE` 才自动建号并按这个角色加入空间；没设 → 403 `FORBIDDEN`。
- 启用后 `/auth/status` 多一项 `"proxy": true`；密码登录照常可用。

## 2. 成员与邀请

### 2.1 成员

| 接口 | 至少 | 说明 |
|---|---|---|
| `GET /api/v1/members` | viewer | 全部成员。给 `@` 候选和「谁在看」用 |
| `PATCH /api/v1/members/{userId}` `{"role": "editor"}` | admin | 改角色 → 200 |
| `DELETE /api/v1/members/{userId}` | admin | 移出空间 → 204；本人调用 = 自己退出（最后一个 owner 不行） |

```json
{ "members": [
    { "userId": "…", "name": "张三", "email": "me@example.com", "role": "owner", "joinedAt": "…" }
] }
```

- `email` 只有 admin / owner 看得到，其它角色是 `null`。
- admin 只能改 / 移除 **admin 及以下**；碰 owner → 403 `ADMIN_REQUIRED`「只有所有者能管理所有者」。
- 降级或移除**最后一个 owner** → 409 `LAST_OWNER`。
- 移出空间不删账号、不删他建的数据（记录的 `createdBy`、历史的 `actor` 仍然指向他）。被移出或自行退出时取消该空间的记录关注，再次加入后需重新关注。

### 2.2 邀请

没有邮件服务，所以邀请是**一条链接**，管理员自己发过去（微信 / 群里贴）。链接一次性，默认 7 天有效。

| 接口 | 至少 | 说明 |
|---|---|---|
| `GET /api/v1/invites` | admin | 还能用的邀请（没接受、没撤销、没过期）→ `{ "items": [ … ] }`，`url` 为 `null` |
| `POST /api/v1/invites` `{"role": "editor", "email": "可选", "expiresInDays": 7}` | admin | → 201，带 `url` |
| `POST /api/v1/invites/{id}/rotate` | admin | 换一条新链接，旧的立即作废 → 200，带 `url`；有效期按这条邀请原来的天数从头算（已用过 / 已撤销的 → 404） |
| `DELETE /api/v1/invites/{id}` | admin | 撤销 → 204（重复撤销也是 204；没有这条 → 404） |
| `GET /api/v1/public/invites/{token}` | 公开 | 链接打开时看到的邀请信息 |
| `POST /api/v1/public/invites/{token}/accept` | 公开 | 接受邀请 |

```json
{ "id": "…", "role": "editor", "email": "him@example.com", "createdAt": "…",
  "expiresAt": "…", "acceptedAt": null, "revokedAt": null, "url": "https://<来源>/invite/<token>" }
```

- `role` 最多到 admin（只有 owner 能发 owner 的邀请）；`expiresInDays` 1–30，默认 7。
- `url` 只在创建和 rotate 时出现（库里只存令牌的哈希，列不出来）。
- `email` 填了，接受时必须是这个邮箱。
- 这几个管理接口（改角色、邀请的增 / 换 / 撤 / 列）和本人退出都**只认登录会话**，用个人令牌调 → 403 `TOKEN_PRIVILEGE_REFUSED`（§0.3 第 7 条）；`GET /members` 令牌也能调。

链接信息（公开）：`{"workspaceName": "我的空间", "role": "editor", "email": "him@example.com 或 null", "expiresAt": "…"}`。
链接不存在 / 过期 / 撤销 / 已用 → 404 `INVITE_UNAVAILABLE`。

接受：

- 新账号：`POST /api/v1/public/invites/{token}/accept` `{"name": "…", "email": "…", "password": "…"}`
  → 201，建号 + 按邀请的角色加入 + 登录（`Set-Cookie`），响应体同 `GET /auth/me`。校验同 §1.2。
- 这个邮箱已经有账号 → 409 `ACCOUNT_EXISTS`。前端引导去登录（`/login?redirect=<这条链接>`），登录后回到链接、以当前身份加入。
- 已登录的人打开链接：带 Cookie 调同一个接口、不传请求体 → 200，按邀请的角色加入（响应体同 `GET /auth/me`）。
  邀请限定了邮箱时，登录的账号必须是这个邮箱（否则 400 `VALIDATION_FAILED`，`details.field = "email"`）。
- 已经是成员 → 200，什么都不改（角色保持现状）。

## 3. 数据权限

数据空间设置 → 数据权限。所有者可以配置管理员及以下角色，管理员可配置编辑者、评论者和只读成员。所有者保留恢复权限。基础角色是权限上限，个人令牌再受原有角色上限约束。未配置时按角色原有能力访问。策略读取或校验失败时拒绝访问。

| 管理接口（需管理员及以上登录会话） | 结果 |
|---|---|
| `GET /api/v1/bases/{id}/permissions` | `{items: Policy[]}`，只列出已保存的组合 |
| `PUT /api/v1/bases/{id}/permissions` | 提交单个 Policy，返回版本加一的 Policy。首次版本为 0。并发冲突返回 409 `WRITE_CONFLICT`，重新加载再编辑 |
| `POST /api/v1/bases/{id}/permissions/preview` | 提交 `{policy,userId}`，预览成员须属于该角色，返回 `{count}`，不保存草稿 |

Policy 包含 `tableId`、`role`、`revision`、`hiddenFieldIds`、`readOnlyFieldIds`、`rowMode` 和 `filter`。行范围取 `all`、`none` 或 `filter`。仅最后一种必须携带非空条件，条件字段必须可见且可直接查询。隐藏与只读不能重叠。撤销限制时保留版本，提交两个空列表、`rowMode=all` 和 `filter=null`。保存和审计写入同一事务。[请求示例](实施方案/01-成员与数据权限.md#a1-联调样例)

受限角色的表响应带 `restricted: true`，只读字段带 `readOnly: true`。对同一数据空间内跨表生效的结构管理、外发、自动化配置等操作要求具备完整数据权限。汇总和条件汇总由结果列自身的可见性控制，配置时应单独检查这类列。受限表的实时数据变更只发送刷新信号，客户端重新按权限取数。

| 场景 | 行为 |
|---|---|
| 取表 / 视图 / 字段列表 | `fields` 里不出现不可见字段 |
| 取记录（列表、搜索、详情、看板、日历 / 甘特的事件、分组汇总、透视、仪表盘取数） | `data` 里抹掉不可见字段；`rowFilter` 并进同一条 WHERE |
| 筛选 / 排序 / 分组引用了不可见字段 | 400 `FILTER_FIELD_UNKNOWN` / `SORT_FIELD_UNKNOWN`（与「字段不存在」不区分） |
| 取一条记录、改、删、点按钮、评论、关注 | 记录不满足 `rowFilter` → 404 `RESOURCE_NOT_FOUND` |
| 新增 / 修改 / 批量写 | 请求体里出现不可见或只读的字段 → 403 `FORBIDDEN`，`details.field = "data.<fieldId>"`；批量里标到单条（`inserts[1].data.<fieldId>`） |
| 批量里改 / 删的记录不满足 `rowFilter` | 404 `RESOURCE_NOT_FOUND`，`details.field = "updates[0].id"`（整个批量回滚） |
| 新增 / 修改后的结果 | 在事务内检查新值，超出行范围返回 403 并回滚。修改和删除先锁行检查旧值 |
| 变更历史 / 事件流 | 明细里抹掉不可见字段；不满足 `rowFilter` 的记录：历史是空列表（和不存在的记录一样，不泄露它在不在），事件流里不出现 |
| 仪表盘取数 | 从 Base 加载策略，每个组件按自己的表取范围。组件引用了不可见字段 → 该组件 `{id, error}`，其它组件照常 |

实现约定（M4-C 已落地，`crates/mt-core/src/scope.rs`、`crates/mt-db/src/*.rs` 的 `*_in`、`crates/mt-api/src/scope.rs`）：

- 生产环境按有效角色加载 `mt_meta.table_policy`。测试可以注入 `AppState.policy`。
- 判定点在 **mt-db 的读 / 写入口**：API 层每个处理函数先算出 `Scope`，再调带范围的 `search_in` / `get_in` / `insert_in` / `update_in` / `delete_in` / `bulk_in` / `stats_in` / `pivot_in` / `kanban_in` / `events_in` / `data_in` / `record_revisions_in` / `table_events_in`。
  新的登录态读写接口沿用这些入口。导入导出任务重新检查已保存的角色和策略版本。
- **读用裁剪后的 schema**：结果里自然没有不可见字段，引用不可见字段的筛选 / 排序就是既有的「字段不存在」（分组是 400 `VALIDATION_FAILED`，`details.field = "groupBy.fieldId"`）。
- **写用完整 schema**：否则修改会把看不见的字段的库内值抹掉、新增会漏掉自动编号和创建时间；落库后再把回给调用方的记录里的不可见字段抹掉。
- 行级条件与用户筛选 AND 在同一条 WHERE 里；按 id 的判定用同一条编译出来的 SQL（没有 Rust 端的筛选求值器）。
- 事件流是取出一页之后再过滤，有行级条件时某页可能偏短。

### 3.1 契约测试（进 CI）

1. **恒假**：把 `Scope` 换成「一行都看不见」，所有读接口必须返回空或 404 —— 任何一条漏了就会被抓到。
2. **逐接口角色**：没登录访问全部业务接口 → 401；viewer / commenter 访问全部写接口 → 403；admin 碰 owner 的管理接口 → 403。
3. **令牌**：`read` 令牌发写请求 → 403 `TOKEN_PRIVILEGE_REFUSED`；令牌访问管理类接口 → 403。

三条都在 `crates/mt-api/tests`：第 1 条在 `m4c_scope.rs`（恒假、藏字段 + 只读字段、行级条件三个用例），第 2、3 条在 `m4_http.rs`。

## 4. 实时

技术方案 D11：SSE + PostgreSQL NOTIFY，**推信号不推数据** —— 信号里没有任何字段值，前端收到后走正常读接口重取，
权限、字段脱敏自然生效。

### 4.1 事件流

`GET /api/v1/events`（Cookie 登录；`Accept: text/event-stream`）

响应头：`Content-Type: text/event-stream`、`Cache-Control: no-cache, no-transform`、`X-Accel-Buffering: no`。
每 15 秒一条心跳注释（`: ping`）。每帧是 `id` + `event` + `data`（一行 JSON）。

**与说明书 §4 的出入**：不按 `baseId` 过滤。空间成员本来就能看全部 Base，信号按空间推，前端按 id 自己挑。

| event | data | 前端做什么 |
|---|---|---|
| `ready` | `{"type": "ready"}` | 重连后**重取当前打开的一切**。页面刚加载时的第一条 `ready` 前端不广播（数据本来就是新的）；服务端的 LISTEN 刚连上 / 断线重连时也会给所有客户端推一条，让大家全量追平 |
| `records.changed` | `{"type", "tableId", "recordIds": [≤100], "truncated": false, "ops": {"insert": 1, "update": 2, "delete": 0}, "actor": {…} 或 null, "at"}` | 重取这张表的数据；打开着的记录抽屉若在 `recordIds` 里也重取 |
| `records.reordered` | `{"type", "tableId", "actor"}` | 重取这张表（保持已加载的条数）。目前没有产生方（还没有拖拽排序的接口），先把事件留在这里 |
| `meta.changed` | `{"type", "baseId", "tableId": null 或 "…", "entity", "id", "op", "actor"}` | 重取对应的列表 / 详情 |
| `comments.changed` | `{"type", "tableId", "recordId", "commentId", "op"}` | 重取这条记录的评论，更新单元格角标 |
| `notifications.changed` | `{"type"}` | 重取未读数 |
| `presence` | 见 §4.2 | 在场头像、「正在编辑」标记 |

- `meta.changed.entity` = `base | table | field | view | dashboard | widget | automation | webhook`；`op` = `create | update | delete`。
- 不回放：`Last-Event-ID` 不认。断线重连后靠 `ready` 全量重取追平，所以**推送延迟 < 1 秒，重连后最终一致**。
- 自己触发的变更也会收到（多标签页一致）；前端对自己发的 `presence` 忽略。
- 同一人最多 5 条并发流（标签页），满了**挤掉最旧的**（不再 429）：浏览器翻页后留下的旧连接要等下一次心跳写失败才会被服务端发现，连着点几页就会攒满，新页面连不上的话就得退避重连、这期间收不到推送。被挤掉的那条直接结束（客户端会重连；翻页留下的旧连接页面早就不在了，重连了也没人看）。一个客户端落后太多（中间丢了信号）就断开它，让它重连重取。

### 4.2 在场（谁在看、谁在编辑）

| 接口 | 说明 |
|---|---|
| `PUT /api/v1/presence` `{"tableId": "…", "recordId": null, "fieldId": null, "state": "viewing"}` | 报一次「我在看 / 在编辑」→ 204 |
| `DELETE /api/v1/presence`（同上请求体） | 离开时主动撤掉 → 204 |

- `state = viewing`：打开一张表时开始报，每 30 秒一次，**90 秒**没再报就算离开。
- `state = editing`：必须带 `recordId`，可带 `fieldId`（整条记录的在编辑不带）。每 5 秒一次，**15 秒**没再报就算结束。
- 请求体里带 `clientId`（每个标签页一个，和打开事件流时用的是同一个），服务端按它记「这条连接报过什么」。
- 服务端只记在内存里（经过同一条 NOTIFY 总线转发，多实例也一致），不落库。
- SSE 推给同一空间的人：`{"type": "presence", "tableId", "recordId", "fieldId", "userId", "userName", "state": "viewing | editing | gone"}`（扁平，不是 `user` 对象）。
- SSE 断开时，这条连接报过的一切都自动变成 `gone`。
- 新连上的流在 `ready` 之后先把当前在场补一遍，后打开的人不用等对方下一次心跳（最长 30 秒）就能看见头像。改名后下一次在场心跳和变更事件会使用新名字，已有连接无需重连。

### 4.3 服务端机制（给实现的约定）

- 记录变更：捕获触发器在写缓冲的同一步 `pg_notify('mt_live', …)`（提交时才发出，回滚不发）。
  负载只有 `tableId / recordId / op / actorId / actorKind`。
- 元数据、评论、通知、在场：处理函数写完库后自己发一条 `pg_notify`。
- 每个实例一条 `LISTEN` 连接；收到的信号先攒 **150 毫秒**再广播：同一张表的记录变更合并成一条
  （`recordIds` 最多 100 个，多了 `truncated: true`），批量删 1000 行不会变成 1000 帧。
- `LISTEN` 是异步接上的，刚启动那一下的信号会丢：所以 LISTEN 连上（含重连）时给所有客户端推一条 `ready`，让大家全量重取追平。

### 4.4 冲突（说明书 §2.7 第 3 条）

已有机制不变：改记录带 `expectedVersion`，版本不符 → 409 `WRITE_CONFLICT`，`details` 带 `current`。
不带 `expectedVersion` 提交 = 直接覆盖。

前端的落地约定（2026-12-11 验收后定稿）：

- **网格里**：提交带的是**打开编辑器那一刻**的版本（不是提交那一刻的）。实时重取会把行刷成别人改后的值，
  所以「别人在我编辑期间改了这一格」一定要撞上 409，不能悄悄盖掉。
- **抽屉里**：按字段合并。草稿只存动过的字段，其余字段跟着最新记录走；别人动了**我正在改的字段**才按开始改时的版本提交（→ 409），
  他改别的字段不打扰我（按最新版本提交，两边的改动都保留）。按钮上的数字 = 我改的字段数。
- **弹窗**：「该记录已被他人修改」直接列出逐字段对比（字段 / 你填的 / 现在的），再选**重新载入（放弃）**或**覆盖（以我的为准）**——
  「查看差异」不是第三个按钮，是弹窗本身。网格和抽屉同一个口径。

## 5. 评论

可以评论**整条记录**，也可以评论**某个单元格**（带 `fieldId`）。一层回复：根评论是一个「讨论」，下面的都是回复。

```json
{
  "id": "…", "tableId": "…", "recordId": "…", "fieldId": null, "parentId": null,
  "body": "@李四 这笔对不上", "author": { "id": "…", "name": "张三" },
  "mentionUserIds": ["…"], "reactions": { "👍": ["…"] },
  "createdAt": "…", "updatedAt": "…",
  "resolvedAt": null, "resolvedBy": null, "replyCount": 2, "deleted": false
}
```

| 接口 | 至少 | 说明 |
|---|---|---|
| `GET /api/v1/records/{recordId}/comments` | viewer | 这条记录的全部讨论，旧的在前：`{"threads": [{"root": Comment, "replies": [Comment…]}…]}` |
| `POST /api/v1/records/{recordId}/comments` | commenter | `{"fieldId": null, "parentId": null, "body": "…", "mentionUserIds": []}` → 201 |
| `PATCH /api/v1/comments/{id}` `{"body": "…"}` | commenter | 改正文 → 200。只有作者本人 |
| `DELETE /api/v1/comments/{id}` | commenter | → 204。作者本人，或 admin 以上（管理别人的）。删根评论 = 整个讨论作废 |
| `PUT /api/v1/comments/{id}/resolve` | commenter | 标记已解决 → 200（只有根评论）；`DELETE …/resolve` = 重新打开 → 200 |
| `PUT /api/v1/comments/{id}/reactions/{emoji}` | commenter | 给表情回应；自己已经给过的再点一次 = 取消 → 200（整条评论） |
| `GET /api/v1/tables/{tableId}/comments?state=open&limit=50&cursor=` | viewer | 这张表还没解决的讨论，新的在前；`state = all` 包括已解决的 |

- `body` 1–10000 字符，纯文本（保留换行）。`@某人` 只是文本：谁被提及由 `mentionUserIds` 说了算（必须是本空间成员，否则 400）。
- `parentId` 必须是同一条记录的根评论；回复不能再带 `fieldId`（跟着根评论）。
- 删除是软删除：正文清空、`deleted: true`，回复保留（否则楼就断了）。
- 删除的评论保持 `resolvedAt` 不变。谁都能解决 / 重开任何讨论。
- `emoji` 只认这 12 个：`👍 👎 😄 ❤️ 🎉 😮 😢 🤔 ✅ 👀 🙏 ➕`。
- 评论里的 `author` 是**当前**的名字（不像历史的 `field` 是快照）。
- 记录或字段移入回收站后，相关讨论和角标随之隐藏。恢复目标后，原讨论重新可见。表和数据空间软删除时同样保留评论历史。
- 删掉的**回复**仍然列在 `replies` 里（正文为空、`deleted: true`），所以 `replyCount` 含已删的回复；根评论删了整串不再列出。
- 查看者可调用 `GET /api/v1/tables/{tableId}/comment-marks` 获取未解决讨论的角标。`marks` 是数组，每项包含 `recordId`、`fieldId` 和 `count`。讨论整条记录时 `fieldId` 为 `null`，角标显示在主字段单元格。指定字段的角标显示在对应单元格。仅计算未解决的根评论，不重复计算回复。

  ```json
  {
    "marks": [
      { "recordId": "<recordId>", "fieldId": null, "count": 1 },
      { "recordId": "<recordId>", "fieldId": "<fieldId>", "count": 1 }
    ]
  }
  ```

- 写评论的地方（记录抽屉的「评论」页签）：评论框左边有一个下拉，选这篇是评**整条记录**还是评**某个字段**（默认整条记录，
  选中字段后占位文字变成「就「金额」写评论…」）。点某格的角标打开时默认就评那一格。评某一格的根评论在串里标「关于字段：金额」。
- `mention` 通知的链接带 `&comment=<评论 id>`：点开落到记录的「评论」页签后，按 id 找到那一串（根或回复都算），
  描边高亮 3 秒并滚到可见；串已经删了就只落到页签。

## 6. 关注与系统通知

M3 的站内通知只有自动化 `send_notification` 写的一种。本里程碑把它扩成四种来源，收件箱、未读数、全部已读、
删除这些接口（API-M3 §6）**不变**，只是多几个字段：

```json
{ "id": "…", "kind": "mention", "title": "张三 在「聚餐」里提到了你", "body": "评论正文的前 140 字",
  "actor": { "id": "…", "name": "张三" }, "commentId": "…",
  "baseId": "…", "tableId": "…", "recordId": "…", "readAt": null, "createdAt": "…" }
```

新增字段：`kind` = `automation`（M3 已有，默认）| `mention` | `record_updated` | `form_submitted`；
`actor`（是谁引起的，自动化的是 null）；`commentId`（mention 才有）。

### 6.1 关注记录

| 接口 | 至少 | 说明 |
|---|---|---|
| `GET /api/v1/records/{recordId}/watch` | viewer | `{"watching": false, "watchers": [{"userId": "…", "name": "…"}]}` |
| `PUT /api/v1/records/{recordId}/watch` | commenter | 关注 → 204（已关注不变） |
| `DELETE /api/v1/records/{recordId}/watch` | commenter | 取消 → 204 |

### 6.2 什么时候发

| kind | 什么时候 | 发给谁 |
|---|---|---|
| `mention` | 新评论 / 回复里 `mentionUserIds` 有他 | 被提及的人（不含作者） |
| `mention` | 有人回复了一条讨论 | 根评论的作者、被回复的那条的作者（不含发言人；同一人不重复发） |
| `record_updated` | 关注的记录被**别人**改了或删了（自动化、公开表单改的也算） | 关注的人（不含操作者本人） |
| `form_submitted` | 公开表单收到新提交 | 这个表单视图的创建者（没有就是 Base 的创建者），加上表单配置里点名的 `notifyMemberIds`（X2，最多 20 位、必须是账号正常的成员；创建者也在名单里时只发一条） |

- 标题：`mention`「张三 在「<记录标题>」里提到了你」；`record_updated`「「<记录标题>」被 张三 改了」，正文列前 3 个变化的字段
  （如「金额：300 → 500」）；`form_submitted`「表单「报名」收到新提交」。记录标题 = 主字段的值截到 40 字，空则是「无标题记录」。
- 点开都是跳到那条记录（`recordId`）；记录已经删了就跳到表。`mention` 的落到记录的「评论」页签并定位到那一串（`?record=…&comments=1&comment=<评论 id>`）。
- **10 分钟内同一人、同一条记录（或同一个表单）的 `record_updated` / `form_submitted` 合并成一条**：
  改最后那条的标题 / 正文并顶到最前、重新变成未读，不刷屏。`mention` 不合并。
- X2 的访客回执邮件与这里的站内通知是两条线：回执走 `mt_meta.form_receipt` 队列（见 [API-M2](API-M2.md) §2.6.1），发给填写人；站内 `form_submitted` 的合并键是「人 + 表」，点名成员与创建者各算一个人，一次提交同一个人只增加一条（10 分钟内合并到已有那条，`recordId` 指向最新提交）。
- 邮件、IM 渠道仍然不做（要外部凭据，后置）。

## 7. 给前端的约定

1. **启动**：先 `GET /auth/me`。401 → `GET /auth/status`：`setupRequired` 为 true 进「初始化设置」，否则进「登录」。
   200 且 `workspace` 为 null → 「你还没有加入空间」。登录成功后回到原来要去的地址（深链接 `?record=` 不丢）。
2. **路由**：`/login`、`/setup`、`/invite/:token`、`/f/:token` 公开；其余都在登录守卫后面。`/members`「成员与邀请」的入口在头像菜单里，只有管理员和所有者看得到；成员列表所有人能看（邮箱只有管理员看得到），邀请那一节只对管理员渲染。
3. **401**：任何请求回 `AUTHENTICATION_REQUIRED` / `SESSION_EXPIRED` → 清掉本地登录态、回登录页；
   正在编辑的内容留在原处，登录后回来还在（重取不会清组件里的草稿）。
4. **实时**：整页一条 `EventSource('/api/v1/events')`，挂在一个全局的信号总线上，各功能按 `type` / id 订阅。
   - 收到 `ready`：重取当前打开的一切（这是首连和重连的统一入口）。
   - 重取要「软」：保持滚动位置、已加载的条数、展开的分组、正在编辑的单元格（编辑态在组件里，不随重取丢失）。
   - 正在编辑的单元格被别人改了：不打断、不替用户保存（重取不动编辑态）；用户提交时得到 409，弹窗里看逐字段对比，
     再选「重新载入 / 覆盖」（§4.4）。「谁在改这一格」由在场信号提前告诉你（§4.2）。
   - 单元格编辑器里按 Esc 是**取消**（不是保存），多行文本浮层的「取消」按钮同理。
   - 记录抽屉里有没保存的草稿时别人改了这条记录：重取，草稿按字段合并（§4.4）；别人动了我正在改的字段才 409。
   - 在场：打开表时开始报 `viewing`；进入单元格编辑时报 `editing`（带 recordId / fieldId），结束时 `DELETE`。
     表的工具栏显示在场头像；别人正在编辑的单元格描边并显示名字。
5. **权限**：前端按 `me.workspace.role` 决定显不显示入口（viewer 不显示编辑控件），但**不依赖它**——服务端会拒。
   收到 403 就提示，不重试。
6. **mock**（`MT_MOCK=1`）：默认就是登录着的 owner（`owner@mtable.mock` / `mock-password`），点了退出才要登录，登录页只认 mock 里已有的账号（经邀请链接新建的账号也能登录）；成员与邀请同样有内存实现；事件流也由 dev server 直接实现（`GET /events` 是一条内存总线）：记录、Base / 表 / 字段 / 视图的结构变更、通知、在场都会推对应的帧，让单页开发时也能看到联动（仪表盘 / 自动化 / WebHook 的结构变更不发）。评论 / 关注 / 角标 / 表情回应，以及被提及、关注的记录被改、表单提交通知，mock 里也有内存实现。

## 8. 落地顺序与验收

| 片 | 内容 | 完成标志 |
|---|---|---|
| ✅ M4-A 身份与会话（2026-12-11） | 迁移 0008（会话、令牌、邀请）、mt-auth（密码哈希、令牌）、§1 全部接口（§1.7 除外）、全接口判权（路由按最低角色分组设门）、登录 / 设置页、401 处理、个人菜单、e2e 改成先登录 | §3.1 第 2、3 条绿（未登录 401、角色不足 403、令牌越权 403）；e2e 全程先登录 |
| M4-B 成员与邀请 | §2 全部接口 + 成员管理页、邀请链接页 | owner 发邀请 → 新人设密码进来能看能改；viewer 改不动（✅ 2026-12-11，e2e 的 H 步） |
| ✅ M4-C 权限钩子（2026-12-11） | `Scope` 贯穿全部读写路径（mt-db 的 `*_in`）、字段掩码、行级条件；没有配置界面（P1） | §3.1 第 1 条（恒假）绿 |
| ✅ M4-D 实时（2026-12-11） | 迁移 0009（捕获触发器加 NOTIFY）、NOTIFY + LISTEN + SSE、在场、前端信号总线与各视图的软重取 | 两个浏览器窗口，A 改一格，B 1 秒内看到并显示「A 正在编辑」（两个账号真机冒烟通过：头像、正在编辑标记、抽屉标题、改完 314 毫秒跟上；e2e 的 H 步用同一账号的两个标签页验「不刷新跟上」） |
| ✅ M4-E 评论与通知（2026-12-11） | 迁移 0010（评论、关注、通知加来源）、§5、§6 + 记录抽屉的「评论」页签、单元格角标、关注按钮、`@提及` 高亮与 12 个表情回应 | A 评论并 @B，B 的铃铛**不刷新**就 +1，点开落到那条记录的「评论」页签；B 关注后 A 改一格，B 再 +1「关注的记录」（正文「金额：300 → 999」）；主字段角标 2 → 解决一串后变 1（两个账号真机冒烟 + e2e 的 J 步） |
| ✅ M4 收尾（2026-12-11） | 可信代理登录（§1.7）**没做**（后置）、验收、文档 | 下面两条走通 |

**验收（两个账号同时编辑不打架）**——2026-12-11 两个账号真机跑通（阿明 = owner，小北 = editor，同一张表）：
1. A 改一格：B 1–158 毫秒内看到新值，A 一进格子 B 就看到「阿明 正在编辑」，提交后标记消失；改到一半按 Esc 是取消（库里不变）。
   B 同时也在改这一格：网格里提交得到「该记录已被他人修改」，逐字段对比「111.00 / 777.00」，重新载入 → 显示 B 的值；
   再来一次选覆盖 → 以 A 为准，B 1–2 毫秒跟上。抽屉里同样弹逐字段对比，重新载入后保留 B 的值。
   **按字段合并**：A 在抽屉里只改备注、B 同时改金额，A 保存不撞车，两边的改动都保留（按钮上是「保存 1」）。
2. A 在抽屉的评论框里选「金额」这一格并 `@小北`：小北的铃铛 +1，点开落到这条记录的「评论」页签、那一串描边高亮（6–8 毫秒），
   金额那格出现角标，点角标打开默认就评这一格；小北回复，A 不刷新 170 毫秒左右看到；小北标记解决，A 这边也变成「已解决」，角标消失。

验收过程中修掉的真问题：网格提交用的是提交那一刻的版本（别人在编辑期间改了同一格会被悄悄盖掉）；单元格编辑器按 Esc 实际是保存；
多行文本的「取消」会保存；抽屉的「保存 N」把别人改的字段也算进去，而且只改一个字段也会和别的字段的改动撞车。

**本里程碑不做**：Base 级单独授权；行级 / 字段级权限的配置界面；字符级协同；操作日志 / 审计表（成员变更先不记审计）；
评论里的附件（随 M5 附件）；令牌限定 Base 与 IP 白名单；邮件 / IM 通知；按 `baseId` 过滤的事件流。

## 9. 撤销（C1）的身份、副作用与实施偏差（2026-12-25）

合同见 [API-M1 §2.6](API-M1.md#26-撤销c12026-12-25-落地)，设计见 [实施方案 12 · C1](实施方案/12-撤销与历史.md#c1)。迁移 `0045_c1_undo.sql`：`mt_meta.undo_action`（动作头：签发人、表、类型、时间、已撤销时间与结果）与 `mt_meta.undo_detail`（有序明细：操作、记录、写前 / 写后值、字段级变化、写前 / 写后 / 撤销后版本、是否连带行），`capture_buffer` 加 `txn_id` 列。

**身份**　只有 `Via::Session` 的登录写入签发事务 id（[mt-api/records.rs](../crates/mt-api/src/records.rs) 的 `interactive`：insert / update / delete / bulk 四条路由）；个人令牌（含 MCP）、匿名、导入、自动化、公开表单与结构变更一律不签发。撤销只认签发人本人：别人的事务与不存在的事务同样 404 `UNDO_NOT_FOUND`，不泄露存在性。回填前按撤销人**当下**的行列权限校验每个字段（`Scope::check_write`，范围按 Base 取，连带行在另一张表时按那张表的规则），权限被收走后不能借撤销绕过。

**副作用（按来源排除）**　撤销写入的 `WriteCtx.source` 带 `{"undoOf": txnId}`：`fan_out_webhooks` / `fan_out_automations` 对带 `undoOf` 的变更不扇出；`history::plan` 对撤销来源不产生 `ChangeNotice`（不通知关注者）；镜像写入本来就是 system 身份，也不触发。撤销写入照常进 `record_revision`、`change_event` 与实时总线（页面能软重取跟上），历史里 `source` 带 `undoOf` 可追溯。此前已发出的邮件 / IM / Webhook 不会撤回，也没有重复外发（mt-db `c1_3`：drain 后关注者通知 0、自动化运行数不变、撤销写入进历史带来源）。

**与设计稿的偏差**

1. **明细在写事务内登记，不是事后补记**：提交前按事务 GUC `mt.txn_id` 读 `capture_buffer` 里本事务的全部捕获行（含镜像连带行）写 `undo_detail`，与业务写入同一事务；历史仍由 drain 异步追加，撤销不依赖历史是否已 drain（C1-1「写入后立即撤销」）。
2. **撤销新增 = 软删进回收站**（与删除一致，回收站里还能恢复），不是物理删除。
3. **连续撤销链用明细上的版本映射维护**：`undo_detail.undo_version` 记录撤销后版本，撤销时从写后版本沿本人已撤销的明细一步步接到当前版本；只沿**本人**已撤销的明细接，接不上（夹了别人的写入，哪怕是别人的撤销）→ 409 `version_changed`。例外：撤销新增时记录内容与新增时一模一样（改过又撤回）也算未变。
4. **双向镜像只按主边重放**：主边回填后再对连带行回放，对端的值已经是目标值就不再写、不加版本（`flip_tx` 同样跳过），只有确实被回写的连带行才进 `records`（`reverted`）；对端被别人改过 → 409 `link_changed`；对端在回收站 → 跳过（与 D4 一致）。
5. **每人 50 条是前端栈的上限**（每个标签页 sessionStorage），服务端只按 24 小时清理（worker `prune`），不按条数截断。
6. **快捷键是窗口级的**（`useUndo` 监听 window keydown），`useGridKeyboard` / 剪贴板 / 批量操作没有改动：网格对 Ctrl+Z 本来就不拦（`resolveGridKey` 返回 none，有单测锁住）；批量走同一个事务 id，撤销一次整批回退。输入框 / 下拉 / 可编辑区域里不拦，留给原生撤销。
7. 校验项里的「附件已清理」指记录上的附件字段所指文件已被软删 / 解绑；撤销不会去恢复文件本身。

**回退**　回退点：`mt-api/src/lib.rs` 的 `/transactions/{id}/undo` 路由与 `records.rs` 的 `interactive` / `with_txn`，`records.rs` / `links.rs` 提交前的 `undo::enroll_tx`，`mt-worker` 的 `undo::prune`，前端 `GridArea` 的 `UndoButton`。已签发的事务在 24 小时内仍可处理；表 `undo_action` / `undo_detail` 与 `capture_buffer.txn_id` 不删。

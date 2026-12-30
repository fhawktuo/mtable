# M11 接口合同：视图公开链接（S1）

**状态：S1 视图公开链接已实现（2026-12-24）。** 设计与理由见 [实施方案 06 · S1](实施方案/06-只读分享.md#s1)；验收用例 S1-1 / S1-2 / S1-3 见同文。
沿用 [API-M1.md](API-M1.md) §0 通用约定，不重复。相关：[API-M2](API-M2.md) §2.6 表单公开面（另一套机制，只服务表单提交，
和本文的 `public_share` 互不影响，表单链接照常可用）、[API-M4](API-M4.md) 的行列权限（公开投影经过同一套 Scope 判定）。

## 0. 一句话

- 一条链接 = `mt_meta.public_share` 的一行（迁移 0036）：类型（目前只有 `view`）、目标视图、发布人、**字段白名单**、
  **发布时的视图筛选与发布人范围快照**、token 摘要、密码哈希（可选）、过期时间（可选）、撤销时间、版本。
- 管理端（admin 组，只认登录会话）创建 / 列表 / 轮换 / 撤销；访客端（匿名，`/public/shares/*`）开链换授权、读 meta / rows / stats。
- **token** 是 32 字节随机数的 base64url（43 字符），库里只存 SHA-256 摘要；原文只在创建和轮换的响应里出现一次。
- **密码**可选，4–64 字符，argon2id 哈希（复用 `mt-auth`）；**有效期**可选，最长 365 天。
- **短期授权（grant）**形如 `ms1.<payload>.<mac>`：payload 是 `{shareId, version, exp}`，MAC 是 HMAC-SHA256，
  密钥 = 这条链接**此刻**的 token 摘要。所以轮换（换 token）之后旧授权自然失效；授权 1 小时有效。访客接口把它放在
  `Authorization: Bearer ms1.…`——它不是登录会话也不是个人令牌，身份层不认它（只认 `mt_` 前缀）。
- 公开页地址 `/public/shares#token=…`：token 在 URL 片段里，不会随请求发给服务器，也不进 Referer；页面读完片段立刻
  `history.replaceState` 清掉地址栏，授权放在 `sessionStorage`（按标签页）。
- 访客端的四个响应（成功与失败都）带 `Cache-Control: no-store`；访问日志只记路由模板，不记查询串、请求体和头。

## 1. 错误码

| code | HTTP | 场景 |
|---|---|---|
| VIEW_SHARE_CLOSED | 403 | 链接此刻不可用：`details.reason` = revoked（已撤销）/ expired（已过期）/ rotated（授权是轮换前的版本）/ target_gone（视图或表已删）/ publisher_removed（发布人已不是成员）/ policy_invalid（行级策略或视图筛选无法重建，含条件引用了已删字段、编译不过）/ columns_hidden（白名单里的列此刻全部不可见） |
| VIEW_SHARE_RESTRICTED | 403 | 还不能放行：`details.reason` = password_required / password_invalid / grant_missing（没带授权或前缀不对）/ grant_expired（授权过了 1 小时，重新 open）/ grant_invalid（验签不过） |
| RESOURCE_NOT_FOUND | 404 | `open` 的 token 不存在（**轮换后的旧 token 也按不存在**，不区分）；管理端链接 id 不存在 |
| RATE_LIMIT_EXCEEDED | 429 | 同一 IP + 同一链接 15 分钟内密码错 5 次，之后密码对也先拒，到窗口结束；`open` 提交的 token 不存在时按同一 IP 计数，15 分钟 30 次后 429（否则不存在的 token 可以无限刷密码哈希） |
| VALIDATION_FAILED | 400 | 创建时 `details.field` = view（不是网格视图 / 当前行都看不到）/ filter（视图筛选含「当前用户」）/ fieldIds / password / expiresAt；访客请求里出现动态条件 → field = filter |
| FILTER_FIELD_UNKNOWN / SORT_FIELD_UNKNOWN | 400 | 访客的收窄条件引用了**没公开**的列（不区分「不存在」和「没公开」） |
| CURSOR_INVALID | 400 | 游标不属于这条链接、或不是这个版本的 |
| ORIGIN_REJECTED | 403 | `open` 是匿名 POST，走身份层的跨站防护：浏览器会自动带同源 `Origin`，没有就拒（同表单提交）；带 Bearer 授权的请求不查 |

## 2. 管理接口

四个都在 admin 组：`require_admin`（**只认登录会话**，个人令牌 403）；行列权限受限的 admin 要对这个 Base 有完整访问权限，否则 403。
请求体严格（不认识的键 → 400）。

| 方法与路径 | 请求体 | 响应 |
|---|---|---|
| POST `/views/:viewId/public-links` | `{"fieldIds":[…], "password"?, "expiresAt"?}` | 201 PublicLink **+ `token`**（仅此一次） |
| GET `/views/:viewId/public-links` | — | `{"items":[PublicLink…]}` 未撤销的，新的在前 |
| POST `/public-links/:id/rotate` | — | 201 `{"id","version","token"}`；旧 token 与旧授权立即失效；已过期链接返回 400 `VALIDATION_FAILED`，请新建链接 |
| DELETE `/public-links/:id` | — | 204（幂等；再删一次仍 204） |

轮换 / 撤销按**链接 id** 操作，不要求视图还在：视图进了回收站后链接自动关闭（target_gone），仍可撤销；未过期链接仍可轮换。列表按视图查，视图删了就不再列出。

```json
{ "id": "…", "viewId": "…", "version": 1, "fieldIds": ["…"], "hasPassword": true,
  "expiresAt": "2026-12-31T16:00:00Z", "createdAt": "…", "updatedAt": "…",
  "createdBy": { "id": "…", "name": "小王" } }
```

- **网格、看板和日历可发布**（甘特 / 表单等 → 400 field = view）。视图的已保存筛选含「当前用户」动态条件 → 400 field = filter：
  访客没有登录身份，这条筛选无法重建。
- `fieldIds`：1–40 个，不重复，必须是这张表现存的字段，类型允许公开，且**发布人此刻看得见**（行列权限隐藏的列不能公开；依赖隐藏列的公式列同样算看不见，报 400 并指名字段）。
- `password` 省略或空串 = 不设密码；`expiresAt` 省略 = 长期有效，给了必须是未来且 ≤ 365 天。
- 发布后字段变化不自动同步：**新增字段不会出现在旧链接里**；字段被删、被隐藏、类型改了就不再出现在 meta / rows 里。
- 轮换在事务里锁行，`version` +1；并发轮换各自 +1，只有最后一个 token 能打开。
- 审计：`targetType = public_share`，`action` = SHARE（创建、轮换）/ UNSHARE（撤销），`after` = `{"op":"create|rotate|revoke","version":n,"fields":k}`，
  `targetName` = 「视图名 · 公开链接」。**不记 token、不记密码。**

### 可公开的字段类型

| 可公开 | 不可公开（选了 → 400 field = fieldIds） |
|---|---|
| singleLineText、longText、number、autoNumber、singleSelect、multiSelect、checkbox、date、dateTime、createdAt、updatedAt、formula | link、rollup、conditionalRollup、attachment、button、collaborator、createdBy、updatedBy |

关联与附件的公开投影见 §6。

## 3. 访客接口（匿名）

全部**不需要登录**，独立于会话；响应带 `Cache-Control: no-store`。`open` 之后的三个接口靠 `Authorization: Bearer ms1.…` 定位链接，
**每次请求都重新校验**：验签 → 版本 → 授权时效 → 链接未撤销未过期 → 视图还在 → 发布人还是成员 → 发布人**当前**的行列权限能重建 → 还有可见列。
任何一环不过就按 §1 拒绝，不返回旧数据。

### 3.1 POST `/public/shares/open`

| 请求体 | 响应 |
|---|---|
| `{"token":"…", "password"?}` | 200 `{"grant":"ms1.…", "expiresAt":"…", "kind":"view", "shareId":"…", "version":1}` |

- token 不存在 → 404；链接撤销 / 过期 / 此刻不可用 → 403 VIEW_SHARE_CLOSED（原因见 §1）。
- 设了密码：没带 → 403 password_required；错 → 403 password_invalid；同一 IP + 链接 15 分钟错 5 次 → 429。
  token 不存在时同样跑一次密码哈希（耗时一致，不暴露 token 是否存在）。
- 响应、日志、错误文本里都没有 token、密码、密码哈希。

### 3.2 GET `/public/shares/meta`

```json
{ "share": { "id": "…", "kind": "view", "version": 1, "expiresAt": null },
  "title": "本月预算",
  "columns": [ { "id": "…", "name": "标题", "type": "singleLineText", "primary": true, "options": null },
               { "id": "…", "name": "金额", "type": "number", "primary": false, "options": { "precision": 2, "format": "number", "symbol": null, "max": null } } ],
  "summaries": [ { "fieldId": "…", "fn": "sum" } ] }
```

- `columns` = 白名单 ∩ 发布人此刻可见列；按视图字段顺序。`options` 只带展示要用的键：选项类 → `choices`（id / name / color），
  数字 → precision / format / symbol / max，公式 → resultType / display。**没有**表达式、字段短键、完整 schema、原始筛选树、配置者身份。
- `summaries` = 视图配置的列底统计 ∩ 公开列。

### 3.3 POST `/public/shares/rows`

| 请求体（严格，其他键 → 400） | 响应 |
|---|---|
| `{"limit"?, "cursor"?, "filter"?, "sort"?, "timeZone"?}` | `{"records":[{"id":"…","cells":{"<fieldId>":值}}], "page":{"limit":50,"nextCursor":null,"total":2}}` |

- **不能传** `tableId`、`groupBy`、`aggregates`，也不能用 `filter` 覆盖原筛选：请求的 `filter` 只是 AND 在
  「发布时筛选 AND 当前视图筛选 AND 发布人当前行范围」之后，**只能收窄**。
- `filter` 的规则与 `sort` 的键只能引用**公开列**（否则 400 FILTER_FIELD_UNKNOWN / SORT_FIELD_UNKNOWN）；含对象值（「当前用户」）的规则 → 400。
- `sort` 省略时用视图保存的排序（∩ 公开列）；`limit` 默认 50、最大 1000。
- 记录只有 `id` 与 `cells`（公式列取派生值，createdAt / updatedAt 列取记录时间戳的 RFC3339 字符串，其余取 data 值，空为 null）；没有 tableId、version、createdBy、data、derived、formulaErrors。
- `nextCursor` 绑定链接 id + 版本：给另一条链接或轮换后使用 → 400 CURSOR_INVALID。

### 3.4 POST `/public/shares/stats`

| 请求体 | 响应 |
|---|---|
| `{"filter"?, "timeZone"?}`（严格） | `{"items":[{"fieldId":"…","fn":"sum","value":25}],"count":2}` |

- 只算视图配置的列底统计（∩ 公开列）和可见行数；**不接受任意聚合和分组**（传了 → 400）。`filter` 同 §3.3 只能收窄。

## 4. 范围公式

```
行范围 = 发布时筛选快照 AND 视图当前已保存筛选 AND 发布人当前行范围（行列权限） AND 发布时行范围 AND 请求内收窄
列     = 字段白名单 ∩ 发布人当前可见列（隐藏列、依赖隐藏列的公式列都不在）
```

任何一项无法重建（例如行级策略引用了已删除字段，或条件编译不过）→ 403 policy_invalid，不放行。发布时的行范围与发布人当前范围按表取交集，发布人后来多出来的表不会进入范围。登录成员打开公开页也只看到公开投影，不走内部接口。

## 5. 给前端的约定

- 入口：视图标签的菜单「公开链接…」，只有网格视图、且当前角色 ≥ admin 才出现。对话框里：勾选公开字段（默认全选可公开字段）、
  可选密码、有效期（1 天 / 7 天 / 30 天 / 永久）；创建后**只显示一次**链接，可复制、「在新标签页预览」（新标签页与当前浏览器共用登录态，只用于预览版式，真实访客看不到登录后的内容）；
  列表可轮换、撤销，两者都是高影响操作，先弹确认说明影响范围（轮换：旧链接与已打开页面的授权立即失效；撤销：立即失效且不能恢复）。
- 公开页 `/public/shares`：读片段 → 清地址栏 → `sessionStorage` 存 token 与授权（`mt:share:token` / `mt:share:grant`）→ open →
  需要密码就先显示密码框 → 只读网格（`data-share-grid`）+ 列底统计 + 行数 + 加载更多。没有工具栏、拖拽、按钮列、导出、评论、抽屉和任何内部跳转；
  刷新靠 sessionStorage 里的授权恢复，授权过期自动重新 open 一次。授权失效（轮换 / 撤销）显示原因，不显示旧数据。
- mock：`web/mock/handlers-shares.ts`，与本文一一对应（密码用 sha256 代替 argon2id，仅 mock）。
- 真浏览器剧本：`MT_E2E_SHARE_ONLY=1 node web/scripts/e2e.mjs <baseUrl>`（创建 → 新 browserContext 匿名打开 → 列表 / 统计 / 375px → 撤销后失效）。

### 5.1 仪表盘公开报告

向 `POST /dashboards/:id/public-links` 的 `fieldIds` 传入要发布的组件 ID，访客打开链接后通过 `GET /public/shares/report` 读取报告。图表的 `cards[].rows[].label` 包含分类名称。多系列图在分类前按顺序加上指标序号和各系列分组名，例如“指标 1 · 华东 · 2026-09-06”。排序和取前 N 的口径与[仪表盘](API-M2.md)一致。

当分类或系列使用关联字段时，报告只显示发布时和查看时发布人均可见的目标记录主字段。无法读取名称时显示“关联记录不可用”。没有关联值的分类显示“未分类”，空系列分组显示“未填写”。

## 6. 与设计稿的差异

1. 可发布网格、看板和日历。看板须公开分组字段，日历须公开起止字段。表单仍走 `/views/{id}/share`。
2. 网格和看板可选关联与附件列。关联只返回目标行通过发布时和当前权限校验的标签。附件须凭访客授权下载，并重验记录和列当前仍可见。访客不能用这两类列造筛选或排序。
3. `stats` 不分组：只有视图配置的列底统计与可见行数（设计里的「可见组标签」属于看板投影）。
4. 轮换后拿旧授权访问报 `grant_invalid`（验签用新 token 摘要，先于版本比较失败）；用旧 token open 是 404。两者都是「旧授权遇轮换即不可用」。
5. 访客请求的 Origin 校验沿用身份层既有规则，没有另写一套：Cookie 风格的匿名 POST 要同源 Origin，Bearer 不查。
6. 密码限速与 token 不存在限速的键都使用 `ClientIp`，依赖反向代理覆盖 `X-Forwarded-For`；代理没覆盖时所有访客共用一个键，会互相影响限速窗口。
7. 视图在**发布后**被改成含「当前用户」等动态值的筛选（创建时会拒绝，见 §2）：访客没有身份，重建不了 → 每次请求都 403 `VIEW_SHARE_CLOSED` / `policy_invalid`，
   服务端日志记 warn「视图筛选含当前用户等动态值，发布后不可重建」并带 share_id / view_id；把视图筛选改回普通条件后链接自动恢复，不用重新发布。

## 7. 测试

- `cargo test -p mt-api --test s1_public_share`（真库，12 例，名字带 `s1_`）：无效 token 404 与按 IP 的 429；关闭 / 过期 / 视图删除后 VIEW_SHARE_CLOSED（删除后仍可撤销）；密码错 VIEW_SHARE_RESTRICTED 与 429；
  轮换 / 撤销 / 发布人被移出后旧授权失效；只发布本月与金额列时空筛选、上月筛选、隐藏列排序、跨链接游标、tableId / aggregates 都不能扩大结果；
  新增列不外露、隐藏列与收紧行权限后旧链接少看见、标记值不出现；meta 不含表达式 / 短键 / 筛选树；createdAt / updatedAt 列与登录态一致；
  策略无法重建 → policy_invalid；依赖隐藏列的公式不能发布；超过 40 列 → 400；行列权限受限的 admin 不能管理公开链接。
- `cargo test -p mt-core`：授权签发 / 验签 / 篡改、游标包装、动态条件识别、密码与有效期校验、范围交集只收紧。
- `pnpm --dir web test`：管理对话框（字段可选范围、一次性 token、轮换与撤销的确认 / 取消、新标签页预览）、公开页（片段清理、密码、只读与统计、刷新与失效）、mock 与合同一致（token 43 字符、已撤销再轮换 404、轮换只作废本链接授权、发布时筛选快照）。
- e2e 见 §5。

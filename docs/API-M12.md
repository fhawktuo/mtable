# M12 接口合同：入站 Webhook 触发（T3）

**状态：T3 入站 Webhook 触发已实现（2026-12-24）。** 设计与理由见 [实施方案 04 · T3](实施方案/04-自动化执行与触发.md#t3)；验收用例 T3-1 / T3-2 / T3-3 见同文。
沿用 [API-M1.md](API-M1.md) §0 通用约定，不重复。相关：[API-M3](API-M3.md) §3 出站 Webhook（**另一套机制**：出站是本产品往外发，签名格式 `<秒>.<正文>`；
入站是外部往本产品发，格式见 §4，两者只共用 HMAC 库）、[API-M10](API-M10.md) 的运行与审计（入站触发的运行和别的运行一样排队、重试、留审计）。

## 0. 一句话

- 触发器新增 `webhook_received`（§2）：在触发器里声明**输入字段**（名字、类型、必填、字符串长度上限）和**去重保留期**。
  发布后由页面对这条自动化生成**一个**入站端点（§3），拿到单次显示的凭据；外部系统 `POST /api/v1/public/hooks/{endpointId}` 即触发一次运行。
- 一个端点 = `mt_meta.hook_endpoint` 的一行（迁移 0037）：所属自动化、凭据模式 `bearer | signature`、凭据的 **SHA-256 摘要**（bearer 存整条 token 的摘要，
  signature 存密钥的摘要 + 密钥的密封副本 `enc1:…`，与模型密钥共用实例密钥 `MT_MODEL_SECRET_KEY`，只在验签时解出来）、**发布版字段快照**、保留天数、状态、版本。
- 一条收件 = `mt_meta.hook_receipt` 的一行：主键 `(endpoint_id, event_id)`、正文 SHA-256、受理号（uuid）、对应的 run_id、**最小输入**（只含声明字段）、受理时间、到期时间。
  受理与入队在**同一个事务**里；同事件号同内容重投 → 202 `duplicate: true` 且受理号不变；同号异内容 → 409。
- 公开接口的顺序固定：**体积上限 64 KB → 端点存在 → 验凭据 → 端点与自动化此刻可用 → 频率 → 解析校验 → 收件 + 入队**。任何一环不过都不入队。
- 凭据、原始请求体**不进**运行输入、运行详情、审计日志、服务端日志；收件里的最小输入到期由 worker 清理。

## 1. 错误码

| code | HTTP | 场景 |
|---|---|---|
| HOOK_CREDENTIAL_INVALID | 401 | 凭据不对：`details.reason` = missing（没带凭据头）/ bad_timestamp（`X-Mt-Timestamp` 不是整数）/ timestamp_expired（与服务器时间相差超过 300 秒）/ mismatch（Bearer 摘要不符，或签名不符，或 Bearer 不是 `mthk_` 前缀，或**签名端点已停用 / 密钥解不开**——都没有密钥可验，一律按凭据不对，不暴露内部状态）/ event_mismatch（签名头里的事件号与正文 `eventId` 不同）。**已停用的端点凭据已作废（两种模式都是），同样 401** |
| HOOK_CLOSED | 403 | 所属自动化已删除 / 取消发布 / 停用、或触发器已不是 `webhook_received`（端点仍启用时）；轮换一个已停用的端点。端点自己停用不走这个码（凭据已作废 → 401，见 §7 第 4 条） |
| RESOURCE_NOT_FOUND | 404 | 公开接口的 endpointId 不存在；管理接口的自动化或它的端点不存在 |
| PAYLOAD_TOO_LARGE | 413 | 原始请求体超过 64 KB（在读体时就截断，不进解析） |
| RATE_LIMIT_EXCEEDED | 429 | 同一端点 + 同一 IP 60 秒内超过 120 次已通过验凭据的请求（含随后被 400 拒绝的；401 / 413 的不计） |
| HOOK_EVENT_CONFLICT | 409 | 这个事件号已受理过，但正文与上次不同 |
| AUTOMATION_NOT_PUBLISHED | 409 | 给未发布的自动化建端点 |
| VALIDATION_FAILED | 400 | `details.field` = body.eventId（缺事件号、空、超过 200 字符、含控制字符）/ body.<name>（没声明的字段、类型不符、超过长度上限、必填没填）/ (body)（不是合法 JSON、不是对象）；管理端 mode 不是 bearer / signature；触发器不是 `webhook_received`（field = trigger） |

## 2. 触发器 `webhook_received`

```json
{ "type": "webhook_received",
  "fields": [ { "name": "amount", "type": "number", "required": true },
               { "name": "date",   "type": "string", "required": true, "maxLength": 10 },
               { "name": "memo",   "type": "string", "required": false, "maxLength": 50 } ],
  "retentionDays": 7,
  "sample": { "eventId": "demo-1", "amount": 38.5, "date": "2026-12-01", "memo": "交通" } }
```

- `fields`：1–32 个；`name` 与步骤 key 同一套规则（小写字母开头，小写字母 / 数字 / 下划线，≤ 32），不能重复，不能叫 `eventId`；`type` 只能是 `string | number | boolean`；
  **至少一个必填**。`maxLength` 只对 string 有意义：1–10000，不填默认 1000（按字符数）。数字类型没有单独的日期类型，日期按字符串传。
- `retentionDays`：1–90，默认 7。**收件（去重记录 + 最小输入）保留多久**，要盖过发送端的重试窗口；到期后同一事件号再来会被当作新事件。
- `sample`（可选）：草稿样例，只用来校验步骤里的映射（`{{trigger.body.<name>}}`），必须与 `fields` 一致（必填、类型、长度），`eventId` 可省略；**不参与执行**。
- 路径门禁：模板里只允许 `{{trigger.body.<name>}}`，且 `<name>` 必须是**已声明**的字段，否则保存时 400 并指名路径；裸 `{{trigger.body}}`、`trigger.body.<name>.<更多>` 一律拒绝；
  别的触发器里任何 `trigger.body…` 都拒绝（提示「只能在收到 Webhook 触发器里用」）。前后端同一套规则（`automation.rs` check_path / `automationModel.ts` templatePathError）。
- 其余与别的触发器一样：草稿 → 发布 → 启用；导出 / 导入自动化配置时带上 `fields` / `retentionDays` / `sample`，**不带端点和凭据**（端点不属于配置，见 §3）。

## 3. 管理接口（editor 组）

挂在自动化下，`require_editor`；请求体严格（不认识的键 → 400）。前置条件：自动化**已发布**，且发布版的触发器是 `webhook_received`；
否则 409 AUTOMATION_NOT_PUBLISHED / 400 field = trigger。端点的 `fields` / `retentionDays` 取自**发布版**触发器；之后再发布，快照跟着更新。

| 方法与路径 | 请求体 | 响应 |
|---|---|---|
| POST `/automations/:id/hook-endpoint` | `{"mode":"bearer"\|"signature"}` | 201 Endpoint **+ `credential`**（仅此一次）；已有端点时 = 启用（若已停用）并换新凭据，`version` +1，`createdBy` 换成这次操作的人 |
| GET `/automations/:id/hook-endpoint` | — | 200 Endpoint（**没有** credential）；没建过 → 404 |
| POST `/automations/:id/hook-endpoint/rotate` | — | 201 `{"endpointId","version","credential"}`；旧凭据立即失效；端点已停用 → 403 HOOK_CLOSED |
| DELETE `/automations/:id/hook-endpoint` | — | 204（幂等）：停用端点、**作废凭据**、清掉密封密钥 |

```json
{ "endpointId": "…", "automationId": "…", "mode": "signature", "status": "enabled", "version": 2,
  "fields": [ { "name": "amount", "type": "number", "required": true } ], "retentionDays": 7,
  "path": "/api/v1/public/hooks/…", "createdAt": "…", "rotatedAt": "…", "disabledAt": null,
  "createdBy": { "id": "…", "name": "小王" } }
```

- 凭据模式在**端点**上选：`bearer` 发 `mthk_` + 43 字符（base64url）的 token；`signature` 发 43 字符的密钥。想换模式 = 停用后再 POST 一次。
- 库里只有摘要（bearer：整条 token 的 SHA-256；signature：密钥的 SHA-256）；signature 模式另存密钥的密封副本，用于验签。
  任何接口都不会再返回凭据；页面只显示一次，可复制。
- 轮换：`version` +1，旧凭据立刻 401。停用：之后的请求 401（凭据已作废），重新 POST 可再启用并拿到新凭据。
- 运行的创建者 = 端点的 `createdBy`（**最后一次生成 / 重新启用端点的人**，不是最初建端点的人：新凭据在他手里，就按他的权限跑）：执行时按这个人**此刻**的行列权限写固定表；
  创建者被移出后运行照常排队但写入会被权限拒绝。
- 审计：`targetType = hook_endpoint`，`action` = CREATE（建）/ UPDATE（轮换）/ DELETE（停用），`after` = `{"op":"create|enable|reissue|rotate|disable","version":n,"mode":…}`，
  `targetName` = 「自动化名 · 入站端点」。**不记凭据。**

## 4. 公开接口 `POST /public/hooks/{endpointId}`

匿名。身份层对这个路径**不做 Origin 校验**（发送方是脚本，没有浏览器 Origin；其余 POST 的同源校验照旧），身份层即便从 Cookie / 个人令牌解析出了身份，
本接口也**不认**：凭据只看下面两种。成功与失败的响应都带 `Cache-Control: no-store`。

请求体是 JSON 对象：`eventId`（字符串，非空、≤ 200 字符、无控制字符）+ **声明过的字段**，别的键一律 400。

| 模式 | 请求头 |
|---|---|
| bearer | `Authorization: Bearer mthk_…`；`X-Mt-*` 头被忽略 |
| signature | `X-Mt-Timestamp: <Unix 秒>`（与服务器时间相差 ≤ 300 秒）、`X-Mt-Event-Id: <与正文 eventId 相同>`、`X-Mt-Signature: sha256=<hex>`；`Authorization` 被忽略 |

签名的输入 = `时间戳` + `\n` + `事件号` + `\n` + **原始请求字节**（发送方序列化后的字节，一字不差），签名值 = `sha256=` + HMAC-SHA256(密钥, 输入) 的十六进制：

```
input   = concat(timestamp, "\n", event_id, "\n", raw_body)
signature = "sha256=" + hex(HMAC_SHA256(secret, input))
```

| 响应 |
|---|
| 202 `{"receipt":"<uuid>","duplicate":false}` —— 受理号；重投同一事件同一内容 → 202 `duplicate: true`，受理号与第一次相同 |

- 只返回受理号，不返回运行 id、步骤输出、写入的记录：外部系统查不到内部运行数据。想知道结果看表。
- 解析校验在验签之后：类型不符（金额传了对象）、超长、缺必填、多出未声明的键 → 400 并指名 `body.<name>`，不入队。
- 频率：每个 (端点, IP) 60 秒 120 次；IP 取 `X-Forwarded-For` 的最后一个，没有就是连接对端（同 S1 的限速约定）。
  **已知限制**：限频在验凭据**之后**，401 / 404 / 413 的请求不计数——也就是说猜凭据的请求不受这个限频约束。刻意如此（设计顺序「先验证身份」再限频，伪造凭据的请求不消耗合法发送方的额度）；
  凭据校验是一次 SHA-256 / HMAC 比对（没有 argon2 这类慢哈希），单次成本极低，被刷的代价主要是带宽。需要更严的边界在网络层（反向代理）按 IP 限。
- Origin 绕过**只给精确的** `/api/v1/public/hooks/{uuid}`（身份层 `is_hook_path`：前缀后必须紧跟一段能解析成 UUID 的路径段，与路由的 Id 提取器同一套 `Uuid::parse_str`——连字符、无连字符 32 位、大小写都算同一个端点；空 id、多一段、带 `..`、带 `%` 编码、`hooksx` 都不绕，照常要 Origin）。
- 规则停用 / 取消发布 / 删除后，端点仍启用：新请求 403 HOOK_CLOSED；**已受理还没开始的运行**由 worker 复核时置为失败（错误「自动化已停用、取消发布或删除，这次没有跑」）。
  端点自己停用只挡新请求，已受理的运行照常执行（§7 第 8 条）。
- 去重按**原始请求字节**的 SHA-256：同一事件号重投时字节必须一字不差（JSON 重新序列化、键顺序变了都算异内容 → 409）。发送方请缓存首次发送的字节再重试。
  正文里重复的 JSON 键按 serde 规则**最后一个生效**；想避免歧义就不要发重复键。
- 密钥密封（signature 模式）用的是实例密钥 `MT_MODEL_SECRET_KEY`（与模型密钥共用，AES-256-GCM，AAD 空）。**换了实例密钥，已发出的签名端点全部失效**：请求一律 401 mismatch，服务端记 error 日志「签名密钥解不开」；
  处理办法是停用后重新生成端点、把新密钥给发送方。不要把换密钥当常规操作。

## 5. 执行与幂等

- 入队与别的触发器一样走 `enqueue_tx`（同一事务），运行输入 = `{"eventId":"…","receiptNo":"…","body":{<最小输入>}}`，模板里 `{{trigger.body.amount}}` 取的就是它。
  可选字段没传时 `body` 里补 `null`（模板渲染成空，不会因为「取不到值」失败）。
- 写入固定表：执行器按**端点创建者此刻**的权限写（与别的自动化一样，不信任外部传入的表或步骤——外部只能传字段值）。
- **来源事件幂等**：`webhook_received` 运行里的「新建记录」写入时带上 `(source_event_id = eventId, source_step_key = 自动化 ID / 完整步骤路径，含循环序号)`，表上有唯一索引
  `record_source_event_unique(table_id, source_event_id, source_step_key)`（含已软删的行）。worker 在写入成功、检查点落库之前崩溃，重跑同一步撞到唯一索引，
  就取回已存在的那条记录继续，不会多建一行。同一个事件号重投本来就不会再入队（§4），这条约束盖的是**运行层面**的重试。
- 复核：worker 每轮先处理没有主体的排队运行，自动化已停用 / 取消发布 / 删除的置为失败；端点停用不影响已受理的运行。
- 清理：worker 的例行清理按 `expires_at` 删过期收件（每批 5000 行）。

## 6. 给前端的约定

- 触发器编辑器（TriggerEditor）选「收到 Webhook」：字段列表（名字 / 类型 / 必填 / 长度上限，就地编辑）、去重保留天数、草稿样例（有则校验映射并把错误指到样例字段）。
  模板变量选择器（TemplateInput）在 `trigger` 下多一层 `body`，只列已声明的字段。
- 自动化编辑器头部有「入站端点」按钮（触发器是 `webhook_received` 时出现）→ 弹窗：没发布 / 触发器不对 → 只提示；没有端点 → 选模式「生成端点」；
  有端点 → 显示地址、模式、版本、状态、去重保留天数、创建人、可复制的调用片段，轮换 / 停用都带确认（轮换后旧凭据立即失效；停用后外部 401）；已停用 → 「重新生成并启用」。
  生成 / 轮换的凭据**只显示一次**（弹窗 + 复制按钮，看完点「我已保存，完成」），关掉就再也看不到；GET 只回元数据。自动化停用时弹窗提示「先启用自动化，否则投递会被拒绝」。
- 跨空间配置迁移（automationTransfer）：导出 / 导入带上触发器的 `fields` / `retentionDays` / `sample`；端点与凭据不导出，导入后在目标 Base 重新生成。
- mock：`web/mock/handlers-hooks.ts`（管理四条 + 公开收件）与 `handlers-automations.ts` 的 `enqueueWebhook`。**关键语义以真库测试为准**（文件头已注明），已知偏差：
  签名输入里的正文是 `JSON.stringify(body)` 重新序列化的文本而不是原始字节；64 KB 上限按字符数算；限频按端点计、不分 IP（也是验过凭据才计数）；收件只留内存、不按保留期清理。
- 真浏览器剧本：`MT_E2E_T3_ONLY=1 node web/scripts/e2e.mjs <baseUrl>`（编辑样例 → 映射金额 → 发布 → 本地客户端 Bearer 投递 → 运行详情与端点审计不含原请求体 → 停用后重投 401 且记录数不增 → 重新生成 →
  页面上换成签名端点 → 按时间戳⏎事件号⏎原始字节 HMAC 投递 202 → 篡改原文 / 事件号不符 / 过期 / 当 Bearer 用 401 → 停用后 401）。

## 7. 与设计稿的差异

1. **端点不随发布自动生成**：发布后由页面显式生成（§3）。理由：凭据必须单次返回，而 `publish` 的响应是自动化对象，塞进去会让「重新发布」意外换凭据。再发布只同步字段快照。
2. **凭据模式在端点上**（建端点时选 bearer / signature），不在触发器配置里；同一条自动化只有一个端点，换模式 = 重建。
3. 签名密钥的「秘密引用」落成**密封副本**（`enc1:` + AES-256-GCM，密钥 = `MT_MODEL_SECRET_KEY`，与模型密钥共用），没有另建秘密库；摘要仍存一份用于快速比对。
4. 停用端点时凭据同时作废（摘要换成随机值、密封副本清空），所以**停用后的重投是 401 而不是 403**；自动化停用 / 撤回而端点仍启用才是 403 HOOK_CLOSED。设计只说「拒绝新请求」，两者都拒绝。
5. 轮换已停用的端点 → 403 HOOK_CLOSED（设计未写明；用现有错误码，没有另加 409）。
6. 「大小上限」按字段：字符串按字符数（默认 1000，可到 10000），数字 / 布尔没有上限；整个请求体 64 KB。日期没有专用类型，按字符串传。
7. 去重记录与最小输入共用同一个保留期 `retentionDays`（默认 7 天，1–90 可配）；设计里的「保留期限」与「可配置，默认 7 天」都落在这一个值上。
8. **端点停用不撤回已受理的运行**：设计「规则停用时拒绝新请求并复核未开始运行」只对规则（自动化）停用 / 撤回实现；端点停用是挡入口，不碰队列（回退步骤里另有「排空或取消」）。
9. 限频按 (端点, IP) 而非只按端点，且只统计**已通过验凭据**的请求（设计顺序「先验证身份」再限频；伪造凭据的请求不消耗合法发送方的额度）。
10. 同一事件号**异内容**是 409 而不是静默覆盖：`eventId` 由发送方保证唯一，冲突说明发送方的重试逻辑有问题，让它换号而不是悄悄入库两条。
11. 端点管理的入口是**自动化编辑器头部的「入站端点」按钮 + 弹窗**（`HookEndpointModal`），不是触发器面板里的卡片：凭据要单次展示且弹窗要能独立于画布选中状态打开，放在头部更顺手；触发器面板只管字段、保留天数与样例。
12. 「新建记录」的幂等键落在 `(source_event_id, source_step_key)`，只在 `webhook_received` 运行里写入；别的触发器的写入不带来源事件（它们本来就没有事件号）。
13. worker 认「来源事件重复」靠**约束名** `record_source_event_unique`（`mt_db::error::is_unique_constraint`，约束名挂在错误的 source 上、不进对外 details），不是「值重复但没说是哪个字段」的推断：
    别的唯一索引冲突（收件主键、字段唯一等）照常当失败，不会被误当成重放。单测 `t3_only_source_event_unique_constraint_counts_as_source_duplicate`。
14. 再次 POST 建端点是 upsert，`created_by` **换成这次操作的人**（见 §3）；真库测试 `t3_disabled_signature_endpoint_answers_401_and_regenerated_by_last_creator`。
15. 停用的签名端点、解不开密封密钥的端点：公开接口一律 401 mismatch（不是 500），解不开时服务端记 error 日志；单测 / 真库测试同上。
16. Origin 绕过精确到 `/api/v1/public/hooks/{uuid}`（`identity::is_hook_path`），单测 `t3_hook_origin_bypass_matches_only_the_exact_path`（负向 10 条路径）。
17. 裸 `{{trigger.body}}` 不再放行（§2 路径门禁）：前后端都只认 `trigger.body.<已声明字段>`。

## 8. 测试

- `cargo test -p mt-api --test t3_inbound_webhook`（真库，6 例，名字带 `t3_`）：端点生命周期（建 / 查 / 轮换 / 停用，凭据只出现一次，审计不含凭据）与 Bearer 去重；签名模式的时间窗与事件号比对；
  停用的签名端点正确 / 错误签名都 401 且不入队、重新生成后新密钥可投且 `created_by` 换人；
  T3-1 缺凭据 / 过期签名 / 原文改变 / 金额为对象 / 请求过大 / 限流各自拒绝且不入队、轮换后旧凭据失效、出站签名格式不变；
  T3-2 并发 10 次同事件只入队一次、排队事务失败后重投可受理、执行器重跑（删检查点）后仍只有一笔 38.5、外部改不了已确认状态。
- `cargo test -p mt-core`：触发器配置解析与 `trigger.body.*` 路径门禁（裸 body 与别的触发器都拒）、字段校验、签名输入拼法。`cargo test -p mt-db`：来源事件约束名判定；`cargo test -p mt-api --lib`：Origin 绕过精确路径。
- `pnpm --dir web test`：触发器字段编辑与样例校验、`trigger.body.*` 路径门禁（含裸 body）与变量选择器、导入导出不带凭据、端点弹窗的单次凭据与轮换 / 停用确认、mock 与合同一致（`hookMock.test.ts`）。
- e2e 见 §6。

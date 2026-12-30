# M9 接口合同：系统设置与文件存储

**状态：已实现。** 本文把散在各处的 `MT_*` 环境变量收成**一份页面可改的系统设置**，并给附件加上 **S3 兼容对象存储**后端与「迁移 → 切换 → 清理」的流程。不改动 [API-M1](API-M1.md) 的业务资源；附件的键与接口沿用 [API-M5 §3](API-M5.md)。

## 0. 一句话

- 设置是一份 JSON 文档，存 `mt_meta.app_setting`（迁移 0025），键 camelCase。页面 `/settings/:slug` 改，**运行时生效**，不用重启；只有监听地址 / 连接池 / 日志格式这几样仍是启动级（`runtime` 只读展示）。
- 升级后**首次启动**把旧的 `MT_*` 环境变量导入一次（[§1.1](#11-存放版本首次启动导入)），之后只认库。
- 文件存储多了一个 `s3` 后端（[§4](#4-s3-后端)）。存储页签上：填 S3 参数 → 测试连接 → 保存 → 迁移存量文件（后台任务）→ 切换后端（立即生效）→ 清理旧后端。

## 1. 设置文档

### 1.1 存放、版本、首次启动导入

- `mt_meta.app_setting` 一行（`id = 1`）：`doc jsonb`、`version bigint`（内容变化才 +1）、`updated_by`、`updated_at`。修改记录在 `mt_meta.app_setting_log`（迁移 0026）：`version`、`changed_paths text[]`、`updated_by`、`created_at`。
- 库里还没有行时（升级后的首次启动），服务用 `Settings::from_env()` 读旧的 `MT_*` 变量生成一份文档，`INSERT … ON CONFLICT DO NOTHING` 插进去（`bootstrap`），启动日志打「已从环境变量导入系统设置」。**之后环境变量里的这些项不再读**；不合法的值退回默认并在启动日志里提示。
- 文档的权威形状是 `crates/mt-core/src/settings.rs` 的 `Settings`；默认值 = 改造前各环境变量的默认值。PUT 是**整份替换**：省略的段 / 字段按默认值，不是合并。

### 1.2 字段

路径用 camelCase 点号；「原变量」是改造前的环境变量名。

**general**（常规）

| 路径 | 类型 | 默认 | 原变量 | 说明 |
|---|---|---|---|---|
| `general.defaultTz` | string | `Asia/Shanghai` | MT_DEFAULT_TIME_ZONE | 请求没带 timeZone 时的 IANA 时区 |
| `general.allowedOrigins` | string[] | `[]` | MT_ALLOWED_ORIGINS | 额外放行的跨站来源 `scheme://host[:port]` |
| `general.formRedirectHosts` | string[] | `[]` | MT_FORM_REDIRECT_HOSTS | 公开表单成功页允许跳转的 https 域名（裸域名，逗号分隔；空 = 只允许站内路径，见 [API-M2](API-M2.md) §2.6.1） |
| `general.maxUploadBytes` | int | §209715200 | MT_MAX_UPLOAD_BYTES | 单个附件上限，1 .. 4 GiB（页面上按 MB 填） |

**storage**（文件存储；见 §4）

| 路径 | 类型 | 默认 | 原变量 | 说明 |
|---|---|---|---|---|
| `storage.backend` | `local` \| `s3` | `local` | — | 当前生效的后端 |
| `storage.localDir` | string | `data/storage` | MT_STORAGE_DIR | 本地盘根目录；容器里给绝对路径。切到 S3 后仍用于迁移存量文件 |
| `storage.s3.endpoint` | string | 空 | — | `https://host[:port]`；空 = AWS 官方端点。MinIO / OSS / RGW 要填 |
| `storage.s3.bucket` | string | 空 | — | 桶名。桶要**预先存在**（object_store 没有 create_bucket） |
| `storage.s3.region` | string | `us-east-1` | — | AWS 必须对；MinIO 随便 |
| `storage.s3.accessKeyId` | string | 空 | — | |
| `storage.s3.secretAccessKey` | string（密钥） | 空 | — | |
| `storage.s3.sessionToken` | string（密钥） | 空 | — | STS 临时凭据用 |
| `storage.s3.pathStyle` | bool | `true` | — | true = path-style（MinIO / RGW / COS）；false = virtual-hosted（AWS） |
| `storage.s3.allowHttp` | bool | `false` | — | 允许 `http://` 明文端点（内网 MinIO）；端点是 http 时必须打开 |
| `storage.s3.skipTlsVerify` | bool | `false` | — | 跳过证书校验（自签证书调试用） |
| `storage.s3.prefix` | string | 空 | — | 对象键前缀；只能用小写字母、数字、`/ - .`，不能有空段 |
| `storage.s3.partMb` | int | §8 | — | 分片大小 5 .. 5120 MiB |

**ldap**（目录登录，合同 [API-M6 §2](API-M6.md)）：`ldap.url`（空 = 不启用）、`ldap.baseDn`、`ldap.bindDn`、`ldap.bindPassword`（密钥）、`ldap.userFilter`（默认 `(|(mail={login})(uid={login}))`）、`ldap.attrMail`（`mail`）、`ldap.attrName`（`displayName`）、`ldap.emailDomain`、`ldap.defaultRole`（`editor`；不能是 owner）、`ldap.loginHint`、`ldap.startTls`、`ldap.noTlsVerify`、`ldap.timeoutSecs`（§5）。原变量 MT_LDAP_*。

**importExport**（原 MT_IMPORT_* / MT_EXPORT_*，合同 [API-M5 §0.3](API-M5.md)）：`importExport.importMaxMb`（§50，1 .. 4096）、`importExport.importMaxRows`（§500000）、`importExport.importSyncRows`（§10000）、`importExport.importTempHours`（§24）、`importExport.exportSyncRows`（§10000）、`importExport.exportMaxRows`（§1000000）、`importExport.exportPerView`（§2）、`importExport.exportFileDays`（§7）。

**automation**：`automation.webhookAllowPrivate`（`false`，原 MT_WEBHOOK_ALLOW_PRIVATE）、`automation.drainBatch`（§200）、`automation.deliverBatch`（§20）、`automation.runBatch`（§20）。

**notifications**（自动化通知渠道）：`notifications.smtp` 包含 `enabled / host / port / security / username / password / from / timeoutSecs`；`security` = `plain | start_tls | tls`，默认 STARTTLS、587 端口、10 秒超时。`notifications.dingtalk` 包含 `enabled / webhook / secret`；`notifications.wecom` 包含 `enabled / webhook`。机器人地址必须 HTTPS；邮件发件地址要是有效邮箱。SMTP 密码、机器人 Webhook 和钉钉加签密钥均按密钥字段加密保存，GET 脱敏。

**models**：`models.allowPrivate`（`false`，原 MT_MODEL_ALLOW_PRIVATE）、`models.llmCallRecord`（`true`，记录模型分类调用，不含 AI 单元格生成）、`models.planMaxRows`（§20000）、`models.planMaxLlmCalls`（§2000）。

**mcp**：`mcp.ratePerMin`（§120，原 MT_MCP_RATE_PER_MIN；合同 [API-M6 §1.7](API-M6.md)）。

**retention**（保留期，天）：`retention.historyDays` §730、`retention.eventDays` §7、`retention.deliveryDays` §30、`retention.runDays` §30、`retention.notificationDays` §90（含站内通知和邮件 / 机器人投递结果）、`retention.jobDays` §365、`retention.fileOrphanHours` §24（小时）、`retention.fileDays` §30、`retention.trashDays` §30、`retention.llmCallDays` §730、`retention.mcpCallDays` §90。最后两项 §0 = 永不清理；其余必须 ≥ 1。原变量 MT_*_RETENTION_DAYS / MT_FILE_ORPHAN_HOURS。

### 1.3 校验

PUT 时整份校验，问题**一次全报**（`details.issues`，见 §2.2）。规则：

- 不认识的键 → `{path}: 不认识的设置项`；类型不对（数字写成字符串之类）→ `{path}: 格式不正确：…`。
- `general.defaultTz` 必须是合法 IANA 名；`general.allowedOrigins.*` 要写成 `https://host[:port]`（不带路径 / 末尾斜杠）；`general.formRedirectHosts.*` 只能是裸域名（含 `.`，小写化、去重；不带协议 / 端口 / 路径）；`general.maxUploadBytes` 1 .. 4 GiB。
- `storage.localDir` 不能为空；`storage.backend = s3` 时 `bucket / region / accessKeyId / secretAccessKey`（含已存的）必须非空；`endpoint` 填了要是 `http(s)://host[:port]`，是 `http://` 时 `allowHttp` 必须为 true；`prefix` 字符集；`partMb` 5 .. 5120。
- `ldap.url` 非空时：`ldap://` / `ldaps://` 开头，`baseDn / userFilter / attrMail / attrName` 非空，`defaultRole` ∈ viewer / commenter / editor / admin，`timeoutSecs` ≥ 1。
- 通知渠道启用时 SMTP 主机、发件邮箱或对应 HTTPS Webhook 必填；钉钉启用时加签密钥必填。渠道测试使用当前草稿配置，密码空白沿用已保存密钥。
- 其余数字字段按 §1.2 的范围（标「≥ 1」的都是正整数）。

### 1.4 密钥字段

- 密钥包括 `storage.s3.secretAccessKey`、`storage.s3.sessionToken`、`ldap.bindPassword`、`notifications.smtp.password`、`notifications.dingtalk.webhook`、`notifications.dingtalk.secret`、`notifications.wecom.webhook`，以及审计锚点密钥（完整路径见 `Settings::SECRET_PATHS`）。
- 库里是密文：`enc1:` + Base64(AES-256-GCM)，密钥来自 **MT_MODEL_SECRET_KEY**（和模型连接的密钥同一把，`mt-flow::models::seal_text`）。没设根密钥（`runtime.modelKeySet = false`）时 PUT 带非空密钥 → 400，`issues` 指到第一个密钥字段。
- GET 永远脱敏：`doc` 里密钥是空串，有没有设看 `secrets`（路径 → bool）。
- PUT 时密钥留空（或省略）= **保留原值**；要清空就……不提供清空（换一个新值即可）。

### 1.5 生效方式

- **运行时生效**（PUT 成功即生效，所有实例通过实时事件同步）：全部业务设置——默认时区、上传 / 导入 / 导出上限、Webhook 内网开关与各批量、模型策略、MCP 限速、保留期、LDAP、文件存储后端（重建 `Storage` 实例）、跨站来源。
- **改了要重启**（只在 `runtime` 里展示）：`MT_BIND`、`MT_POOL_*_MAX`、`MT_INSTANCES`、`MT_WEB_DIR`、`RUST_LOG` / `MT_LOG_FORMAT` / `MT_ACCESS_LOG`、`MT_MODEL_SECRET_KEY`。
- worker 每一轮取一次设置快照；模型调用、MCP 限流每次调用读当前值。

## 2. 接口

路由都在 `/api/v1` 下、`require_admin` 层内；写操作（PUT / 迁移 / 清理 / 取消 / 测试连接）要求 **owner**，否则 403。错误格式见 [接口说明](README.md#接口)。

### 2.1 GET /settings

admin 及以上可读。返回：

```json
{
  "version": 7,
  "doc": { "general": {...}, "storage": {...}, "ldap": {...}, "importExport": {...}, "automation": {...}, "notifications": {...}, "models": {...}, "mcp": {...}, "retention": {...} },
  "secrets": { "storage.s3.secretAccessKey": true, "storage.s3.sessionToken": false, "ldap.bindPassword": false, "notifications.smtp.password": false },
  "updatedBy": { "id": "<uuid>", "name": "张三" },
  "updatedAt": "2026-12-20T08:00:00Z",
  "runtime": { "version": "0.1.0", "git": "abc1234", "bind": "0.0.0.0:8080", "instances": 1, "poolMax": { "meta": 6, "data": 20, "ddl": 2 }, "webDir": "/app/web", "logFormat": "json", "accessLog": true, "modelKeySet": true, "reportPdfIssue": null, "reportOriginSet": true, "pushConfigured": false },
  "activeStorage": "local:/app/data/storage",
  "otherBackend": "s3",
  "otherStorage": "s3://minio:9000/mtable",
  "otherStorageError": null,
  "recent": [ { "version": 7, "changedPaths": ["mcp.ratePerMin"], "updatedBy": { "id": "<uuid>" }, "createdAt": "2026-12-20T08:00:00Z" } ]
}
```

- 还没有任何修改时 `version = 0`、`doc` 是默认值、`updatedBy / updatedAt = null`。
- `runtime.reportPdfIssue` 为启动时的 PDF 试渲染错误，成功为 null。`reportOriginSet` 表示 HTTPS 站点根地址校验通过，`pushConfigured` 表示推送发送器能从环境初始化。SMTP 取 `doc.notifications.smtp.enabled`。这些值不表示已投递成功。
- `activeStorage` = 当前生效后端的描述（`local:<目录>` 或 `s3://<host>/<bucket>[/<prefix>]`，不含密钥）。
- `otherBackend` 是迁移的方向（`local ↔ s3`）；`otherStorage` = 另一个后端按**当前设置**能不能建出实例：能 → 描述，不能 → `null` + `otherStorageError`（原因）。
- `recent` 最近若干条修改记录，新的在前。

### 2.2 PUT /settings?expectedVersion=N

owner。body 是整份文档（§1.2）。`expectedVersion` 可为 0（还没行时），必须等于当前 `version`。

- 200：密钥合并、规范化后与现有内容相同则返回原版本，不记修改日志、不重载配置，仍检查 `expectedVersion`。有变更时返回和 GET 一样的视图（已含新版本、新 `activeStorage`）。服务端顺序：落库 → 重建运行时对象（存储 / 目录 / 限流读新值）→ `pg_notify` 广播 `settings` → 所有实例（含自己）reload。
- 400 `VALIDATION_FAILED`：`details.issues: [{ path, message }]`（§1.3、§1.4）。
- 412 `VERSION_CONFLICT`：`details.current` 是服务器上的版本。页面用它更新本地版本、保留改动让用户再保存。

### 2.3 POST /settings/storage/test

owner。body 是 `StorageSettings`（`backend / localDir / s3`）。按 **body** 建一个实例探一遍（写一个探针对象 → 读回比对 → 删掉）；`s3.secretAccessKey / sessionToken` 留空用**当前设置**里的，所以填完参数还没保存就能测。永远 HTTP 200：

```json
{ "ok": true,  "latencyMs": 12 }
{ "ok": false, "latencyMs": 1001, "error": "连不上：dns error: ...", "code": "STORAGE_UNAVAILABLE" }
```

`error` 带原因链（截 500 字符）；`code` 是 AppError 的 code（`CONFIG_INVALID` / `STORAGE_UNAVAILABLE`）。local 后端也能测（目录建不出来会报）。

### 2.4 存储任务（系统任务）

迁移 / 清理是后台任务（`mt_meta.job`，kind `storage_migrate` / `storage_cleanup`），**不挂 Base**（`baseId` 为空；迁移 0027 把 `base_id` 放开为可空并加了 `job_base_kind_check`）。同一时刻只跑一个（迁移和清理互相会打架）。owner 才能开，admin 能看。

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/settings/storage/migrate` body `{ "from": "local", "expectedVersion": 7 }` | 建迁移任务：源 = `from`，目标 = 另一个。两边实例都按当前设置建，和当前生效的是哪个无关 |
| POST | `/settings/storage/cleanup` body `{ "backend": "s3", "expectedVersion": 7 }` | 建清理任务：删掉 `backend` 里的全部文件。它要是当前生效的后端 → 400（worker 再兜一道） |
| GET | `/settings/storage/jobs` | 最近 20 个存储任务，新的在前：`{ "items": Job[] }` |
| POST | `/settings/storage/jobs/{id}/cancel` | 取消排队 / 进行中的；已结束 → 400 |

- 创建任务时前端一并提交当前设置的 `expectedVersion`。版本不符返回 412。兼容旧调用方省略该参数，按提交时的配置生成目标快照。队列中已有旧版任务缺少快照时，执行器会停止并提示重新确认。
- 排队和执行期间不能修改存储配置，其他配置仍可修改。每次删除前检查任务状态。迁移任务标为 `done` 时仍须检查顶层的 `failed` 和 `errors`。最近一次从该位置迁出有失败项或执行中断时，重新迁移成功后才能清理。
- 两边任一后端按设置建不出实例 → 400 `VALIDATION_FAILED`，`details.issues[0].path` 是 `from` / `to` / `backend`，message 是原因。
- 已有系统任务在跑 → 409 `JOB_IN_PROGRESS`，`details.jobId`。
- 任务形状沿用 [API-M5 §2.1](API-M5.md) 的 Job（`id / jobType / fileName / requestedBy / status / progress / size / error / createdAt / startedAt / finishedAt`），没有 `baseId / tableId / viewId`；`jobType` 是 `storageMigrate` / `storageCleanup`；`fileName` 是一句描述（`local:… → s3://…` / `清理 s3://…`）。`progress` = 已处理文件数 / 总数。
- `done` 后 `detail`（平铺在最外层）是结果：

```json
{ "migrated": 120, "skipped": 3, "failed": 1, "bytes": 104857600, "total": 124,
  "errors": [ { "key": "files/ab/cd/...", "error": "拷贝失败：..." } ],
  "from": "local", "to": "s3" }
```

```json
{ "deleted": 123, "failed": 0, "bytes": 104857600, "total": 123, "errors": [], "backend": "s3" }
```

- 迁移语义：从源 `list()` 枚举键；目标里**同键同大小**的跳过（`skipped`），其余流式拷贝（`open → create → copy`）；单个文件失败不中断，记进 `errors`（最多 20 条），`failed` 计数。取消：每 25 个文件查一次状态，`cancelled` 后不再拷，已拷的留着（再跑一次会跳过）。
- 进度与结束走实时事件 `jobs.changed`（`baseId: null`，见 §2.5）；`settings` 相关页面据此刷新。
- 拿系统任务的 id 去调 Base 下的任务接口（`/bases/{id}/imports/{jobId}` 等）→ 404。

### 2.5 实时事件（合同 [API-M4 §4](API-M4.md)）

- `settings.changed` `{ version }`：PUT 成功后广播；页面收到后无未保存改动就重载，有改动就标「服务器上的设置已是版本 N」。
- `jobs.changed` `{ baseId: null }`：存储任务的状态 / 进度变化。

### 2.6 POST /settings/notifications/test

owner。用未保存的通知渠道草稿发送一条测试消息；每账号 30 秒限一次。SMTP 请求需提供 `recipient`，群机器人使用配置中的 Webhook。密钥字段留空沿用当前保存值。响应始终是测试结果：

```json
{ "ok": true, "latencyMs": 183 }
{ "ok": false, "latencyMs": 1001, "error": "SMTP 连接超时" }
```

测试邮件地址会校验格式并拒绝 SMTP 命令或邮件头注入。测试消息不写自动化投递队列，也不会创建运行记录。

## 3. 页面

- 路由 `/settings`（跳到通用）和 `/settings/:slug`，10 个页签：`general` 通用（含「运行信息」`runtime` 与「最近修改」`recent`）/ `storage` 存储 / `ldap` / `import-export` / `automation` / `notifications` 通知渠道 / `models` / `mcp` / `retention` / `audit`。头像菜单「系统设置」入口。
- 非 admin 看不到；admin 只读（控件禁用），owner 可改。字段按 `web/src/features/settings/settingsSchema.ts` 画（密码框 / 开关 / 下拉 / 标签 / 时区自动补全；数字按 MB 填的自动换算成字节）。
- 有改动出现底部保存条「有 N 处改动还没保存」（放弃 / 保存）；保存 400 时错误挂到对应字段下；412 时保留改动、提示服务器已是版本 N。
- 存储页签两张卡：
  - **测试连接**：显示「当前生效：…」；按钮用屏幕上的草稿调 §2.3，结果「可以用，N ms」或「连不上」+ 原因；有未保存改动时提示保存后才切换。
  - **迁移与切换**：显示另一个后端能不能用（`otherStorage / otherStorageError`）；三个按钮——**开始迁移**（确认：拷完不会自动切换）、**切换到对象存储 / 本地目录**（确认：立即生效；等价于把 `storage.backend` 改掉并保存，有未保存改动时禁用）、**清理旧文件**（高影响确认：删了找不回来；清的是另一个后端）。进行中的任务显示进度和「取消」，此时三个按钮都禁用；最近的任务列表在下面。
  - **通知渠道**：SMTP、钉钉和企业微信各自启用；所有者可用草稿设置发送测试邮件或群消息。连接测试每个账号 30 秒限一次，非所有者只读。

## 4. S3 后端

- 依赖 `object_store` 0.14（只开 `aws-base` + `reqwest` 传输 + `ring`，不拖 aws-lc-rs）。`crates/mt-storage/src/s3.rs` 的 `S3Storage` 实现 [API-M5 §3.4](API-M5.md) 的 `Storage` trait，和 `LocalDir` 同一合同：`put / get / open / create / delete / size / list / describe`。
- 对象键 = `prefix + key`（`files/ab/cd/<id>`、`imports/<id>/source`、`exports/<id>.<ext>`，合同 API-M5）；键仍过 `check_key`。库里只存 key，切换后端不动业务代码。
- `create`（流式写，上传 / 导出用）是 `S3Writer`：攒够 `partMb` 就 CreateMultipartUpload + UploadPart，最多一片在传，内存上限 ≈ 一个分片 + 一小块；没攒够就 shutdown 的小文件走单次 PutObject；没 shutdown 就被丢掉（上传出错）→ Drop 里 AbortMultipart，不给桶留半截分片。`poll_write` 缓冲满时先腾空间再收数据，腾不出来就 Pending（不收）。
- 不存在（NoSuchKey / 404）= `None`；其它错误 = `STORAGE_UNAVAILABLE`（503，可重试，带原始原因链）。`delete` 幂等。`list` 按 `prefix` 列举、只认合法键。
- 探针 `mt_storage::probe`：`probe-<uuidv7>` 写读删，`测试连接` 用它。
- 兼容：AWS S3、MinIO、阿里云 OSS、腾讯云 COS、Cloudflare R2、Ceph RGW（都走 SigV4）。桶必须预先存在。

## 5. 升级与兼容

- 迁移 0025（`app_setting`）、0026（`app_setting_log`）、0027（`job.base_id` 可空 + kind CHECK + `job_base_kind_check`）。旧导入 / 导出任务行不受影响。
- `.env.example` / compose 只保留启动级变量；业务配置在页面。旧 `MT_*` 业务变量只在升级后首次启动读一次。
- 不设 `MT_MODEL_SECRET_KEY` 时一切照常，只是存不了密钥类设置（§1.4）。

## 6. 测试

- `crates/mt-db/tests/m9_settings.rs`：get / put（版本 +1、修改人）/ 412 / bootstrap 只插一次。
- `crates/mt-api/tests/m9_settings_api.rs`：GET 脱敏、PUT 校验与 400、412、密钥保留、测试连接；`m9_storage_jobs.rs`：LocalDir → LocalDir 全流程（建任务 / 409 / 进度 / 取消 / 清理当前后端 400）。
- `crates/mt-storage`：`InMemory` 合同单测 + `SlowStore`（开会话先 Pending）回归；`tests/s3_endpoint.rs` 对真 S3（`MT_TEST_S3_ENDPOINT / BUCKET / ACCESS_KEY_ID / SECRET_ACCESS_KEY`，缺则跳过）跑探针 / 分片 / 作废，桶不存在自己用 SigV4 `PUT /{bucket}` 建。CI backend job 起 MinIO（`alpine/minio` 固定 tag；拉不到只告警）并注入这四个变量。
- web：`SettingsPage.test.tsx`（表单 / 保存条 / 400 / 412 / 实时 / 测试连接 / 迁移卡片）；`scripts/e2e.mjs`「系统设置」冒烟（测试连接、改 MCP 限速保存后接口生效且版本 +1、修改记录、旧版本 412）。

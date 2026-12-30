# LLM 调用数据留存与日志方案（已实施）

> **状态（2026-12-20）**：§6 的九项任务均已完成，包括 Compose 日志轮转。§8 三件事按文中默认实施（730 天默认保留、导出 / 统计 / 页签只给 admin、候选每行存一份）。文中 §1 的「现状」是改造前的代码事实，保留作对照；与代码不一致处以代码为准（§6 表已按实际名字改过）。
>
> 回答两件事：① 调用模型的数据现在有没有存、怎么存成能训练分类小模型的样子；② 日志太少，怎么补。§6 是按提交粒度拆的实施清单，每片可以独立成立。
> 配套：[自动化导入与数据处理方案](自动化导入与数据处理方案.md)（LLM 分类步骤的业务语义）· [技术方案](技术方案.md) §5（三层事件，别混）· [API-M6](API-M6.md) §1.7（MCP 审计约定）。

## 0. 先说结论

1. **模型调用数据现在没有存。** 三条入口（导入方案运行、自动化「处理数据」节点、模型连接「测试」）都走同一个出口 [models.rs](../crates/mt-flow/src/models.rs)，出口只把最终类别的字符串交回去；发了什么字段、候选是哪些、模型原话、耗时、token、失败原因，一样都没落盘。能找到的只有**结果**：导入方案的行结果里有 `cells` 和 `trace` 的状态，自动化的检查点里有 `cells` 和出错行的 `issue`——而自动化运行只留 **30 天**（`MT_RUN_RETENTION_DAYS`）。
2. **缺的最关键一样是候选集。** 候选来自字段值 / 选项 / 关联表时每次运行都不同，模型回的是编号（如 `{"id":"3"}`），离开当时候选集就还原不出标签。所以新建一张 `mt_meta.llm_call`：每次调用一行，输入、候选、原话、解析结果、度量、事后修正全在里面；保留期独立（默认 730 天）；管理员可导出 NDJSON 给训练脚本。
3. **日志的问题不是级别不够低，是三缺：缺成功路径、缺串联 id、缺落点。** 全仓约 90 条 tracing 调用里 60 多条是 warn / error；没有 HTTP 访问日志；没有 request id；纯文本不好采集；前端零日志；MCP 成功调用无痕。方案：stdout 改 JSON + request id 贯穿 + 访问日志 + 补成功路径；库里补 `llm_call` 与 `mcp_call` 两张业务日志表并给界面；前端补最小日志与带请求 ID 的错误提示；容器日志加轮转。

## 1. 现状（代码事实，2026-12-20）

### 1.1 LLM 调用：一个出口，三条入口

出口：[models.rs:118](../crates/mt-flow/src/models.rs#L118) `classify()` → `request_category()`（:140）。OpenAI 兼容 `POST {endpoint}/chat/completions`（:183），`temperature 0`、`max_tokens 300`，system 提示是固定模板，user 是发送字段的 `input.to_string()`；响应只取 `choices/0/message/content`，经 `parse_category()` 宽容解析后**返回一个 `String`**。路上一律不记：响应里的 `usage` 丢弃、耗时没量、非 2xx 只剩「模型服务返回 HTTP n」、响应体丢弃；发请求前被地址校验（公网必须 HTTPS、内网需 `MT_MODEL_ALLOW_PRIVATE`、32 KB 上限）拦下的，同样无痕。

| 入口 | 位置 | 调用方式 | 上限 |
|---|---|---|---|
| A 导入方案运行 | [import_plans.rs:845](../crates/mt-api/src/import_plans.rs#L845) | 处理阶段逐行、逐 LLM 步骤串行 | `MT_IMPORT_PLAN_MAX_LLM_CALLS`，默认 2000 / 次（:840） |
| B 自动化「处理数据」 | [data.rs:217](../crates/mt-flow/src/data.rs#L217)，由 worker 的 [executor.rs:711](../crates/mt-worker/src/executor.rs#L711) `ProcessData` 调 | 节点内逐行串行 | 硬编码 2000 / 节点（:214） |
| B′ 核对页「重试」 | [automations.rs:814](../crates/mt-api/src/automations.rs#L814) `retry_flow_row` | 单行再调一次 | — |
| C 模型连接「测试」 | [model_connections.rs:105](../crates/mt-api/src/model_connections.rs#L105) | 用户填样本看结果 | — |

A、B、B′ 都经 [categories.rs:300](../crates/mt-flow/src/categories.rs#L300) `classify()`：没有 `source` 时类别名直接当允许列表（:324）；有 `source`（字段值 / 选项 / 关联表多级路径）时候选编号 `1..n` 加 `__no_match__`，提示里附 `{id,name}` 清单让模型回编号（:331–343），再由 `apply_choice()` 按编号找回完整路径回填各层。

MCP（[mcp.rs](../crates/mt-api/src/mcp.rs)）是**入站**：外部智能体调 mtable，不是 mtable 调模型，不在「LLM 调用数据」范围；它的调用日志在 §4.4。

### 1.2 现在落了什么、留多久

| 入口 | 输入 | 输出 | 调用元数据 | 保留期 |
|---|---|---|---|---|
| A | `import_plan_row.source`：整行来源 JSON（[0020_import_plans.sql:43](../migrations/0020_import_plans.sql#L43)） | `result.cells` 的输出列 + `trace` 每步 `state`（success / failed / manual / skipped）+ `llm_calls` 计数（[import_plans.rs:477](../crates/mt-api/src/import_plans.rs#L477)） | **无**：说明、候选、连接 / 模型、原话、耗时、token、错误原文都没有，失败只有一行文案进 `reason` | 跟导入任务：`MT_JOB_RETENTION_DAYS` 默认 365 天（[mt-db import_plans.rs:538](../crates/mt-db/src/import_plans.rs#L538) `prune`） |
| B / B′ | `automation_run_input.payload`（[0021:5](../migrations/0021_automation_data_flow.sql#L5)） | 检查点里的 `rows` 各行 `cells`，出错行才有 `issue` | `automation_run.steps` 每步只有 `{key,type,status,ms,error,detail}`，合同明文**「不存输入输出值」**（[0006_m3_automation.sql:49](../migrations/0006_m3_automation.sql#L49)） | `MT_RUN_RETENTION_DAYS` 默认 **30 天**（[mt-db automations.rs:32](../crates/mt-db/src/automations.rs#L32)）→ 一个月后训练数据没了 |
| C | — | — | — | **什么都没存** |

结论：现有数据拼不出一条完整样本（缺候选集与说明）；即使勉强拼，自动化这条一个月就过期。

### 1.3 日志现状

| 层 | 现状 | 问题 |
|---|---|---|
| 进程日志（stdout） | `tracing` + `tracing_subscriber::fmt()`，纯文本、无 JSON、无 request id（[main.rs:250](../crates/mt-server/src/main.rs#L250)）；`RUST_LOG=info,sqlx=warn`（[compose.yml:38](../compose.yml#L38)） | 采集端不能按字段检索；慢 SQL 全静默 |
| 覆盖面 | 全仓约 90 条 tracing 调用：info 约 20 条（基本是启停与后台清理的汇总），debug 3 条，**其余 60 多条全是 warn / error**；请求失败才在 [error.rs:29](../crates/mt-api/src/error.rs#L29) 记一行 code + message | 成功路径无痕；没有 HTTP 访问日志（tower-http 只开了 `fs`）；失败行没有路径、用户、耗时 |
| 串联 | 无 request id；worker 各循环只有 started / stopped（[mt-worker lib.rs:223](../crates/mt-worker/src/lib.rs#L223)） | 用户说「刚才导出失败了」，找不到对应的那几行 |
| MCP | 只记失败 warn（[mcp.rs:213](../crates/mt-api/src/mcp.rs#L213)），成功无记录 | 不知道哪个 key 在用、调了什么、多慢 |
| 前端 | `web/src` 零 `console.*`，没有 error / unhandledrejection 处理；[client.ts:85](../web/src/api/client.ts#L85) 失败只抛 `ApiError` | 白屏、报错时没有任何线索 |
| 部署 | api 与 worker 同进程、一条 stdout（[main.rs:165](../crates/mt-server/src/main.rs#L165)）；compose 没配日志驱动 | 容器日志无限增长 |

## 2. 目标与约束

**目标**

- G1 每次真正发到模型的调用都留一行完整记录，结构化、可导出，能直接当分类小模型的训练集。标签 = 模型给出的类别（已定）。
- G2 任一条链路——一次请求、一次运行、一个任务、一次 MCP 调用——都能用一个 id 把 stdout 里的行串起来；成功路径有 info，细节在 debug。
- G3 库里的业务日志表补齐：`llm_call`、`mcp_call`，各有保留期、清理和界面。

**约束**

- C1 密钥与敏感头不进任何日志：模型密钥只在 [models.rs](../crates/mt-flow/src/models.rs) 内解密；日志里只允许出现连接 id、模型名、endpoint 的 host。
- C2 stdout 与 `automation_run.steps` 继续**不记业务值**（沿用 M3 约定）。唯一例外是 `llm_call`——它就是训练数据，必须记值，用独立保留期 + 仅管理员可导出来管。
- C3 不加基础设施：还是一个 PG、一个进程、一条 stdout；不接 Loki / OTLP，JSON 格式给将来的采集留口。
- C4 依赖方向不变：表与读写放 mt-db；调用与记录逻辑放 mt-flow；访问日志中间件放 mt-api；subscriber 在 mt-server；mt-worker 与 mt-api 仍互不引用。
- C5 记录不影响业务：`llm_call` 写失败只 warn；记录在拿到模型响应之后写，不在请求前写。
- C6 每一片可独立提交、独立测试（§6）。

## 3. 方案一：LLM 调用记录（训练数据）

### 3.1 为什么是新表，不是往运行记录里塞

- 三条入口共用一个出口，记录逻辑放出口一处；运行记录各有各的合同（自动化明文不存值），不该为训练数据去改合同。
- 保留期必须独立：自动化 30 天、导入 365 天，训练集要的是一直在长的池子。
- 导出只扫一张表、按 `task_key` 分组，不用在两种 jsonb 结构里拼。

### 3.2 表结构（migration `0023_llm_call_log.sql`）

~~~sql
CREATE TABLE mt_meta.llm_call (
    id                 uuid PRIMARY KEY,                      -- UUIDv7，按时间有序
    created_at         timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    -- 来路
    origin             text NOT NULL CHECK (origin IN ('import_plan','automation','automation_retry','connection_test')),
    run_id             uuid,                  -- import_plan_run.id / automation_run.id；连接测试为空
    row_number         bigint,                -- 行号；连接测试为空
    step_id            text,                  -- 导入方案 step.id；自动化为节点 key
    step_name          text,                  -- 自动化节点名；导入方案为空
    output_column      text NOT NULL,         -- 结果写进哪一列
    attempt            smallint NOT NULL DEFAULT 1,   -- 同一行同一列第几次调用（核对页重试 +1）
    base_id            uuid,                  -- 连接测试为空
    actor_id           uuid,                  -- 谁触发的（requested_by / 操作者）
    -- 模型（不存密钥）
    connection_id      uuid NOT NULL,
    model              text NOT NULL,         -- 请求里的 model
    endpoint_host      text NOT NULL,         -- 只存 host[:port]
    response_model     text,                  -- 响应 body.model，有的服务商和请求的不同
    response_id        text,                  -- 响应 body.id，服务商侧排障用
    -- 输入
    input              jsonb NOT NULL,        -- 发送字段 {列名: 值}（出口已有 32 KB 上限）
    instructions       text NOT NULL,         -- 说明；numbered 模式是拼好候选后的完整提示
    candidates         jsonb NOT NULL,        -- [{id,name,path}]；plain 模式 id = name、path = [name]
    prompt_variant     text NOT NULL CHECK (prompt_variant IN ('plain','numbered')),
    prompt_version     smallint NOT NULL DEFAULT 1,   -- system / user 模板文本改了就 +1
    task_key           text NOT NULL,         -- sha256(instructions + 排序后的候选路径)：同一步骤同一候选集 = 同一个 key
    -- 输出
    status             text NOT NULL CHECK (status IN ('success','invalid','http_error','network_error')),
    http_status        integer,
    raw_content        text,                  -- choices/0/message/content 原文，截 4 KB
    category           text,                  -- 解析后最终写进单元格的类别（numbered 模式 = 末级名）
    category_path      jsonb,                 -- numbered 模式的完整路径 [一级, 二级]；plain 模式 = [category]
    error_code         text,                  -- §3.3 的稳定码
    error              text,                  -- 人话（models.rs 现有文案）
    -- 度量
    latency_ms         integer NOT NULL,      -- 从发出请求到读完响应
    prompt_tokens      integer,               -- 响应 usage 里有才记
    completion_tokens  integer,
    -- 事后修正：训练集质量的关键（§3.5）
    overridden         boolean NOT NULL DEFAULT false,   -- 用户在核对页改了这一格
    final_value        text                               -- 改成了什么
);
CREATE INDEX llm_call_time_idx   ON mt_meta.llm_call (created_at);
CREATE INDEX llm_call_target_idx ON mt_meta.llm_call (run_id, row_number, output_column, attempt);
CREATE INDEX llm_call_task_idx   ON mt_meta.llm_call (task_key, created_at);
COMMENT ON TABLE mt_meta.llm_call IS '每一次真正发到模型的分类调用：输入、候选、原话、解析结果、度量、事后修正。训练数据，保留期独立（MT_LLM_CALL_RETENTION_DAYS）。';
~~~

说明：

- **只记真正发出去的调用。** 发请求前被拦下的（地址不合法、内网未放行、超过 32 KB、没选连接）是配置错误，走 §4 的 warn 日志，不进表——对训练没用，进表还把失败率算歪。
- `status` 四种：`success` 解析成功且在候选内；`invalid` 模型回了但用不了（空、JSON 坏、类别不在候选内）；`http_error` 非 2xx；`network_error` 连接 / 超时 / 读流失败。
- `raw_content` 截 4 KB：正常回复几十字节；模型不听话写了长文时留个头就够判断。不存整段 HTTP 响应体。
- 候选集每行存一份（最大 200 项 × 路径，`prepare()` 已限 64 KB），jsonb TOAST 会压缩。量真的大了再拆 `llm_task` 表按 `task_key` 去重，多一次 join；现在不值得。
- `task_key` 让导出脚本一眼分出「这是哪个分类任务」：同一个步骤、同一套候选 = 同一个标签空间。小分类器必须按 `task_key` 分别训练。

### 3.3 状态与错误码（内部稳定码，不进公开错误注册表）

| status | error_code | 触发点（models.rs 现有文案） |
|---|---|---|
| http_error | `MODEL_HTTP` | 「模型服务返回 HTTP n」 |
| network_error | `MODEL_TIMEOUT` / `MODEL_NETWORK` | 「模型服务连接失败或超时」「读取模型响应失败」 |
| http_error | `MODEL_TOO_LARGE` | 「模型响应过大」 |
| invalid | `MODEL_EMPTY` | 「模型未返回分类」「模型未返回类别」 |
| invalid | `MODEL_INVALID_JSON` | 「模型未返回有效的分类 JSON」 |
| invalid | `MODEL_OUT_OF_RANGE` | 「模型返回了允许范围外的类别」 |

### 3.4 写入路径

1. **出口返回结构化结果。** `models::classify` 的返回从 `Result<String, AppError>` 改为 `Result<Classified, ModelFailure>`：`Classified` 带 `category, category_path, raw_content, http_status, response_model, response_id, latency_ms, usage`；`ModelFailure` 带 `code, message, http_status, raw_content, latency_ms`。网络层与解析逻辑不动，只多采集。
2. **调用方带上下来路。** `categories::classify` 多一个参数 `CallContext`（`origin, run_id, row_number, step_id, step_name, output_column, attempt, base_id, actor_id`），三条入口各自填好；`models::classify` 拿到响应（成功或失败）后组 `LlmCallRecord`，用 `pools.meta` 写一行。
3. **写了就完，不等不重试。** 一次 LLM 调用本身几百毫秒到几秒，一行 insert 1 ms 上下，内联写比引缓冲区简单且不会丢。写失败 `tracing::warn!`（带 run id / request id），业务照常。`MT_LLM_CALL_RECORD=0` 时整段跳过（排障临时用）。
4. **提示词版本。** system / user 模板抽成常量并标 `PROMPT_VERSION`；改模板文本必须 +1，否则新旧样本混在一起说不清。
5. **核对页修正回写。** [import_plans.rs:997](../crates/mt-api/src/import_plans.rs#L997) `edit_row` 已经算出用户改了哪些列（`changed`），[automations.rs:624](../crates/mt-api/src/automations.rs#L624) `edit_flow_row` 同理。改动的列若是 LLM 步骤的输出列，就把该 (run, row, column) 最新一次 `attempt` 的行置 `overridden=true, final_value=新值`。
6. **重试。** `retry_flow_row` 与导入方案重跑时 `attempt` = 该 (run, row, column) 已有最大值 + 1，旧行留着——「第一次失败、第二次成功」本身是有用信息。

### 3.5 核对页的修正 = 免费的纠正标签

用户在核对页把模型给的「餐饮」改成「交通」，等于拿到一条**纠正标签**：训练时要么丢弃这条模型标签，要么用 `final_value` 当标签。没有这一列，训练集里会一直混着已知错的样本，也算不出「模型在这个任务上到底错多少」——而这个数正是要不要训练小模型、训到什么程度够用的依据。

### 3.6 导出、统计与界面

**接口（admin 组，与模型连接的建 / 改同组，[lib.rs:340](../crates/mt-api/src/lib.rs#L340)）**

- `GET /api/v1/llm-calls/export?baseId=&runId=&taskKey=&origin=&connectionId=&status=&from=&to=&cursor=&limit=50000`：流式 NDJSON，一行一个样本，单次上限 100 000 行，`cursor` 按 id 翻页（上一行最后一行的 `id`）；响应头 `X-Export-Limit` 是本次上限，行数到上限就用 `cursor` 接着导。默认只导 `status=success`；`overridden` 的行带 `finalValue` 交脚本决定。每行：`id, createdAt, taskKey, origin, status, input, instructions, candidates(末级名数组), label, labelPath, model, promptTokens, completionTokens, latencyMs, overridden, finalValue`。
- `GET /api/v1/llm-calls/stats?taskKey=&origin=&connectionId=&from=&to=`：`tasks[]` 按 `task_key` 给步骤名、输出列、候选数、次数、成功数、p50 / p95 耗时（`percentile_cont`）、token 合计、`overridden` 数、最近调用时间；`total` 给同样的总计加 `successRate` / `overriddenRate`。
- `GET /api/v1/llm-calls?baseId=&runId=&taskKey=&origin=&connectionId=&status=&overridden=&from=&to=&cursor=&limit=50`：调用列表（`items` + `next` cursor，每页最多 200），核对页 / 模型调用页用。
- 全部用运行时 `query_as`（与 [mt-db import_plans.rs](../crates/mt-db/src/import_plans.rs) 一致），不用 `query!` 宏，不动 `.sqlx` 离线缓存。

NDJSON 一行的形状：

~~~json
{"id":"…","createdAt":"…","taskKey":"…","origin":"automation","input":{"摘要":"滴滴打车"},"instructions":"…","candidates":["交通","餐饮"],"label":"交通","labelPath":["交通"],"model":"qwen-plus","promptTokens":61,"completionTokens":5,"overridden":false,"finalValue":null}
~~~

**界面（Base 设置 → 「模型调用」页签，admin 可见）**

- 顶部四个数：调用次数、成功率、p50 / p95 耗时、人工纠正率；按任务（`task_key` → 步骤名 + 候选数）、来源、状态、时间筛。
- 列表：时间、来源（可点进那次运行 / 核对页）、步骤、状态、类别、耗时、token、是否被纠正；失败行展开看 `error` 与 `raw_content`。
- 「导出 JSONL」按钮按当前筛选下载（走上面的 export 接口）。

### 3.7 保留与清理

- `MT_LLM_CALL_RETENTION_DAYS` 默认 **730**，0 = 永不清理。worker 清理轮（[mt-worker lib.rs:276](../crates/mt-worker/src/lib.rs#L276) 起）加一段，照 `prune()` 的写法 500 行一批、`FOR UPDATE SKIP LOCKED`。
- 清理前先导出是运维习惯，README 里写明；不做自动归档到文件。

### 3.8 训练侧的数据契约（这份文档只定契约，不定模型）

- 样本 = `input` 的字段拼成文本（「列名：值」换行拼接），可选拼上 `instructions`；标签 = `category_path`。
- 按 `task_key` 分任务训练；每个任务内按时间切训练 / 验证，不随机打乱——同一个文件里的近重复行随机切会泄漏。
- `status≠success` 不进训练集；`overridden=true` 的用 `final_value` 或丢弃，二选一并记录。
- 评估口径：验证集上小模型与 LLM 的一致率；LLM 自身被人工纠正的比例（`overridden` 率）是上限参考——小模型一致率超过 (1 − 纠正率) 就比 LLM 本身更接近人的判断。

## 4. 方案二：日志

### 4.1 三层，别混（沿用技术方案 §5 的思路）

| 层 | 给谁 | 在哪 | 本方案动作 |
|---|---|---|---|
| L1 进程日志 | 运维排障、开发调试 | stdout（tracing） | JSON 格式、request id、访问日志、补成功路径、字段规范 |
| L2 业务日志 | 用户在界面里看 | PG 表：`automation_run`、`webhook_delivery`、`import_plan_run`、`job`，**新增 `llm_call`、`mcp_call`** | 新表 + 保留期 + 清理 + 界面 |
| L3 审计 | 回溯 | `record_revision`（已有） | 不动 |

原则：**L1 不记业务值**（只记 id、计数、耗时、错误码），**L2 记值但各有保留期与权限**。

### 4.2 后端 stdout

a) **JSON 格式。** `MT_LOG_FORMAT=text|json`，默认 `text`，compose 里给 `json`。`tracing-subscriber` 开 `json` 特性，`fmt().json().flatten_event(true)`（事件与当前 span 的字段都拍平到顶层），不引新依赖。字段名统一 snake_case。

b) **request id 贯穿。** mt-api 加一层 `middleware::from_fn(request_id)`：读 `X-Request-Id`（长度 16–64、仅 `A-Za-z0-9_-`），不合法或没有就生成 UUIDv7；开 `info_span!("request", request_id = %id)` 包住整个请求（`Instrument`），响应头原样返回。identity 中间件判定通过后把 `user_id` 写进当前 span（创建时用 `field::Empty` 预留）；worker 的任务用 `run_id` / `job_id` 作 span 字段。

c) **HTTP 访问日志。** 同一层中间件在响应后打一行 `info`：

~~~json
{"level":"INFO","message":"http","request_id":"…","method":"POST","path":"/api/v1/tables/{id}/records/search","status":200,"ms":34,"user_id":"…","bytes":1234}
~~~

`path` 记路由模板（`MatchedPath`；没匹配上就退到原始路径，404 本来也没有业务值），不记 query 与请求体；`/healthz`、`/readyz`、静态文件不记；SSE `/events` 只记开 / 关。`MT_ACCESS_LOG=0` 可关。

d) **错误行带上下文。** [error.rs:29](../crates/mt-api/src/error.rs#L29) 的 `request failed` 补 `method`、`path`、`ms`（request_id 由 span 带上）；4xx 从 `error` 降到 `warn`，5xx 保持 `error`——现在 422 也是 error，排障时噪音大。

e) **补成功路径。** 加 `info`：导入 / 导出任务开始与结束（已有部分）、自动化运行结束带各步 `status / ms` 汇总、MCP 工具调用成功（§4.4）、LLM 调用按**运行**汇总（结束打一行：calls / failures / p50 / tokens；单次调用只打 `debug`，2000 次一行一个会把日志淹了）。worker 每轮有活干才打 `debug`（drain 多少条、投递多少、跑多少个 run、本轮耗时），没活不打。

f) **字段规范**（写进 [部署指南](部署.md#日志)「日志」一节）：`request_id, user_id, base_id, run_id, job_id, step, ms, code, error`；`error` 永远是字符串（`%e`），不 dump 结构体。禁止出现：`Authorization`、Cookie、模型密钥、带 token 的 Webhook URL、单元格值（`llm_call` 表除外）。

g) **panic 钩子。** `std::panic::set_hook` 把 panic 转成 `tracing::error!`（位置 + 消息），后台任务的 panic 不再只是无 level 的一段 stderr。

h) **慢 SQL。** 不在应用层包一层（sqlx 没有 hook，自己包要把 363 处查询全改一遍）；靠 PG 侧 `log_min_duration_statement=500ms` 与 `auto_explain`，写进部署清单。

### 4.3 LLM 调用在 stdout 里怎么打

- 发请求前被拦下（配置错误）：`warn`，带 `connection_id, code`。
- 每次调用：`debug`，带 `request_id 或 run_id, row_number, output_column, status, error_code, latency_ms, prompt_tokens, completion_tokens`——不记值。
- 运行结束：`info` 汇总（§4.2 e）。要逐次看时 `RUST_LOG=info,mt_flow=debug`。

### 4.4 MCP 调用审计（L2 新表）

~~~sql
CREATE TABLE mt_meta.mcp_call (
    id           uuid PRIMARY KEY,
    created_at   timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    key_id       uuid NOT NULL,      -- mcp_token.id
    base_id      uuid NOT NULL,
    user_id      uuid NOT NULL,      -- key 的创建人
    tool         text NOT NULL,      -- 工具名；不记参数值（API-M6 §1.7）
    status       text NOT NULL CHECK (status IN ('success','error')),
    code         text,               -- 失败时的错误码
    ms           integer NOT NULL,
    result_bytes integer
);
CREATE INDEX mcp_call_key_idx  ON mt_meta.mcp_call (key_id, created_at DESC);
CREATE INDEX mcp_call_time_idx ON mt_meta.mcp_call (created_at);
~~~

- migration `0024_mcp_call_log.sql`；[mcp.rs](../crates/mt-api/src/mcp.rs) 的 `call_tool` 处一行 `insert`（`pools.meta`），成功 stdout `info`，失败维持 `warn`。
- 保留 90 天（`MT_MCP_CALL_RETENTION_DAYS`），worker 清理轮加一段。
- 界面：Base 设置的 MCP key 页每个 key 下显示「最近 20 次调用」（时间、工具、成败、耗时）。

### 4.5 前端

- [api/client.ts](../web/src/api/client.ts) `apiRequest`：失败（非 2xx 或网络错误）打一条 `console.warn`，形如 `[api] POST /bases/x/tables 422 VALIDATION_FAILED 123ms request_id=…`；成功不打。开发模式或 `localStorage.mt_debug=1` 时生效。
- 全局 `window.addEventListener('error')` 与 `unhandledrejection`：`console.error` 带 `message / file:line / componentStack`，并在内存里留最近 50 条的环形缓冲。
- 错误提示（antd message / notification）在非 2xx 时附「请求 ID」小字，用户截图就能对上 stdout。
- Base 设置 → 「诊断」页：版本、git 哈希、实例 id、最近 50 条前端错误，一键复制。
- **不上报后端。** 上报端点是一个新的写入口，要防滥用、限流、清理，收益低于让用户从诊断页复制一段；等真有需要再加 `POST /api/v1/client-logs`。

### 4.6 部署侧

- compose 的 `app` 加 `logging`（json-file，`max-size` 20m、`max-file` 5），环境变量 `MT_LOG_FORMAT=json`。
- [部署指南](部署.md#环境变量)「环境变量」表加新变量；「运行」一节加「怎么看日志」：`docker compose logs -f app`、按 `request_id` grep、常用 `RUST_LOG` 组合。
- 集群采集应用的标准输出后，可按 JSON 字段过滤日志。

## 5. 新增配置汇总

| 变量 | 默认 | 说明 |
|---|---|---|
| `MT_LLM_CALL_RETENTION_DAYS` | 730 | `llm_call` 保留天数；0 = 永不清理 |
| `MT_LLM_CALL_RECORD` | 1 | 关掉则不写 `llm_call`（排障临时用） |
| `MT_LOG_FORMAT` | text | `text` / `json`；容器里给 `json` |
| `MT_ACCESS_LOG` | 1 | HTTP 访问日志开关 |
| `MT_MCP_CALL_RETENTION_DAYS` | 90 | `mcp_call` 保留天数 |

`RUST_LOG` 默认仍是 `info,sqlx=warn`；逐次看 LLM 调用用 `info,mt_flow=debug`。

## 6. 实施拆分（每片一个提交，顺序即依赖）

| # | 片 | 改动 | 验证 |
|---|---|---|---|
| 1 | `llm_call` 表与读写 | `migrations/0023_llm_call_log.sql`；`mt-db/src/llm_calls.rs`：`insert / get / list_for_run / page / max_attempt / mark_overridden / prune / stats`；worker 清理轮加一段；`.env.example` / 部署指南变量 | mt-db 集成测试：插入、纠正、翻页、清理 |
| 2 | 出口结构化 + 三入口带上下来路 | `models.rs` 返回 `Classified / ModelFailure`、`PROMPT_VERSION` 常量；`categories.rs` 加 `CallContext`；[import_plans.rs:845](../crates/mt-api/src/import_plans.rs#L845)、[data.rs:217](../crates/mt-flow/src/data.rs#L217)、[automations.rs:814](../crates/mt-api/src/automations.rs#L814)、[model_connections.rs:105](../crates/mt-api/src/model_connections.rs#L105) 填 ctx 并落行 | models 单测扩：mock 服务回 `usage`、非 2xx、坏 JSON 各断言 `status / error_code`；[tests/automation_retry.rs](../crates/mt-api/tests/automation_retry.rs) 已有 mock LLM，加断言 `llm_call` 行数与 `attempt` |
| 3 | 核对页修正回写 | `edit_row` / `edit_flow_row` 调 `mark_overridden` | 集成测试：改 LLM 输出列 → `overridden=true, final_value`；改别的列不变 |
| 4 | 导出、统计、列表接口 + 「模型调用」页签 | `mt-api/src/llm_calls.rs` 三个端点（admin 组）；前端 Base 设置新页签 | 契约测试：权限 403、过滤、NDJSON 形状、翻页；前端单测 |
| 5 | 日志：JSON + request id + 访问日志 | `mt-server/src/logging.rs` subscriber；`mt-api/src/observability.rs` 中间件（`request_id`）；[error.rs](../crates/mt-api/src/error.rs) 补字段与级别 | 响应头带 `X-Request-Id`、透传合法 id；访问日志用 `fmt().with_writer(捕获)` 断言一行 |
| 6 | 日志：补成功路径与字段规范 | 自动化结束汇总、导入导出、worker 轮次 `debug`、panic 钩子、[部署指南](部署.md#日志)「日志」节 | 既有测试全绿；人工跑一次导入看行数 |
| 7 | MCP 审计 | `migrations/0024_mcp_call_log.sql`、`mt-db/src/mcp_calls.rs` 写入、`mcp.rs` 成功 `info`、清理、key 页最近调用 | [mt-api/tests](../crates/mt-api/tests) 的 MCP 契约测试加断言 |
| 8 | 前端最小日志与诊断页 | `client.ts`、全局错误处理、错误提示带请求 ID、诊断页；vitest 加用例 | 前端单测 |
| 9 | 部署 | compose logging 轮转（`x-logging` json-file 20m × 5，db 与 app 都有）+ `MT_LOG_FORMAT=json` + PG `log_min_duration_statement=500ms`；README | `docker compose config` 通过；启动看一行 JSON |

提交信息照仓库惯例写清这一片做了什么（「LLM 调用记录：新表与读写」之类）。

## 7. 验收标准

1. 跑一次 3 行、含 1 个 LLM 步骤的导入方案：`llm_call` 恰好 3 行，`input / instructions / candidates / raw_content / category / latency_ms / usage` 齐全，三行 `task_key` 相同。
2. 分别制造非 2xx、断网、坏 JSON、类别越界：各一行，`status / error_code / http_status` 符合 §3.3，`raw_content` 有原话（有的话）。
3. 核对页把某一行的 LLM 输出改掉：该行 `overridden=true, final_value=新值`；自动化核对页「重试」后同一 (run, row, column) 有两行、`attempt` 1 和 2。
4. 导出的 NDJSON 能被脚本逐行 `json.loads`；`stats` 的成功率与纠正率手算对得上；「模型调用」页签的四个数与接口一致。
5. 任意一次 `/api/v1` 请求：响应头有 `X-Request-Id`，stdout 里访问日志一行，该请求内所有 warn / error 带同一 `request_id`；`docker compose logs app` 看到的是 JSON。
6. MCP 成功调用：`mcp_call` 一行、stdout 一行 info；全量日志里 grep 不到工具参数值、模型密钥、Cookie。
7. 既有后端 / 前端测试全绿；新增用例落在对应的集成测试文件里。

## 8. 三项配置决策（已按默认实施，要改就是改一个默认值 / 一处权限）

1. `llm_call` 默认保留 730 天、默认开启记录——文中按此写；要改就是改一个默认值。
2. 导出、统计、「模型调用」页签只给管理员（表里是全空间的业务值，模型连接的建 / 改本来就在 admin 组）——还是 editor 也要能看自己 Base 的？
3. 候选集每行存一份（文中方案，简单）还是拆 `llm_task` 表按 `task_key` 去重（省空间，多一次 join）——建议先每行，量大再说。

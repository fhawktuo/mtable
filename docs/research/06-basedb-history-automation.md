# 参考实现调研：basedb — 历史 / 自动化 / 实时协同

> 对象：**basedb**（https://github.com/eodia/basedb ，AGPL-3.0，Rust + PostgreSQL 16 + Next.js）。本机无 checkout，全部由
> `raw.githubusercontent.com/eodia/basedb/main/docs/architecture/` 抓原文核对（2026-12-09）。
> 主依据：**07-historique.md**（1244 行）、**17-automatisations.md**（645 行）、**16-collaboration.md**（366 行）；
> 交叉核对：00-decisions-structurantes.md（A4/A9/A10/A19/A24/A26/A27）、02-catalogue.md（DDL）、08-api-rest-webhooks.md（路由/投递）、11-interface.md（前端消费）、04-types-de-champs.md（字段类型）。
> 结论均标章节号；凡属我推断，写明"推断"。
>
> **前提**：basedb 是「真表」架构 —— 用户表是 `b_<tenant>_<table>` 里的物理表，字段 = 物理列，改字段要 DDL。
> 我们（`docs/业务说明书.md:486`、`:502-504`）是「元数据 + 记录一行一 JSON」，`record(id, table_id, data jsonb, …)`。
> 两者能对上多少，**第 6 节逐条回答 —— 那是全文最重要的部分**。

---

## 0. 结论速览

1. 历史**由 PostgreSQL 触发器捕获**，不是应用层（A10、07 §1.1）：写在数据表的**同一个事务**里，落**同 schema 缓冲表** `_basedb_local.revision_buffer`，再由 **drain** 搬进 `_basedb`。
2. **一次修改 = 1 行头 + N 行明细**（N = `IS DISTINCT FROM` 判定的变更字段数）；**删除时明细含全部字段**，"删除后这行历史是仅存的副本"（07 §3.4）。
3. 粒度是**字段级 delta，但缓冲存整行两幅快照**：捕获只写整行，diff 由 drain 算（07 §1.3 第 1 点）。这个切分对我们极其友好（见 6.2）。
4. **附件不复制字节**：文件字段的单元格值只是一份 `jsonb` 清单（04 §3 bis），历史照抄清单；长文本靠 `COMPRESSION lz4`，**不截断**（A19 禁止静默截断）。
5. **历史 ≠ 事件流**：同一次捕获写**两个缓冲** —— `revision_buffer`→`record_revision`（24 月、delta、字段级）；`change_event_buffer`→`change_event`（7 天、整行、按订阅）。**webhook 从 change_event 生成，不从历史生成**（07 §11.1）。
6. 订阅开关是**贴在数据侧的小表** `_basedb_local.change_feed_state`，每语句一次索引读，**缺行默认"写"**（07 §11.3）。
7. **自动化不用 Redis**：队列就是 `_basedb.automation_run` 表，worker 用 `FOR UPDATE SKIP LOCKED` 取（17 §2.1、A4）。行触发器由 drain 消费 → 入队，所以**任何来源的写入都触发自动化，含 psql 直写**（17 §1.1）。
8. **防环靠"自动化写的行不再触发自动化"**，不是 trace_id 环检测；`run_automation` 显式串联限 3 层（17 §1.1、§2.3）。
9. **失败不重跑**：失败即 `failed`，"已做的步骤保持已做"；靠 `attempt`、`on_error:continue`、webhook 0–3 次重试消化（17 §1.11）。**没有"从失败步骤重试"** —— 与 `业务说明书.md:310` 冲突。
10. **实时 = NOTIFY + SSE，只推信号不推数据**（A26、16 §3.1）。负载：base、table、≤100 个 record id、op 种类、actor。
11. NOTIFY 只在**每实例一条专用 LISTEN 连接**上消费，再扇出 SSE；浏览器收到信号**自己重读 API**（16 §3.2、11 §5）。
12. **Ctrl+Z 撤销"一次事务"**：写接口回 `X-Basedb-Transaction`，前端压 50 步栈，`POST /history/undo` 按事务回滚（16 §4）。
13. 撤销是**再写一次**（进历史），逐字段校验"值是否还是我写的那个"，被动过就整体 `REVISION_SUPERSEDED`。
14. 历史**不可对质**：会话变量不是安全边界，拿到属主账号的人可伪造（07 §2.3）。
15. 已发布 v1 比文档小得多：**日志只有 DEFAULT 分区、drain 每 2 秒轮询、没有 `bulk_operation` 表**（07 "État de la mise en œuvre"）。

---

## 1. 历史捕获架构

### 1.1 全景

```
用户 / 接口 / psql 写一行
   │  ▼ 同一个事务、同一个连接（全部设计的地基，A10）
   ├─ BEFORE INSERT OR UPDATE FOR EACH ROW   tg_<t>__system    → set_updated_at()（_updated_at/_updated_by）
   ├─ AFTER INSERT/UPDATE/DELETE FOR EACH STATEMENT           tg_<t>__capture_ins/upd/del
   │     capture_v1(base_id, table_id, format_version)
   │       ├─► _basedb_local.revision_buffer       整行 before/after 两幅 JSONB（永远写）
   │       └─► _basedb_local.change_event_buffer   仅当 change_feed_state.is_active（07 §11.3）
   │
   COMMIT ──► NOTIFY basedb_drain（每事务一次；同名通知 PG 自动合并，07 §11.4）
                   ▼
             drain（advisory lock class=drain，按库串行，07 §1.4）
              ① 读  revision_buffer WHERE drained_at IS NULL，≤ history.drain_batch(10 000)
              ② 解析 catalog（同读事务、donnees 池）：列名→field_id、record_display、链接目标 display（三阶兜底 §4.2）
              ③ 写 （catalogue 池，一事务）record_revision(1/记录/语句) / record_revision_field(1/变更字段)
                     / record_deletion(delete 时) / bulk_operation(超阈值时) / change_event(订阅时，1/行)
              ④ 回写 drained_at，下轮删除；NOTIFY basedb_live（按表、≤100 id、op、actor）
                   → 各实例 LISTEN → 浏览器 SSE → 浏览器自行重读
                   ▼
             查询 GET /data/{base}/{table}/{id}/history（游标 (occurred_at, id)）
```

### 1.2 触发器清单（07 §1.2，原文："这份清单具有规范效力"）

每张用户表 5 个（与表同一步 DDL 发出；PG 不允许跨事件触发器用 transition table，故一事件一个）：

| 角色 | 名称 | 时机 | 作用 |
|---|---|---|---|
| `system` | `tg_<table>__system` | `BEFORE INSERT OR UPDATE FOR EACH ROW` | 填 `_updated_at`/`_updated_by` |
| `capture_ins` | `tg_<table>__capture_ins` | `AFTER INSERT FOR EACH STATEMENT REFERENCING NEW TABLE AS new_rows` | 捕获新增 |
| `capture_upd` | `tg_<table>__capture_upd` | `AFTER UPDATE … REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows` | 捕获修改，按 `_id` 配对 |
| `capture_del` | `tg_<table>__capture_del` | `AFTER DELETE … REFERENCING OLD TABLE AS old_rows` | 捕获删除，整行 |
| `capture_trunc` | `tg_<table>__capture_trunc` | `BEFORE TRUNCATE FOR EACH STATEMENT` | 抛 `TRUNCATE_FORBIDDEN` |

每个多值关系字段再加 2 个（`uuid[]` 无法用外键表达）：`ml_<col>`（源表 `BEFORE … UPDATE OF "<col>" FOR EACH ROW` → `multi_link_check_v1()`）、`mlt_<table>_<col>`（目标表 `AFTER DELETE … REFERENCING OLD TABLE` → `multi_link_deleted_v1()`，从源行数组摘掉被删 id，此修改**也被捕获**且 `is_cascade` 为真）。

四条硬规则：名字走**物理名注册表** `_basedb.physical_name`（`object_kind='trigger'`），不拼字符串，避免 63 字节静默截断；对账**不按名字**而按 `pg_trigger.tgrelid`+`tgfoid`；一律 `ORIGIN`（`tgenabled='O'`），**绝不用 ALWAYS**（否则超管做 `pg_restore` 会重建一份"今天"的假历史）；参数**不可变**（`base_id`,`table_id`,`format_version`），所以**加删字段不重建触发器**，列→字段映射由 drain 每次重读 catalog 建立。

### 1.3 捕获函数 `_basedb_local.capture_v1()`（07 §1.3）

修改的写法（原文，仅调缩进）：

```sql
WITH pair AS (
  SELECT _n."_id" AS record_id, pg_catalog.to_jsonb(_o) AS before,
         pg_catalog.to_jsonb(_n) AS after
  FROM   "old_rows" _o JOIN "new_rows" _n ON _n."_id" = _o."_id"
)
INSERT INTO _basedb_local.revision_buffer
  (base_id, table_id, record_id, op, is_cascade, actor_kind, actor_user_id,
   actor_token_id, sql_identity, bulk_id, format_version, before, after)
SELECT $1, $2, p.record_id, 'update', pg_catalog.pg_trigger_depth() > 1,
       $3, $4, $5, $6, $7, $8, p.before, p.after
FROM   pair p WHERE p.before IS DISTINCT FROM p.after;
```

四个值得抄的点：① **缓冲存整行两幅快照** —— 同一笔写入既供 drain 算 delta，又供 webhook 一份完整 before/after，而写入路径**完全不读 catalog**；② **无变化不写**（`IS DISTINCT FROM` 过滤"重写同值"的 UPDATE；插入时 `before` 为 SQL NULL、删除时 `after` 为 SQL NULL）；③ **transition table 为空立刻返回**（`MERGE` 会对三个事件都触发语句级触发器，哪怕该分支没命中行）；④ **所有对 `old_rows`/`new_rows` 的引用走 `EXECUTE … USING`，无一静态 SQL** —— PL/pgSQL 按语句缓存计划，而 transition table 的行描述符是"规划时刻那张表"的，被所有表共用的函数第二次调用就会拿到按**别的表**行形状编好的计划。

函数自身固定环境（它也会在 `psql` 会话里跑）：

```sql
CREATE FUNCTION _basedb_local.capture_v1() RETURNS trigger
  LANGUAGE plpgsql SECURITY INVOKER
  SET search_path = pg_catalog, "TimeZone" = 'UTC',
  "DateStyle" = 'ISO, YMD', "IntervalStyle" = 'iso_8601', extra_float_digits = 0;
```

没有这几个 `SET`，同一个 `timestamptz` 从 UTC 会话与从 `Europe/Paris` 的 psql 写入会产生**两个不同的 JSON 字符串**，`IS DISTINCT FROM` 就报出一次没发生的变更。v1 实现有一处偏离：`capture_v1` 实际是 `SECURITY DEFINER`（07 "État de la mise en œuvre"）。

### 1.4 缓冲表（02-catalogue.md:2273-2296）

```sql
CREATE TABLE _basedb_local.revision_buffer (
  id          uuid PRIMARY KEY DEFAULT _basedb_local.uuid_generate_v7(),
  occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),   -- 用户写入时刻
  xact_id     xid8 NOT NULL DEFAULT pg_current_xact_id(),
  base_id uuid NOT NULL, table_id uuid NOT NULL, record_id uuid NOT NULL,
  op          text NOT NULL CHECK (op IN ('insert','update','delete')),
  is_cascade  boolean NOT NULL DEFAULT false,   -- pg_trigger_depth() > 1
  actor_kind text NOT NULL, actor_user_id uuid NULL, actor_token_id uuid NULL,
  sql_identity text NULL, bulk_id uuid NULL, format_version smallint NOT NULL,
  before jsonb NULL, after jsonb NULL, drained_at timestamptz NULL
);
CREATE INDEX ix_revision_buffer__pending ON _basedb_local.revision_buffer (id) WHERE drained_at IS NULL;
CREATE TABLE _basedb_local.change_event_buffer (LIKE _basedb_local.revision_buffer
  INCLUDING DEFAULTS INCLUDING CONSTRAINTS INCLUDING INDEXES);
```

**两个缓冲而非一个**（02-catalogue.md:2299）：一个是"每次写都产、24 个月月度历史"，另一个"只对订阅表产、7 天流"；分开能让后者保持很小、能被激进清理，且**停掉分发不动历史**。**缓冲放数据侧**是因为 `b_*` 下任何对象**不得读写 `_basedb`**（A9），否则将来把 catalog 物理拆库时所有触发器与函数都会碎（07 §1.1 第 1 条）。

### 1.5 drain 四步与幂等（07 §1.4）

① 读 ≤10 000 行 `WHERE drained_at IS NULL`（`ix_revision_buffer__pending`，`donnees` 池）；② 同一读事务里解析 display 值与链接 display；③ `catalogue` 池写五张目标表；④ 回写 `drained_at`，下轮删除。

**幂等是结构性的，这是两池方案能被接受的全部理由**：缓冲行 id 直接成为 revision 的 id，写入全为 `INSERT … ON CONFLICT (id, occurred_at) DO NOTHING`（明细为 `(revision_id, occurred_at, field_id)`）。崩在 ③④ 之间 → 重放无重复；崩在 ③ 中间 → 重放补齐；**不需要两阶段提交** —— 而 `max_prepared_transactions` 是实例级参数，属主角色设不了。

**代价写清楚而非让人撞上**：历史查询是**延迟**的，2 秒前提交的写未必已在 `record_revision`；迟于 1 分钟时页面显示"最后合并时间"，**它从不凭空造一行**。`DRAIN_LAGGING` 阈值 60 s（`history.drain_lag_max`），超 1 小时按最高级别告警（07 §14）。

### 1.6 写入成本（07 §1.6、§15）

单行 UPDATE（真实网格场景的绝大多数）**+0.3~0.8 ms**（裸执行 0.2–0.5 ms），验收线 p95 ≤ 1.5 ms。外键 CASCADE 删 5 000 父行 = **5 000 次 capture 调用**（引用动作是父表上的 `AFTER … FOR EACH ROW` 内部触发器，**每父行发一条语句**）。`COPY` 100 万行时 transition tuplestore 先物化 100 万行（`work_mem` 64 MB 溢到临时文件），**写不写历史都要付**。体量（20 列、行均 600 B）：缓冲行 ≈1 350 B（瞬时）、头 ≈300 B/行（4 个索引再 +200 B）、明细 ≈190 B（索引 +100 B）；**加权 ≈2.0 KB 持久化/次写**（无订阅），有订阅 3.4 KB，另加 2–4 倍 WAL。

---

## 2. 历史 vs 事件流 vs 审计日志：四张不同的表

### 2.1 对照

| | `record_revision` + `_field` | `record_deletion` | `change_event` | `audit_log` | `structure_revision` |
|---|---|---|---|---|---|
| 回答什么问题 | 谁把哪条记录的哪个字段从 X 改成 Y、何时 | 哪些行消失了（消费者续传） | 外部系统该收到什么 | 谁做了什么"操作" | 哪个 schema 对象被谁改成什么 |
| 粒度 | 头（1/记录/语句）+ 字段级 delta | 1 行/被删行 | **整行** before/after | 一次动作 1 行 + `payload jsonb` | 对象级 `before_row`/`after_row` |
| 触发范围 | 全部写入（含 psql） | 仅 delete | **仅被订阅的表** | 应用显式写 | catalog 表触发器 |
| 保留 | **24 个月**（A24） | 90 天 | **7 天** | 24 个月 | 60 个月 |
| 分区 / 游标 | 按月 `occurred_at`；`(id, occurred_at)` | 按月 `deleted_at`；`(table_id, deleted_at, record_id)` | 按月；`(id, occurred_at)` | 按月；`(id, occurred_at)` | 不分；`id` |

**webhook 不是从历史生成的**：07 §11.1 ——"同一次 `capture_v1()` 调用同时喂 `revision_buffer`，以及（当表被订阅时）`change_event_buffer`"，两者 drain 到不同目的地，各有保留期与用途。08 §10.1 也明说"本章从 drain 的输出开始"，投递行 `webhook_delivery` 只存 `event_id` 引用，**从不存 body**（发送时从 `change_event` 重算）。

### 2.2 头表 DDL（07 §3.1，节选）

```sql
CREATE TABLE _basedb.record_revision (
  id             uuid        NOT NULL,     -- 直接取自缓冲行 id（幂等的根）
  occurred_at    timestamptz NOT NULL,     -- 用户写入时刻，不是 drain 时刻
  drained_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
  xact_id        xid8        NOT NULL,
  base_id uuid NOT NULL, table_id uuid NOT NULL, record_id uuid NOT NULL,
  op             text NOT NULL CHECK (op IN ('insert','update','delete')),
  is_cascade     boolean NOT NULL DEFAULT false,
  bulk_id        uuid NULL,
  record_display text NULL,                -- 冻结的显示值（≤200 字符）
  actor_kind     text NOT NULL CHECK (actor_kind IN
                   ('user','token','mcp','system','form','sql_direct','unknown')),
  actor_user_id uuid NULL, actor_token_id uuid NULL,
  sql_identity text NULL, format_version smallint NOT NULL,
  PRIMARY KEY (id, occurred_at),
  CONSTRAINT ck_revision_user  CHECK (actor_kind <> 'user'  OR actor_user_id  IS NOT NULL),
  CONSTRAINT ck_revision_token CHECK (actor_kind <> 'token' OR actor_token_id IS NOT NULL)
) PARTITION BY RANGE (occurred_at);
CREATE INDEX idx_revision_record ON _basedb.record_revision (table_id, record_id, occurred_at DESC);
CREATE INDEX idx_revision_actor  ON _basedb.record_revision (actor_user_id, occurred_at DESC) WHERE actor_user_id IS NOT NULL;
CREATE INDEX idx_revision_base   ON _basedb.record_revision (base_id, occurred_at DESC);
CREATE INDEX idx_revision_xact   ON _basedb.record_revision (occurred_at, xact_id);
CREATE INDEX idx_revision_bulk   ON _basedb.record_revision (bulk_id) WHERE bulk_id IS NOT NULL;
```

两点：**事务标识是 `(occurred_at, xact_id)` 这一对，绝不是 `xact_id` 单列** —— 它是实例级计数器，恢复到新 cluster 会从零开始，相隔半年的两份 revision 可能撞号；**事务内顺序只是部分有序** —— UUIDv7 能排两条先后语句，但一条集合语句产出的 N 行共享同一毫秒，展示按 `(occurred_at DESC, id DESC)`、"不承诺更多"，**聚合单位是事务而非行**。`actor_kind` 七种比 `audit_log` 的四种多了 `form`/`sql_direct`/`unknown`：历史要能如实记录"没有身份"的写入。

明细表（07 §3.2）：`(revision_id, occurred_at, field_id)` 主键，`base_id` 与 `field_kind` 反范式（前者供按租户清理/计量，后者让字段被 purge 后这行仍可解释），`before_value`/`after_value` 为 `jsonb`，`CHECK` 只允许四种 JSON 标量（string / number / boolean / null），另有 `before_display`/`after_display`（链接与选项的"当时"显示值）。**明细对头没有外键**，是对"声明优于校验"原则的**明示让步**：追加写 + 同一 drain 事务写入 → 无不一致窗口；跨两张分区表的约束会绑死摘除顺序；校验成本加在每次合并上。代价在 §10.3 付：**强制"先删明细再删头"**，并检测孤儿（`HIST-5`）。

### 2.3 粒度：字段级 diff 还是整行快照？

**缓冲里整行，落地是 delta，唯独删除是整行**（07 §3.4 原表）：`insert` → 每个**非 null** 字段一行；`update` → 每个 `IS DISTINCT FROM` 为真的字段一行；`delete` → **每个字段一行，含 null 字段与已逻辑删除但列还在的字段**。原文理由："修改时存整行会把体量乘以表的宽度却什么也不多知道；删除时，这行历史是**仅存的副本**，必须完整，否则还原无从谈起。"于是"重建某记录某天的状态"要重放 delta 或从当前回退 —— 作者承认比快照贵并接受："需求是'谁改了什么'，不是时间旅行查询"。

**一次修改到底几行**（合 07 §1.3/§3.1/§3.4/§5.2/§6/§11.1）：

| 情形 | 头 | 明细 | 其他 |
|---|---|---|---|
| UPDATE 改 3 字段（未订阅） | 1 | 3 | — |
| 同上，表被订阅 | 1 | 3 | `change_event` +1（整行） |
| INSERT 12 个非空字段 | 1 | 12 | — |
| DELETE（20 字段） | 1 | 20 | `record_deletion` +1 |
| 批量 UPDATE 42 300 行（超阈值） | **42 300（update 永远逐行）** | 每行变更字段数 | `bulk_operation` +1 |
| 批量 INSERT 100 000 行（`detail_written='none'`） | **0** | **0** | `bulk_operation` +1（含 50 个 id 样本） |

即 **1 + N**；批量插入是唯一会退化成"0 行历史 + 1 行汇总"的情形。

### 2.4 大字段、附件、关联

**大字段**：不截断 —— A19 的逻辑被反过来用在历史上（"静默截断比没有更糟"，07 "Décisions"）。物理上 `before_value`/`after_value` 与两个缓冲的 `before`/`after` 全部 `SET COMPRESSION lz4`，理由"一个几百 KB 的'长文本'字段每次写入都要穿过缓冲"（07 §3.5）；没编 lz4 时退回 `pglz`，§15 体量 +20%。只有展示层才截断：`record_display` 超 200 字符截断并加续行符 —— "它是列表的标签，不是字段的副本"。

**附件**：字节**不在表里** —— `file`/`image` 字段是一列 `jsonb`，存 1–20 条 `{id,name,mime,size,…}` 清单，字节在 `stored_file` + 对象存储，读取时发 6–12 小时签名 URL（04 §3 bis）。所以历史**复制的是清单**，不是字节：文件被删或对象丢了，历史仍显示"当时挂着它"，点开 404 —— **历史能证明"曾经挂过"，不能证明"内容是什么"**。

⚠️ **一处章节间不一致（我的核对，非原文结论）**：明细的 `CHECK` 只允许四种 JSON 标量，而 04 §3 bis 的文件字段值是**数组**、§4 bis 的多值关系是 `uuid[]`；07 §3.3 仍写"v1 没有字段类型产生复合值"，并说明将来要 `ADD CONSTRAINT … NOT VALID` 再**分区级** `VALIDATE`。即 **07 与 04 的后期增补未对齐**，搬这套设计前必须先定"数组值在明细里怎么存"。

**关联**：值仍是 uuid（或 `uuid[]`），但额外冻结"当时的目标显示值" `before_display`/`after_display`。原文的论证很锋利：没有它，一行永远读作"Client : `0a3f…` → `9b21…`"；更糟的是**懒解析会显示目标的当前值，那是在说谎** —— "Client : ACME France"，而那天它叫 ACME SA（07 §4.2）。解析走**三阶兜底**，因为主路径恰在最需要它时不可用（目标被级联删掉时 drain 才来）：① 按主键 join 目标表读显示列；② 当前 drain 批次缓冲，再退到已合并的 `record_revision.record_display`；③ 显式标记"目标已删除"。**这些值永不刷新**："是过去的证物，不是缓存。改名不重写历史。"缺失时显示"显示值未保留"，不是空串。

### 2.5 能当事件流查吗？暴露了哪些 API

| 用途 | 接口 | 依据 |
|---|---|---|
| 单条记录历史 | `GET /data/{base}/{table}/{id}/history`，游标 `(occurred_at, id)` | 08 §7.7、07 §9.1 |
| 按人/按库/按字段/按事务/按批量 | 无独立路由，只有内部索引 + SQL 控制台 | 07 §9.1 |
| 消费者续传（删除） | `GET /data/{base}/{table}/deleted?since=&limit=` | 08 §6.5、07 §6 |
| 实时信号 | `GET /events`（SSE） | 16 §3.2 |
| 真正的"事件" | webhook `record.created/updated/deleted` + `/admin/.../deliveries` | 08 §10 |

① **没有"给我某张表自某时刻起的全部历史"这种路由**：作者把"消费者续传"**外包给两条专用路径** —— 修改用 `filter=_updated_at gt "…"`，删除用 `/deleted?since=`（08 §6.5、07 §11.5）。理由在 07 §6：删除日志的分页键是 `(deleted_at, record_id)`、保留 90 天、"要被每分钟轮询一次的消费者以恒定成本查询"，让这种查询穿过一张大 100 倍的日志是错的。

② **历史查询有强制下界**：`occurred_at >= $3` 必须给，且默认值**不是**保留期（否则计划里挂 24 个分区）；策略是逐月向下翻页，`since` 只**缩小**探索范围（07 §9.1 第 3 点）。

③ **分页可能"少给"**：若某条 revision 的所有变更字段对读者都不可见，**整条（含头）被丢弃** —— "返回一条空记录等于泄露'某个禁止字段变过、何时变的'"。于是 **API 约定：一页元素数可能小于 limit，判结束只看游标不看条数**（07 §9.2 第 3 条）。

**订阅机制** `_basedb_local.change_feed_state(table_id pk, is_active, full_payload, updated_at)`（07 §11.3）：由订阅模块在"改订阅"的同一事务里维护；捕获**每语句读一次索引**（几百行、常驻缓存）；**缺行或读不到 → 默认写**（"宁可多写一个事件，也不因过度谨慎丢一个"）；`full_payload=false` 时事件不带 `before/after`。为什么不直接查订阅表：那会是**从 `b_*` 读 `_basedb`**（A9 禁止），且每语句一次 catalog 读。

### 2.6 审计日志与结构历史（"三者怎么区分"）

`_basedb.audit_log`（02-catalogue.md:2189-2203）：`(id, occurred_at)` 主键、按月分区；`actor_kind IN ('user','token','mcp','system')`；`surface IN ('ui','rest','mcp','webhook','system')`；`action`、`object_kind`、`object_id`、`object_name`（**名字快照**）、`payload jsonb`、`request_id`、`ip`。它是**动作日志**，由**应用显式写**，不是触发器捕获。注意 `actor_kind` 只有四种 —— **没有 `sql_direct`、没有 `form`**：审计**不覆盖 psql 直写**，而历史覆盖；这正是两者不能合并的原因。

`_basedb.structure_revision`（07 §8.1）：对象级 `before_row`/`after_row` 整行 JSONB + `op`（`create/update/soft_delete/restore/purge/rename_physical/replace`）+ `migration_id`/`requested_by`/`approved_by`（MCP"提议 ↔ 人批准"）。*原文承认这是一次"决定修订"*：最初是"应用层单点捕获"，改成**在 catalog 表上挂触发器**，理由是"结构写入实际经过二十来处内核操作，其中一处忘了就是静默的洞；触发器不可能忘，而且会把 psql 手写归给 `sql_direct` 而不是忽略"。它是字段被 purge 后的**最后一道墓碑**：明细里的 `field_kind` + 这条 revision 里的完整 catalog 行，让历史仍可解释（07 §7.2）。

### 2.7 身份：会话变量（这一节我们几乎可照抄）

只有共享连接池、没有 per-user PG 角色，身份靠**自定义配置参数**在事务开始时置入（07 §2.1）：`basedb.actor_kind`（`user/token/mcp/system/form`）、`basedb.actor_id`、`basedb.token_id`、`basedb.bulk_id`、`basedb.rows_written`（捕获自累加）、`basedb.maintenance`。

五条要点：① **`SET LOCAL` 绝不 `SET`** —— 连接复用，会话级值会活过事务，把下一次写记到别人头上；② **`SET LOCAL` 不接受绑定参数**，用 `SELECT set_config('basedb.actor_id', $1, true)`，拼字符串就是最敏感路径上的注入；③ **事务块外 `is_local=true` 无效**，故任何写入都要显式 `BEGIN`（分区创建/摘除是两个明示例外）；④ **读要宽容**：`nullif(current_setting('basedb.actor_id', true), '')`，第二参数避免 `unrecognized configuration parameter`；⑤ 这些变量同时喂 `_created_by`/`_updated_by`，于是"系统列与历史不可能分叉，应用也没有办法忘掉"。

**无身份不拒绝写入**（07 §2.2）：记 `actor_kind='sql_direct'`，`sql_identity` 由 `session_user`/`application_name`/`pg_backend_pid()`/`inet_client_addr()` 拼成；Unix socket 时 `inet_client_addr()` 为 NULL，界面显示"本地连接"而非空地址；变量值不是合法 catalog 键时**也不报错**，记 `actor_kind='unknown'` 并留原始串 —— "一个格式错误的会话变量不该让用户的事务失败"。

**边界（务必带进我们的文档）**："会话变量**不是安全边界**。任何能用属主角色开会话的人都可以把自己声明成任何人、禁用某张表的触发器、或直接写缓冲。信任边界是对 PostgreSQL 属主账号的访问，别无其他。历史对**错误和遗忘**可靠，对**恶意管理员**不可靠。"（07 §2.3）

---

## 3. 自动化

### 3.1 模型（17 §1、A27）

一条自动化 = `(触发方式 + 表) + 可选条件 + 有序步骤数组`，属于某 base，**以"最后保存它的人"的权限执行、且每次执行重新判定**（17 §2.2、A27）。构造/修改/查看执行需 `manage_schema`（session 专属，不能用 integration token）。

### 3.2 触发器（17 §1.1，正文表格全文）

| `trigger_kind` | 何时 | 参数 |
|---|---|---|
| `record_created` | 表中新建一行 | 表 |
| `record_updated` | 行被修改 | 表；**监听字段**（空 = 任何变更） |
| `schedule` | 周期 | 每小时 / 每天 / 每周 + 时刻 + 时区 |
| `button` | 点按钮字段（17 §4） | 表 |
| `record_deleted` | 行被删除 | 表 |
| `record_matches` | 行（新建或修改后）**进入**一个筛选 | 表；条件（必填，它就是筛选） |
| `date_reached` | 某日期字段到达 | 表；日期/日期时间字段；偏移天数（−365…365）；date 型还需时刻+时区 |
| `webhook` | 外部服务调用该自动化的专属地址 | — |

六个语义细节：① 前四种（含 `record_matches`）"**在 drain 时诞生**"，故界面、API、MCP、公开表单、**psql 直写**都会触发；② **自动化自己写的行不触发任何自动化** —— "这就是让环路不可能的原因"；③ 删除的行"按它当时的样子"被引用：drain 把删除前整行镜像存进执行的 `payload`（只留属主可读字段），任何"改/删/生成 PDF/等触发行"的步骤**保存时**即被拒（`ligne_supprimee`），属主受行级规则时 `skipped/regle_de_lignes`；④ **"进入筛选"是集合成员变化** —— 满足且此前不在 → 触发并记入 `_basedb.automation_match`；仍满足 → 什么都不做；不再满足 → 移出（将来可再进）；**没触发的执行不落库也不计配额**，改表/改筛选清空列表（`业务说明书.md:283` 是同一语义，几乎可逐字搬）；⑤ `date_reached` 是**每分钟一次**的扫描器，只算"保存或重新启用之后到达的日期"，停机后**最多补 7 天**，`scanned_until` 记录扫到哪；⑥ 入站 webhook 用**秘密地址** `POST /api/v1/hooks/{secret}`，secret 用实例密钥封装（A25）按指纹查找，无账号也可调用，body ≤ 64 KiB，回 `202 {run}`，**地址未知与已停用返回同一个 404**。

### 3.3 步骤（17 §1.3，正文表格全文，16 种）

| `kind` | 效果 | 给后续步骤什么 |
|---|---|---|
| `update_record` | 改一行 | 重读后的该行 |
| `create_record` | 在 base 内某表建行 | 新行 |
| `find_record` | 找**第一条**满足筛选的行 | 该行（或没有） |
| `notify` | 站内通知（16 §2），`kind=automation` | — |
| `email` | 每收件人一封或一封给所有人，走实例 SMTP | — |
| `webhook` | HTTPS 请求（POST 默认 / PUT / PATCH / GET / DELETE） | 响应码 + 响应体 |
| `slack` | 发到 Slack 频道 | — |
| `ai` | 向 AI 供应商要一个答案 | 按其类型的答案 |
| `branch` | 条件：1–5 条路径，只走一条（17 §1.5） | — |
| `for_each` | 循环：对筛选到的每行执行子步骤（17 §1.8） | 循环内当前行；循环后行数 |
| `delete_record` | 删除（进回收站，带历史） | — |
| `aggregate` | 计数 + 最多 5 个度量（sum/avg/min/max） | 行数与各度量 |
| `run_automation` | 显式启动另一条自动化 | — |
| `document` | 生成该行 PDF（21） | 文件名 + PDF |
| `wait` | 等待时长，或等到某行某日期字段（17 §1.10） | — |
| `attempt` | 尝试：两路径，第一条有步骤失败则走第二条（17 §1.11） | 失败的 code 与出错步骤 |

步骤有**不可变标识** `e1/e2…`（分支 `c1/c2…`），`[a-z][a-z0-9_]{0,31}`，`trigger` 保留。引用：`{{字段}}`、`{{_id}}`、`{{_maintenant}}`、`{{e2.champ}}`、`{{e3.reponse.cle}}`、`{{e5.nombre}}`、`{{e6.somme.champ}}`、`{{e7.erreur}}`、`{{trigger.cle}}`。

**引用可见性在保存时静态检查**（17 §1.5 末）：一个步骤只能看见"通往它的**所有**路径上都已经过去的步骤"；分支某路径里找到/写入的东西**在汇合后不能再引用**（那条路径可能没走），违者 `REQUEST_INVALID/etape_inconnue`。

**硬边界**（17 §1.7）：总步骤 40；每条件 5 路径、嵌套 3 层；筛选/条件 4 000 字符；通知对象 20 人；webhook 响应读 64 KiB；AI 提示 8 000 字符；循环 200 行（默认 50）、**不可嵌套**；webhook 头 20×4 000 字符；**单次执行 2 分钟**（`DEADLINE_EXCEEDED`，等待不计入）；邮件 50 收件人/20 抄送/10 附件/共 15 MB；等待 365 天；webhook 重试 3 次（2、5、10 秒）；`run_automation` 串 3 层；入站 body 64 KiB。

### 3.4 队列在数据库里怎么实现（17 §2.1、02-catalogue.md:1546）

```sql
CREATE TABLE _basedb.automation_run (
  id uuid PRIMARY KEY DEFAULT …, automation_id uuid NOT NULL REFERENCES _basedb.automation(id) ON DELETE CASCADE,
  trigger_kind text NOT NULL, record_id uuid NULL,
  status text NOT NULL DEFAULT 'queued'
    CHECK (status IN ('queued','running','succeeded','failed','skipped')),
  reason text NULL, error_code text COLLATE "C" NULL,
  steps jsonb NOT NULL DEFAULT '[]'::jsonb,
  queued_at timestamptz NOT NULL DEFAULT clock_timestamp(),
  started_at timestamptz NULL, finished_at timestamptz NULL
);
CREATE INDEX idx_automation_run_queue ON _basedb.automation_run (queued_at) WHERE status = 'queued';
CREATE INDEX idx_automation_run_list  ON _basedb.automation_run (automation_id, queued_at DESC);
```

迁移 0020 追加：`waiting` 状态、`resume_at`、`state`、`payload`、`depth`、`hook_hash`/`hook_sealed`、`scanned_until`，另有 `automation_match`（02-catalogue.md:1567-1579）。

**入队点**：行触发在 **drain 的事务里**，时钟/日期在到期时，按钮/入站调用/`run_automation` 在请求里（后者记 `depth`）。**消费**：API 进程里的 worker（与 AI 字段计算同一 worker 模式，ch12 §1.5），`FOR UPDATE SKIP LOCKED` **批量取**。这满足 A4："数据库外没有任何基础设施：没有 Redis、没有外部缓存、没有消息代理。队列和锁都活在 PostgreSQL 里。"（00-decisions.md:53）

**多实例下的隐患（我的推断）**：`SKIP LOCKED` 只解决"同一瞬间"；跨尝试乱序要靠"目标行的 `NOT EXISTS` 守卫"（08 §10.6 为 webhook 投递写了这个论证："`SKIP LOCKED` 单独不够：它只跳过**此刻**被锁住的行，而一次待重试的投递在两次尝试之间并没有被锁"）。自动化没有 24 小时级退避，故未引入该守卫；文档也没给 `automation_run` 配租约/围栏令牌（10-arch.md:711 只给"周期性维护任务"配了 advisory lock + 租约行），所以**一条执行可能被两个 worker 各取一次**。

### 3.5 执行语义、幂等、重试

三步（17 §2.1）：① 属主是否仍有效、自动化是否仍启用 —— 否则 `skipped`；② 条件在**执行时**对**重读的行**判定（假/读不到 → `skipped`）；③ 按序执行，每步都**以属主权限、走与 API 相同路径**（掩码、约束、历史）。**每步重读行**，不接收副本 —— "它看到的是这一瞬间库里有什么"。**第一步失败就停**：`failed` + 错误码，"前面的步骤保持已做"。`steps` 记走过的每步（`step`/`kind`/`path`/`detail`/`ms`）；循环体内的步骤**只记一次**（带 `times`、累计耗时、最差结果）；**不复制读到和写入的值** —— "历史保管它们，连同它的权限"。

幂等：**没有通用"动作幂等键"**。真正的边界是：循环 `on_error: continue`；`attempt` 把失败分支变成一等公民；`webhook` 自带 0–3 次重试（网络错/`429`/`5xx`）；**失败不重跑**（"一个 flow 一口气跑完：没有等待，也**没有从失败处续跑**"）。`wait` 是例外：转 `waiting` 带 `resume_at` 与 `state`，恢复时**重校验属主与自动化、重读所有行** —— "算数的是恢复那一天的状态"。配额（17 §2.3）：**每条自动化每小时 100 次**，超出 `skipped/debit`；入站 webhook 每地址每分钟 60 次；定时器**每自动化最多一个待执行**，停机错过的到期**只补一次**。保留：执行记录 **30 天**（A24）。

### 3.6 环路怎么避免（本题最干脆的一处）

三闸，全是"少给能力"而非"多写检测"：① **自动化写的行不触发任何自动化**（17 §1.1、A27），实现靠 drain 侧 `actor_kind='automation'` 过滤（07 "État de la mise en œuvre"："drain 会把'某条 revision 是触发器'的自动化执行入队 —— 对自动化自己做的 revision 从不入队"）—— 副作用是"自动化链"这一正常需求也随之消失，想串就写成一个 flow；② **显式串联限深 3 层**（`run_automation`，`chaine_trop_longue`），**不能启动自己**（`automation_elle_meme`），并计入**目标**的配额；③ **流程是树不是自由图** —— 条件开路径后汇合、循环把自己的步骤当一条路径、**任何东西都不往回走**，加 2 分钟硬超时，慢 webhook 循环不会拖住整实例。

> 对照 `业务说明书.md:309`（"trace_id + 环检测 + 同一条自动化最多 N=3 次"）：basedb 的答案更彻底 —— **根本不存在"链"**，所以不需要 trace_id 也不需要检测。建议采用，前提是我们接受"跨自动化链"用"一个 flow"表达。

### 3.7 以谁的名义（17 §2.2）

写入用 `actor_kind='automation'`：`actor_user_id` = 属主，`actor_token_id` = 自动化本身。历史显示"自动化「Relance」(Marie Dupont)"。属主失去写权限 → 普通拒绝码（`ACTION_FORBIDDEN`/`FIELD_NOT_WRITABLE`），"换个人重新保存就修好了"。搜索与分支判定**也**以属主权限读："他看不见的行，找不到。"

---

## 4. 实时协同：NOTIFY + SSE

### 4.1 信号链（16 §3.1，原文图示）

```
écriture ──► capture (déclencheur) ──► NOTIFY basedb_drain ──► drain
                                                               │
                         NOTIFY basedb_live ◄──────────────────┘
                                │
      chaque instance d'API (connexion d'écoute) ──► flux SSE des navigateurs
```

① 捕获在**事务提交时**发 `NOTIFY basedb_drain`（每事务一次，PG 合并同名通知；**通知队列使用率过半就干脆不发**）；② 听到的实例立刻 drain，不等轮询周期（v1 每 2 秒）；③ drain 每搬完一张表的若干 revision 就发 `NOTIFY basedb_live`，评论/通知/在场走同一通道且在写它们的那个事务里发；④ 每个 API 实例在**自己的专用 LISTEN 连接**上听 `basedb_live`，再中继给它关心的已打开 SSE 流。端到端"一个 drain 的量级，约几百毫秒"；丢一个信号**不丢任何数据**，只推迟一次显示。

### 4.2 负载（16 §3.1 第 3 点、07 §11.4）

`basedb_live` 负载：**base、table、至多 100 个 record id、写入种类、作者**；超过 100 行**不再点名 id**，前端整页刷新（"一次写入风暴每表每批只产生一个信号，不是每行一个"）。在 NOTIFY 的 8 000 字节上限内很宽松。**关键约定：负载是"信号"，不是数据**（A26）。

### 4.3 前端怎么用（16 §3.2、11 §5）

`GET /api/v1/{tenant}/events?base=&table=&record=`，`text/event-stream`，与其它路由一样鉴权。事件：`ready`（流的会话标识）、`records`（base、table、id 列表 —— **仅当读者对该表无行级谓词** —— 与作者）、`comments`、`notifications`（未读数）、`presence`（谁在看这张表、各自打开哪行）、`pointer`（会话、人名、悬停单元格与格内相对位置，或空）、`ping`（每 20 秒）。

**浏览器收到信号后自己重读**（走普通路由）："权限在那里生效。流只决定**哪张表**，不携带任何值。"一个 actor 最多 10 条流（超出 `RATE_LIMIT_EXCEEDED`）；**服务端 30 分钟主动关闭**、浏览器重连；`ping` 兼作心跳与**令牌复验**（20 秒内被吊销即断）。前端："别人的写入不刷新就到达：**信号到达时重读当前页**，正在编辑的单元格绝不在光标下被替换。"

**在场**：`_basedb.presence`，**UNLOGGED** 表（"瞬时状态，事故恢复丢了也不心疼"），每 20 秒刷 `seen_at`，>60 秒视为离开。**指针**：**按单元格 + 格内相对坐标 0–1**，不传像素（别人窗口宽度/滚动/列宽不同也不错位）；`POST /presence/pointer` **不写任何行**，只发 `NOTIFY basedb_live (kind: pointer)`；客户端每秒最多 8 次、服务端 <40 ms 丢弃、**只转发给别人不回给自己**；对方读不到的列，指针到达时没有位置、不显示。

### 4.4 失败模式（07 §11.4、10-arch.md:181）

`NOTIFY` 队列是**实例级全局且有上限**：某个 `LISTEN` 会话不消费，队列会填满，**然后所有发 NOTIFY 的事务开始失败**。故 `pg_notification_queue_usage()` 进指标，**25% 告警、50% 停止发 NOTIFY（但绝不停止捕获）**。轮询让 drain 对"丢一个 NOTIFY"、重启、以及"LISTEN 不能穿过 transaction 模式连接池"免疫；LISTEN 连接**专用、不入池、永不持有事务**；外部连接池必须 session 模式。

---

## 5. 撤销（Ctrl+Z）

### 5.1 前端的栈（16 §4.1）

撤销**"这个人在这一个标签页里的上一次写"**：网格/面板/看板/日历/时间线改的值、建的一行、删的一行或多行、跨多单元格粘贴、一次导入。栈 **50 步**，活在标签页里。`Ctrl+Shift+Z`/`Ctrl+Y` 重做。每次数据写入都回 `X-Basedb-Transaction`（08 §7.5），前端压栈；撤销 = 把这个标识发回 `POST /api/v1/{tenant}/history/undo`，body `{"transaction": "…"}`。**按事务而非按记录**，因为一次粘贴、一次导入、一次级联删除都是"一个手势"（我们的 `业务说明书.md` 只写了回收站，这是个可加能力）。

### 5.2 服务端做什么（16 §4.2）

先 drain 历史，再找回**该事务中调用者是作者**、**24 小时内**（≤1 000 条）的 revision，然后在**一个事务里**：① **还原**该事务删除的每一行（走 07 §12.1）；② **回填**每一处修改 —— **包括级联产生的修改**（如被置空的链接）—— 但**仅当字段当前值仍是它给的那个值**，否则 `REVISION_SUPERSEDED` 且**什么都不写**；③ **删除**该事务创建的每一行 —— 若它仍是创建时的值。顺序有讲究："被还原的行可能是某个被回填链接的目标；被回填的链接也可能不再指向要删除的行。"权限：每步要求它所完成动作的权限（`create`/`update`/`delete`）**及要写的每个字段的写权限**。**撤销本身是一次普通写入**：以撤销者名义进历史、回自己的事务标识 —— **"重做"不过是"撤销那次撤销"**。找不到/太旧/非本人 → `404`。

### 5.3 不能撤销什么（16 §4.3）

别人的写或另一标签页的写（栈记的是"你刚做的动作"，不是历史；要撤别人的修改用记录的"历史"页签）；**结构变更**（建字段、删表，它有自己的历史与护栏）；**已被别人覆盖的写**（拒绝，界面直说"无法撤销：状态已被修改"）。

### 5.4 与"批量回滚"的区别（07 §12.3）

basedb 另有**运维级**能力：按 `(表, acteur, 时间窗)` 回滚某人在一段时间内的写，回填"该字段在这个窗口内**最早**那条 revision 的 `before_value`"，**逐字段 UPDATE，绝不整行写入**，窗口 ≤ 31 天、≤ 10 000 条记录，且**它自己也被完整历史记录**（`source='system'`、`detail_written='full'`）。原文强调这**不是 API 路由**，"任何 token 都不能触发它，尤其是它要修的那个 token"。撤销（16 §4）是它的**受限版**：限本人、限本事务、限 24 小时、限 1 000 条。

---

## 6. 哪些能搬、哪些不能（最重要的一节）

差异前提：basedb 是**真表**（`b_<tenant>_<table>` 物理表、字段 = 物理列、改字段要 DDL）；我们是 `record(id, table_id, data jsonb, position, version, …)` —— **一份 JSON 一行，key = field uid**，关联走 `link_value`，附件走 `attachment`，删除全是软删。

### 6.1 结论表

| 设计点 | 判定 | 一句话理由 |
|---|---|---|
| 触发器在写事务内捕获 → 本地缓冲 → drain | **改造后可搬** | "同事务"不可让步；触发器从"语句级 + transition table"降为"行级"反而更简单 |
| 缓冲存整行两幅快照、drain 才算 diff | **直接搬** | `jsonb` 天生就是整行；捕获路径不读元数据 |
| 头 + 明细两级表 | **直接搬** | 与"字段 uid"天然对齐，连"列名 → 字段"映射都省了 |
| 删除时写全字段（唯一副本） | **直接搬** | 软删 + 回收站需要它做"内容已不可恢复"的对照 |
| `actor_kind` + 会话变量 + `SET LOCAL`/`set_config` | **直接搬** | 与存储模型无关 |
| 两个缓冲 + `change_feed_state` 开关 | **直接搬** | 正好接我们的"outbox + worker" |
| 幂等 drain（`ON CONFLICT DO NOTHING`，行 id 即 revision id） | **直接搬** | 不需要 2PC |
| 逐字段 delta、`IS DISTINCT FROM` 跳过无变化 | **直接搬** | jsonb 比较同样可用 |
| `before_display`/`after_display` 冻结链接显示值 | **直接搬**（需我们版三阶兜底） | `link_value` 能 join，删除后要兜底 |
| 5 个触发器 + transition table | **不兼容（也不需要）** | 我们没有"一张用户表一堆物理列" |
| `pg_trigger_depth()>1` 判级联 | **不兼容** | 无 FK 级联；级联是应用层多行操作 |
| 触发器参数不可变 / 名字注册表 / 63 字节预算 | **不适用** | 无 per-table DDL，触发器只有一组 |
| 双 schema 分池 | **不需要**（可简化） | 我们不做 catalog / 数据物理分离 |
| 按月分区 + 分区级 `DETACH` 清理 | **直接搬** | 与存储模型无关，收益确实 |
| `HISTORY_IMMUTABLE` 不可变触发器 | **直接搬** | 追加写日志的标配 |
| `bulk_operation` + "声明的批量"决定记不记明细 | **改造后可搬（强烈建议）** | 导入 10 万行不该产 120 万明细 |
| `record_deletion` 独立日志（90 天） | **直接搬** | webhook 重放 / 续传必须有 |
| 自动化队列 = 表 + `SKIP LOCKED` | **直接搬** | 与"不用 Redis"一致 |
| 自动化"保存者权限、每次重判" | **直接搬** | 与 `业务说明书.md:313` 一致 |
| 自动化写的行不触发自动化（防环） | **直接搬**（取代 trace_id 环检测） | 更彻底、更便宜 |
| `record_matches` 成员表 | **直接搬** | 一张 upsert 表 |
| 失败不重跑（只 `attempt`/`on_error`/webhook 重试） | **需我们决策** | 与 `:310`"从失败步骤重试"冲突 |
| `wait` 步骤（`waiting`/`resume_at`/重读行） | **直接搬** | "三天后没确认就催"是刚需 |
| NOTIFY + SSE，只推信号 | **直接搬** | 我们本来就倾向 SSE |
| 在场 UNLOGGED + 单元格坐标指针 | **直接搬** | 便宜、效果直观 |
| Ctrl+Z 按事务撤销 + "值仍是它写的"校验 | **改造后可搬** | 需要 `X-Transaction` 类事务标识 |
| 审计日志独立一张（不覆盖 psql 直写） | **直接搬** | 与历史分工清晰 |
| "历史不可对质"的声明 | **直接搬（写进文档）** | 别把审计当合规证据 |

### 6.2 可以直接搬的（按"我们改哪里"排序）

1. **捕获 / 合并的切分**（07 §1.3 第 1 点 + §1.4）：捕获只写"整行 before/after + 谁 + 何时 + 哪个事务"，**不读元数据、不读 catalog、不判断字段语义**；worker 才做 diff、解析显示值、应用权限。`record.data` 就是整行，一个字段都不用改。**一处必须小心**：`data` 只放"存储字段"，公式/查找/汇总的物化缓存（`业务说明书.md:556`）**必须排除在历史之外**，否则每次重算都产一条假修改 —— basedb 靠"系统列不产生 field 行"（07 §3.2 末）达到同样效果。
2. **行级触发器取代语句级**：basedb 用 `FOR EACH STATEMENT` 是因为 `FOR EACH ROW` 在"一条 UPDATE 改 10 万行"时要调 10 万次 PL/pgSQL（07 §1.1）。我们的粒度是"一条记录一行 JSON"，行级触发器在 `record` 表上**每条记录只来一次**；批量导入本来要走 `bulk_id` 少记明细，所以**不需要** transition table，也不需要"静态 SQL 不得引用 old_rows/new_rows"那套 `EXECUTE` 技巧 —— 省掉 07 §1.3 里最反直觉的一条。
3. **两级表**：头 + 明细，明细 `field_id` 直接用 field uid。basedb 要 `field_kind` 反范式（字段 purge 后仍可解释），我们也要；**并且我们该额外存 `field_name` 快照**，省掉"每次展示 join 一个可能不存在的字段" —— basedb 选择不存名字（A5：名字只活在注册表），我们不必跟。
4. **`(occurred_at, xact_id)` 双列事务标识**：我们若用应用生成的 `X-Transaction: uuid`，就**避开 `xact_id` 跨 cluster 撞号** —— basedb 是被 PG 的 `xid8` 语义逼出来的，我们更干净。但**"事务内顺序只是部分有序"仍然成立**：按 `(occurred_at DESC, id DESC)` 展示并声明。
5. **`bulk_operation` 的"声明式"语义**（07 §5.1–§5.3）：核心洞见是**按语句评估阈值什么也保证不了** —— 一个每批 500 行的导入器永远在阈值下，却产出了本想避免的 120 万行明细，"系统行为会取决于客户端选的批次大小，而不是操作的性质"。所以阈值**按事务累计**（`basedb.rows_written`），并让"操作性质"（`bulk_id` 指向的声明行）决定记不记明细。这条与 `业务说明书.md:256`（1 万行转异步）和导入功能一定撞上，建议原样搬；并记住 **`insert` 超阈值可不记明细，`update`/`delete` 永远逐行** —— "新增不销毁任何信息"。
6. **两个缓冲 + 订阅开关**（07 §11.1、§11.3）：它把"webhook 从哪来"回答得最省 —— 不是"历史转事件"，而是**同一次捕获写两个去向**。`业务说明书.md:560` 已有 outbox，这条只是把它拆成"历史缓冲"和"事件缓冲"，代价是两张小表。"缺行默认写"也值得抄：**宁可多写一个事件，也不因过度谨慎丢一个**。
7. **`record_deletion` 独立日志**（07 §6）：分页键 `(table_id, deleted_at, record_id)` 就是续传接口的读取顺序，90 天与 webhook 重试窗口对齐，"每分钟轮询的消费者不必穿过一张大 100 倍的日志"。加上 `horizon` 语义（`/deleted?since=` 太老回 `409 RESUME_BEYOND_HORIZON` 而不是空页，08 §6.5）—— 这一条我们设计里没有，建议补。
8. **队列 = 一张表 + `FOR UPDATE SKIP LOCKED`**（17 §2.1、A4）：我们的 `automation_run`（`业务说明书.md:531`）已差不多；增量是 `idx (queued_at) WHERE status='queued'` 这个部分索引、`steps jsonb` 一条记录走完全程、`waiting/resume_at/state/payload/depth` 五个字段。
9. **防环 = "自动化写的行不再触发自动化"**（17 §1.1）：比 trace_id 环检测便宜一个数量级，且顺带解决"两条自动化互相改"这种 trace 最难抓的情况。实现只需写入时带 `actor_kind`，drain 入队时跳过 `actor_kind='automation'`。
10. **`record_matches` 成员表**（`automation_match`）：三态语义"满足且此前不在 → 触发 + 记入；仍满足 → 什么都不做；不满足 → 移出（将来可再触发）"，加上**"没触发的执行不落库、不计配额"**（否则执行列表被每次编辑填满）。
11. **`wait` 的可恢复执行**（17 §1.10）：`waiting` + `resume_at` + `state`（流程快照 + 按 **id** 持有的行 + 步骤返回值 + 轨迹），恢复时重校验属主与自动化、重读所有行；并**禁止在循环内、`attempt` 内等待**（`attente_dans_boucle`/`attente_dans_essai`）。`业务说明书.md:289`（到期前 3 天提醒）正需要它。
12. **NOTIFY + SSE，只推信号**（A26、16 §3）：不变式是"推值就得为每个在线读者按他的掩码投影每一次写入；重读更简单，且不可能泄露"。负载形状（base/table/≤100 id/op/actor）可直接抄。
13. **不可变日志 + 分区摘除清理**（07 §3.5、§10.3）：`fillfactor=100`；把 autovacuum 的**比例**阈值换成**绝对**阈值（"按表大小算的比例阈值在增长的分区上会无限推迟 freeze 与统计"）；摘除前**暂停 drain** 几十毫秒。
14. **"历史不可对质"的诚实声明**（07 §2.3）—— 一定写进我们的文档，否则会有人拿它当合规证据。

### 6.3 需要改造才能搬的

| 设计点 | 改法 |
|---|---|
| **触发器数量** | 从"每表 5 个 + 每多值字段 2 个"降到**全库 1 组**：`record` 表上 `AFTER INSERT OR UPDATE OR DELETE FOR EACH ROW`（行级不受 transition table 限制），区分 op 看 `TG_OP`；`TRUNCATE` 守卫可省。 |
| **`is_cascade`** | 我们**没有 FK 级联**。替代：软删的"级联"是我们自己发的多行更新 → 用同一 `bulk_id`/`trace_id` 标注；引用完整性动作（删目标行时摘掉 `link_value`）也在应用层 → 同一 trace。**结论：换成 `cause`/`root_record_id`，由应用声明**。风险：应用忘标就是谎报 —— basedb 用 `pg_trigger_depth()` 恰是为了不依赖应用。 |
| **列 → 字段映射** | 不需要（`data` 的 key 就是 field uid）。需要的是反向的"这个 key 在 catalog 里还存在吗、什么类型" —— 所以明细存 `field_kind` + `field_name` 快照。 |
| **`record_display`** | basedb 从 `display_field_id` 列取（要求它是物理列/生成列）。我们取 `data->>display_field_uid`，**还要处理"显示字段是多值/关联"**（那时 basedb 直接放弃，07 §4.3）。 |
| **链接显示值三阶兜底** | 第一阶 `SELECT data->>display FROM record WHERE id=… AND deleted_at IS NULL`；第二阶当前批次缓冲 + 已合并的 `record_display`；第三阶"目标已删除"。**注意软删**：目标 `deleted_at` 非空时就该落到第二/三阶，否则会显示"当前"值（说谎）。 |
| **文件 / 附件** | 存 `attachment` id 列表 + 名字快照，并在文档里说清"历史不能证明附件内容"。⚠️ 还要解决"数组值存不进标量 CHECK"（07 §3.3 vs 04 §3 bis 不一致）：建议**明细值统一存 `jsonb`、不加标量约束**，类型由 `field_kind` 解释。 |
| **两池双 schema** | 单库单池即可，但**保留 drain 幂等**（`ON CONFLICT DO NOTHING`）—— 即使单池，drain 仍会崩在"写完未标记"之间。 |
| **`xact_id`** | 换应用生成的 `transaction_id`（uuid），写接口生成、写在每条 revision 上、经 `X-Transaction` 回前端（Ctrl+Z 用）。**不要用 `xid8`**，不必背它的撞号。 |
| **撤销** | 同样撤"一个手势" = 一个 `transaction_id`，但**必须保留"值仍是它写的才回填"**（`REVISION_SUPERSEDED`），否则覆盖别人的写。 |
| **批量阈值 / 上限** | basedb：`bulk_threshold` 500 / 硬顶 100 000。我们量级小得多，但**导入功能一定会撞到**，建议原样照抄数值，别自己发明。 |

### 6.4 搬不过来的（依赖"真表"或与我们的取向冲突）

1. **`_basedb_local`/`b_*` 物理隔离、catalog 分离**（A9）：我们不做物理表映射（`业务说明书.md:640` 明说），所以"触发器不得跨 schema""drain 跨池""将来拆库一行不改"整套论证**对我们没有对象**。保留的只是原则：**写路径上不读元数据**（等价物：不要在捕获里查 `field` 表决定"这是不是字段"）。
2. **语句级 + transition table + `EXECUTE` 动态 SQL + 函数属性 `SET search_path`/`TimeZone`**（07 §1.3）：行级、单触发器用不到。但其中一个理由要保留 —— "被所有表共用的函数不能有依赖行形状的静态计划"；我们行形状固定，这条自然消失。
3. **`pg_trigger_depth()` 级联识别**（A14、07 §4.1）：前提是"引用动作由 PG 执行、每次一条语句"。我们没有 FK，级联在应用层 —— **要么显式声明，要么应用层算"删除闭包"并写进 `cause`**。这也是把 `业务说明书.md:284`（"删除后内容仍要能拿到"）做好的关键。
4. **"psql 直写也被捕获"这个核心承诺**（A10 的立论）：`data` 是 JSON，`UPDATE record SET data=…` 理论上**也会**被行触发器抓到，所以其实可保留。但要认清：若写入路径还要维护 `link_value`、`version`、物化缓存一致性，那么 psql 直写只会产出一份**看似完整实际碎了**的历史（链接表没跟着变）。**建议：明说不支持 SQL 直写数据，或只支持"经 `record` 表的直写"并声明后果。** 这是我认为最该在团队里讨论的分歧点。
5. **`structure_revision` 挂 catalog 触发器**（07 §8.1 的"决定修订"）：我们的元数据表也是物理表，**技术上可搬**；但 `业务说明书.md:241` 已有"操作日志"，且改结构一定走 API，**应用层单点写更简单**。basedb 改回触发器是因为"结构写入经过二十来处内核操作" —— 若我们也分散，就学它挂触发器。
6. **"自动化失败不重试"**（17 Risques）：与 `业务说明书.md:310`"从失败步骤重试"冲突。basedb 靠 `attempt`/`on_error`/webhook 重试消化。**建议**抄它的立场（简单、可预测、没有"半个 flow"的中间态），在 `steps` 里记足 `detail`/`error_code`/`ms`，**额外给"手动从某步重跑"**（在 `attempt` + 幂等步骤前提下安全）。注意 basedb 明确**不**在 `steps` 里存读到/写入的值，与 `业务说明书.md:533` 想要 `input/output(json)` 相左 —— 要重新权衡：那会让日志变成第二份数据（含被掩码字段）。
7. **`SELECT count(*)` 预检 + 强制切批**（07 §5.1）：前提是"内核发出的每条批量语句有界"。JSON 模型下 `count(*)` 更便宜（无 join），但**"拒绝在执行之后到达"这个论证不变** —— `AFTER` 触发器执行时 WAL 已写、死元组已造、行锁已拿，**此处的拒绝只保护历史体量，不保护表膨胀与回滚成本**。真正的护栏必须在**发语句之前**（API 先 `count` 再切批，加 `statement_timeout`/`lock_timeout`）。
8. **2PC 不可用、`session_replication_role` 不可用**（07 §1.4、§1.5）：这是 basedb 的运维前提（只有属主角色、无超管）。若我们有超管，很多限制可松（如 `--disable-triggers` 做恢复）；但**"用 `ALWAYS` 触发器会造出假历史"这条警告永远成立** —— 恢复流程里若触发器还活着，恢复进去的每一行都会变成"今天被某人写入"的历史（07 §12.2 步骤 7 的 `capture_gap`）。

### 6.5 如果只做三件事（建议排序）

1. **"捕获/合并分离" + 两级表 + 幂等 drain**（6.2 第 1、2、3、7 条）：这一步就把"谁在何时把哪个字段从 X 改成 Y"做出来了，**不需要任何 DDL、不改存储模型**；触点只有 1 个行触发器 + 1 张缓冲表 + 1 个 worker + 2 张查询表。
2. **把事件流从历史里拆出来**（6.2 第 6、7 条）：`change_event` 7 天 + `record_deletion` 90 天 + `change_feed_state` 开关。webhook 与自动化**共用**这条通道（`业务说明书.md:319` 已这么写），basedb 做成两个缓冲 + 一个开关，正好让"停掉分发不动历史"。
3. **自动化的队列语义**（6.2 第 8、9、10、11 条）：表队列 + `SKIP LOCKED` + `actor_kind='automation'` 防环 + `record_matches` 成员表 + `wait`。做完这四件，`业务说明书.md:279-289` 的九个触发器里 `record_created/updated/deleted/matches` 与"定时提醒"就全有了。

**顺序的理由**：basedb 三章其实是一条流水线 —— 捕获（ch07 §1）→ 事件（ch07 §11）→ 自动化入队（ch17 §2.1）→ 实时信号（ch16 §3）→ 撤销（ch16 §4）。拆开做任何一环都会被迫先补上游。**历史先行，其余免费。**

---

## 附录 A：章节速查

| 主题 | 位置 |
|---|---|
| 捕获为何在触发器里、为何语句级；5 个触发器清单；`capture_v1()` 的 SQL 与四条理由 | 07 §1.1–§1.3 |
| drain 四步与幂等论证；抓不到的三件事；真实成本 | 07 §1.4–§1.6 |
| 会话变量五条要点；"历史不可对质" | 07 §2.1、§2.3 |
| 头表/明细表 DDL；JSONB 为何可用；delta vs 快照；lz4 与 autovacuum 绝对阈值 | 07 §3.1–§3.5 |
| `is_cascade` 为何不能"比根行"；显示值三阶兜底、永不刷新 | 07 §4.1–§4.2 |
| 批量阈值按事务累计、按声明操作判定；体量公告公式 | 07 §5.1–§5.4 |
| 删除日志 DDL + horizon | 07 §6 |
| 结构历史的"决定修订" | 07 §8.1 |
| 历史查询四条性能要点；权限过滤"少给一页" | 07 §9.1–§9.2 |
| 分区创建 / 摘除 / 归档状态机 | 07 §10.1–§10.5 |
| 两个缓冲 + `change_feed_state`；NOTIFY 三 precaution；`basedb_live` 负载；续传两条路径 | 07 §11.1–§11.5 |
| 按人按时间窗回滚（运维能力，非 API）；`capture_gap` | 07 §12.3、§13.2 |
| v1 已实现范围与偏离 | 07 "État de la mise en œuvre" |
| 8 个触发器与语义细节；16 种步骤；引用与"分支后不可引用"；全部硬边界；队列与 worker；属主权限；配额与防环 | 17 §1.1–§2.3 |
| 信号链与"信号非数据"；SSE 事件表；在场与指针；Ctrl+Z 三步 | 16 §3.1–§4.3 |
| 自动化表 DDL；评论/通知/在场 DDL；缓冲与 `change_event`/`webhook_delivery` DDL；`audit_log` DDL | 02-catalogue.md:1514-1579、:1823-1870、:2273-2338、:2189-2203 |

## 附录 B：原文关键句（引法语，避免转述走样）

- "**Aucun déclencheur d'un schéma b_* n'écrit ni ne lit _basedb.**"（07 §1.1）
- "**La capture est dans la transaction de la donnée.** … Une capture applicative produirait un journal qui ment par omission, et un journal qui ment par omission est pire qu'une absence de journal, parce qu'on s'y fie."（07 §1.1）
- "Le tampon porte la ligne entière, avant et après."（07 §1.3）
- "Pour une suppression, la ligne d'historique est **la seule copie restante** : elle doit être complète, sinon la restauration est impossible."（07 §3.4）
- "ces valeurs ne sont jamais rafraîchies. Ce sont des témoins du passé, pas des caches."（07 §4.2）
- "Le comportement du système dépendrait alors de la taille de lot choisie par un client, pas de la nature de l'opération."（07 §5.3）
- "Un événement par ligne, ou un renvoi explicite vers la reprise : rien entre les deux."（07 §11.5）
- "L'historique est fiable *contre l'erreur et l'oubli*, pas *contre un administrateur malveillant*."（07 §2.3）
- "**Une écriture faite par une automatisation n'en déclenche aucune** : c'est ce qui rend les boucles impossibles."（17 §1.1）
- "Un flux s'exécute d'une traite : pas d'attente …, pas de reprise d'une exécution échouée là où elle s'est arrêtée."（17 Risques）
- "ce que pousse le serveur est un signal, jamais une donnée"（16 Rôle、A26）
- "**annuler est un acte, pas un effacement**"（16 Rôle）

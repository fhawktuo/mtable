# basedb 元数据目录与 DDL 引擎调研（`_basedb` / 字段→列 / 多步迁移 / 物理名生命周期）

> **调研对象**：开源项目 **basedb**（<https://github.com/eodia/basedb>，AGPL-3.0，Rust + PostgreSQL 16 + Next.js）。
> **证据来源**：本机无源码 checkout，全部内容取自仓库内架构文档原文（raw 抓取，2026-12-09）：
> - `docs/architecture/00-decisions-structurantes.md`（775 行，决策 A1–A25，下文记作 **00**）
> - `docs/architecture/01-conventions-nommage.md`（723 行，记作 **01**，全文读过）
> - `docs/architecture/02-catalogue.md`（2667 行，记作 **02**，读前 1400 行 + 定向检索：physical_state/physical_name/migration/invariants/risks/jsonb 清单/对账）
> - `docs/architecture/03-moteur-ddl-migrations.md`（903 行，记作 **03**，读前 770 行 + 决策与风险两节）
> - `docs/architecture/04-types-de-champs.md`（1488 行，记作 **04**，仅定向读投影相关小节，用于回答"字段→列"的映射）
>
> **证据强度提示**：这些是**设计文档**，不是已实现代码；文档里的 SQL 是规范而非实测输出。所有结论都标注了章节号，未标注的一律不写。文档语言为法语，本文引用时给出中译并保留原始标识符。

---

## 1. 一句话总结

basedb 把「多维表格里的一个字段」投影成 PostgreSQL 里**真实的一列**（01 §1 词汇表：`Champ` = 投影为一个 PostgreSQL **列**；一个字段一列，绝不落到 jsonb —— 04 §1.1），并用一个 schema 为 `_basedb` 的**元数据目录**加上一个**只允许它发 DDL 的迁移引擎**，维持「目录描述的世界」与「`pg_catalog` 里的世界」一致；所有物理名在唯一注册表 `_basedb.physical_name` 里**一次性分配、永不重算、永不重用**（01 §Rôle、A5），因此它是一个"**把 schema 演进当成一等公民**"的多维表格内核，而不是"把记录塞进一行 JSON"的那种。

一句话的代价版本：**它用 DDL 换查询能力**——换来真列、真类型、真外键、真索引，付出的是每次结构变更都要过一遍多步迁移状态机、一段属性号预算、以及一套永不下线的名字账本。

---

## 2. 元数据目录的核心表清单

### 2.1 规模与分层

`_basedb` 是**数据表 + 目录表同库不同 schema** 的布局：宿主库只有一个（`CREATE DATABASE` 从不发出），用户数据在 `b_<tenantId>_<base>` 里，目录在 `_basedb` 里，另有 `_basedb_local` 放**与数据同址**的共享函数与捕获缓冲（A9；02 §"Le schéma colocalisé _basedb_local"）。

| 项 | 数量 | 依据 |
|---|---|---|
| `_basedb` 里的表 | **75** | 02 全文 `CREATE TABLE _basedb.` 计数 |
| `_basedb_local` 里的表 | **2**（`revision_buffer`、`change_event_buffer`） | 02 同名计数 |
| 便利视图 | 1（`_basedb.v_physical_name_qualified`） | 02 §"Vue de confort" |
| 目录自身的迁移表 | `catalog_migration`（version / checksum / app_release） | 02 §"Versionnement du catalogue lui-même" |

目录不是缓存、不是镜像：**它是原件**。"文档、OpenAPI、MCP 工具、schema 编辑器都读目录，从不读 `information_schema` 或 `pg_catalog`；反过来，库里不存在没有目录行的对象"（02 §"Rôle et principes de conception"）。

### 2.2 底座：物理状态与名字注册表

| 表 | 一句话职责 | 关键列 / 约束 |
|---|---|---|
| `physical_state` | **闭集**的物理状态词表，被所有 `*_state` 列引用 | `code` PK；`is_enforced`（是否已约束写入）、`is_terminal`（非终态超过 24h 即判为漂移）、`description`；9 个取值见 §4.4 |
| `physical_name` | **唯一**的物理名持有者，5 状态 | `scope_kind`(instance/schema/table)、`scope_id`、`name` `COLLATE "C"`、`object_kind`(9 类)、`state`(5 值)、`slug_version`、`previous_name_id`、`allocated_by` |
| `lock_class` | 咨询锁**类别**注册表（整数键，不用 `hashtext()`） | `key` PK(1..5)、`code`、`scope_kind`、`holding`(transaction/session) |
| `lock_key_seq`（序列） | 为 `base`/`db_schema`/`table_def` 的 `lock_key` 发号，保证 `(类,键)` 全局唯一 | `START 2`（1 保留给 instance 作用域） |

`physical_name` 的 DDL 关键约束（02 §"Le registre"）：

    CREATE TABLE _basedb.physical_name (
      id           uuid PRIMARY KEY DEFAULT _basedb_local.uuid_generate_v7(),
      scope_kind   text NOT NULL CHECK (scope_kind IN ('instance','schema','table')),
      scope_id     uuid NOT NULL,
      name         text COLLATE "C" NOT NULL,
      object_kind  text NOT NULL CHECK (object_kind IN
                     ('schema','table','sql_view','field','system_field',
                      'index','constraint','sequence','trigger')),
      state        text NOT NULL DEFAULT 'active'
                     CHECK (state IN ('active','relegated','retired','alias','purged')),
      slug_version integer NOT NULL,
      previous_name_id uuid NULL REFERENCES _basedb.physical_name(id) ON DELETE RESTRICT,
      ...
      CONSTRAINT ck_name_alphabet CHECK (name ~ '^_?[a-z][a-z0-9_]{0,62}$'),
      CONSTRAINT ck_name_length   CHECK (octet_length(name) <= 63),
      CONSTRAINT uq_name_id_scope UNIQUE (id, scope_id)   -- 复合 FK 的目标
    );
    -- 唯一权威，且是"非部分"索引：任何状态都不释放名字
    CREATE UNIQUE INDEX uq_physical_name ON _basedb.physical_name (scope_id, name);

三个设计点值得记：

1. **没有 `object_id` 列**——引用方向是"目录 → 注册表"，不是双向。一条没人引用的注册行，要么是系统列（`system_field`），要么是已退役的名字，要么是漂移（02 §"Le registre"）。
2. **作用域是"schema"而不是"base"**：表/索引/约束/序列按 schema 唯一，字段/触发器按 table 唯一，schema 名按 instance 唯一。理由是**兼容性别名**：一个别名 schema 里的 SQL 视图要能原样复用当前 schema 里表的**同名**名字，作用域若为 base 这件事根本做不出来（01 §6.2；02 决策表）。
3. **端口用复合外键防串用**：每个对象表都用 `(name_id, <作用域>) → physical_name(id, scope_id)`，把"名字是在别的作用域分配的"变成结构性错误（I12）。

### 2.3 身份 / 权限（只列与本主题相关者）

| 表 | 职责 | 关键列 |
|---|---|---|
| `tenant` | 最高层隔离单位，`ref` 就是 `tenantId` | `ref ~ '^t[2-9a-km-np-z]{6}$'`（7 字符，字母表 32 个，2³⁰ 空间）；`authz_version` 单调计数器，是**唯一**的权限缓存失效键 |
| `app_user` | 用户（永不物理删除） | `is_instance_admin`、`locale`、`timezone`；`UNIQUE (id, tenant_id)` 供复合 FK |
| `role` / `role_member` / `permission` / `field_permission` | 角色、成员、按作用域授的权、字段级权限 | `permission` 用**带类型的真外键**指向作用域对象（拒绝多态指针） |
| `session` / `auth_identity` / `confirmation_challenge` | 会话（存 token 的 SHA-256）、身份（argon2id）、二次确认 | `uq_identity_one_password_per_user`（部分索引） |

### 2.4 结构域：base / table / field 怎么表达

| 对象 | 目录行 | 物理投影 | 名字存放 |
|---|---|---|---|
| **项目 project** | `project`（tenant 下） | **无** | 无物理名（纯逻辑对象只存 `label`/`label_key`） |
| **Base** | `base` + `db_schema(role='current')` | `CREATE SCHEMA b_<tenantId>_<base>` | `db_schema.name_id`（instance 作用域，存**装配后**的名字） |
| **环境（prod/recette/dev）** | 每个环境是**一整行 `base`**，共享 `lineage_id` | 各自的 schema、表、行 | 各自 `db_schema` |
| **Table** | `table_def` | schema 里一张真表 | `table_def.name_id`（schema 作用域） |
| **Field** | `field` + 1 个 1:1 卫星表 | 表里**一列**（或 formula 的生成列） | `field.name_id`（table 作用域） |
| **View（UI 视图）** | `view_def`（`spec jsonb`：筛选/排序/列宽） | **无物理存在** | 只有 `name`（逻辑名），**不占**注册表 |
| **SQL 视图（仅别名）** | `sql_view_alias` | 别名 schema 里的 `CREATE VIEW` | `sql_view_alias.name_id` |
| **Relation / Link** | `field_link_config`（`kind` = `link`/`multi_link`） | 源表一列 `uuid`（+ 真 FK）或 `uuid[]`（+ 2 个触发器） | 沿用**字段自己的** `name_id`（列名即外键列，无第二名） |
| **Application** | `application` + `application_table` | 无 | 逻辑名 |

几个容易忽略但很关键的细节：

- **base 不是 database**。定义原文（01 §1）：Base "从不是 `CREATE DATABASE` 意义上的 PostgreSQL 库：实例里只有一个库，叫宿主库"。这让"跨库"成为一个不存在的问题，也让"单库多租户 + schema 级隔离"成立。
- **一张表恰好属于一个 schema**，而 schema 唯一性由 `uq_schema_current`（`WHERE role='current' AND dropped_at IS NULL`）保证"一个 base 恰好一个当前 schema，另有 0..N 个别名 schema"。
- **table_def 有 4 个 display_* 列**（`display_field_id/kind/is_live/can_be_display`）+ 一条**延迟**的复合外键 `fk_display_field`（`NO ACTION DEFERRABLE INITIALLY DEFERRED`）。四元组一次保证四件事：字段存在、属于这张表、是活的、其类型可显示——且因为延迟到 `COMMIT`，一个事务里可以按任意顺序写表、字段、指定（02 §"Colonne d'affichage"）。
- **field 有 5 条 `UNIQUE (id, …)` 冗余索引**，全部只为当复合外键的目标。文档自己承认：这五条约束与主键冗余，"它们的存在只是为了充当复合外键的目标。代价是一张写少读多的表上的五个索引——正是这一点让我们能不用一行代码就守住一半的不变量表。"（02 §Champs）

### 2.5 约束与索引：`table_constraint` 一对多 `table_constraint_member`

| 表 | 职责 | 关键列 |
|---|---|---|
| `table_constraint` | 一条约束一行（PK/FK/UNIQUE/CHECK 四类） | `kind`、`rule`（check 的闭集后缀）、`origin`(system/user)、`state`→`physical_state`、`validate_attempts`、`next_attempt_at`、`nulls_not_distinct` |
| `table_constraint_member` | 约束由哪些列组成（复合约束必需） | `position`；`table_id` 共享强制同表 |
| `table_index` | 一条索引一行（btree/gin；表达式/谓词种类） | `method`、`expression_kind`(fold/trigram)、`predicate_kind`(not_null/true/false)、`build_attempts`、`state` |
| `table_index_member` | 索引列与方向 | `direction` |

两条不对称的规则，是这块的精髓：

- **唯一性虽有 `kind='unique'` 的约束行，却没有对应的 `table_index` 行**——因为它是用 `CREATE UNIQUE INDEX CONCURRENTLY` 建的，索引由 PostgreSQL 自动按约束名生成（02 §"Contraintes et index"）。理由在 03 §7.2："索引能并发建，约束不能"。
- **`field` 上刻意没有 `is_unique` / `unique_state`**：唯一性可能跨列，状态不能挂在字段上；API 再把"单列唯一"渲染成用户熟悉的布尔值（02 §"États physiques"）。

### 2.6 迁移与日志

| 表 | 职责 | 关键列 |
|---|---|---|
| `migration` | **用户结构变更的唯一记录**（意图 + SQL + 租约 + 诊断） | `status`(8 值)、`sequence`(可空)、`up_sql/down_sql`(`jsonb` **数组**)、`checksum`、`catalog_diff`、`executor_id/lease_until/attempts/step`、`pg_sqlstate/pg_message/failed_statement_n/error_sample` |
| `catalog_migration` | **目录自身**的版本（`NNNN_nom.sql` 文件 + 封印） | `version`、`checksum`、`app_release` |
| `audit_log` / `security_log` | 审计（含对账报告，actor=system）/ 安全 | 分区表 |
| `error_code` / `retention_policy` | 错误码注册表、保留期注册表（值不在正文里"凭记忆"复述） | `code` PK |
| `change_event` / `webhook_delivery` / `idempotency_key` | 变更事件、webhook 投递（只存引用不存正文）、幂等键 | — |

`migration` 上有三条**用约束表达的业务规则**，这部分设计很值得抄：

    -- 序号只在进入执行后才存在
    CONSTRAINT ck_migration_sequence CHECK (
      (sequence IS NOT NULL) = (status IN ('applying','applied','failed','interrupted')))
    -- MCP 提的迁移，没有人类批准就到不了 applied
    CONSTRAINT ck_migration_mcp_approved CHECK (
      origin <> 'mcp' OR status IN ('proposed','superseded','expired')
      OR (approved_at IS NOT NULL AND approved_by IS NOT NULL))
    -- 一个 base 上只能有一个正在应用
    CREATE UNIQUE INDEX uq_migration_running ON _basedb.migration (base_id) WHERE status = 'applying';

### 2.7 谁读目录，谁写目录

- **写**：只有迁移引擎（pool `ddl`，一步 = 一连接 = 一事务）和目录自身迁移（启动时，session 级锁 `(1,1)`）。
- **读**：API / MCP / UI / OpenAPI 生成器全部读目录，从不读 `pg_catalog`（02 §"Rôle et principes"）。
- **对账**：一个 `REPEATABLE READ, READ ONLY` 的扫描器把目录与 `pg_catalog` 逐属性比对，产出带类名前缀的漂移报告（`CAT-`/`NOM-`/`DDL-`/`TYPE-`/`CYCLE-`/`HIST-`，02 §"Nomenclature des classes de dérive"）。它**只报告，不修复**（I-DDL-8）。

---

## 3. 字段 → 物理列的映射规则

### 3.1 基本合同：一个字段 = 一列，没有第二种物理存在

04 §1.1 的原话是"一个字段恰好投影为它所在表的一列。没有任何类型产生附属列、溢出表或镜像列"。展示值（link 的 display）、选项标签、数字格式**全部是目录数据**，不是用户表里的列。理由也很直白：反范式化展示值需要每个目标表配一个同步触发器，且制造第二份真相。

一个字段在库里能产生的对象是**有限且规范化的一张表**（04 §1.2，这张表同时是删除时"要撤销什么"和"对账时查什么"的依据）：

| 物理对象 | 目录行 | 何时出现 |
|---|---|---|
| 列 | `field`，名字由 `field.name_id` | 永远 |
| `NOT NULL` | `field.required_state` | `is_required` |
| `COMMENT ON COLUMN` | `field.description`，缺省用 `field.label` | 永远 |
| `ck_…__not_empty` | `table_constraint.rule='not_empty'` | text / long_text / select |
| `ck_…__length` | `rule='length'` | text / long_text |
| `ck_…__range` | `rule='range'` | number / date / datetime |
| `ck_…__enum` | `rule='enum'`，被 `field_select_config.enum_constraint_id` 指向 | select / multi_select |
| `ck_…__format` | `rule='format'` | 富文本 long_text |
| `ck_…__not_null` | `rule='not_null'`，**临时脚手架** | 转成必填的那三步里 |
| `ck_…__files` / `ck_…__url` / `ck_…__email` | `rule` 同名 | file,image / url / email |
| `fk_…` | `kind='foreign_key'`，被 `field_link_config.fk_constraint_id` 指向 | link |
| `uq_…` | `kind='unique'` + member 行 | 请求唯一性时 |
| `ix_…`（btree） | `table_index`，`method='btree'` | `is_sortable`，或 link（强制） |
| `ix_…_2`（GIN trigram） | `method='gin'`，`expression_kind='trigram'` | 文本字段 `is_searchable` |
| 布尔部分索引 | `predicate_kind='true'/'false'` | `field_boolean_config.indexed_side <> 'none'` |

`<regle>` 后缀是**闭集 8 个值**：`enum, range, not_empty, format, length, not_null, files, url`，"除此之外不存在别的"（04 §1.2）。这个闭集很重要——它让"物理对象清单"是可枚举的，从而让对账、恢复、删除都可穷举。

### 3.2 类型映射表（04 §9 "Récapitulatif normatif"，以该表为准）

| 字段 kind | PostgreSQL 类型 | 生成的约束 | 索引 |
|---|---|---|---|
| `short_text` | `text` | `ck__not_empty`、`ck__length` | 无；`is_sortable` 时 btree `("c" COLLATE "und-x-icu", "_id")`（限 max_length ≤ 500）；`is_searchable` 时 GIN trigram |
| `long_text` | `text` | `ck__not_empty`、`ck__length`（1 MiB，按字节）、富文本加 `ck__format` | 无；GIN trigram（可选）。**不可排序、不可唯一** |
| `number` | `numeric(p,s)` | `ck__range`（含有限性，及 min/max） | btree `("c","_id")` |
| `boolean` | `boolean` | — | 无；部分索引 `("_id") WHERE "c"` |
| `date` | `date`（**不是 timestamptz**） | `ck__range`（拒绝 ±infinity） | btree |
| `datetime` | `timestamptz` | `ck__range` | btree |
| `select` | `text` | `ck__not_empty`、`ck__enum`（`IN (…)`） | 无 / btree |
| `multi_select` | `text[]` | `ck__enum`（`cardinality>0 AND array_ndims=1 AND <@ ARRAY[…]::text[]`） | GIN（按需） |
| `file`/`image` | `jsonb`（文件清单） | `ck__files`（1–20 条） | 无 |
| `url` | `text` | `ck__url`（http(s)/mailto，≤2048） | 无 / btree |
| `email` | `text` | `ck__email`（x@y.z，≤254） | 无 |
| `link` | `uuid` | `fk_…`（`restrict`→`NO ACTION`；`set_null`；`cascade` 需授权） | **强制** `ix_…` 于 `("c","_id")`，若唯一则被 `uq_…` 取代 |
| `multi_link` | `uuid[]` | 无 FK；2 个共享触发器 | **强制** GIN |
| `autonumber` | `bigint GENERATED BY DEFAULT AS IDENTITY` | —（不声明 `NOT NULL`，identity 已保证） | 无 |
| `user` | `uuid` | —（写入时由内核校验，**无 FK**：不跨 `_basedb` 边界） | 无 |
| `formula` | 结果类型，`GENERATED … STORED` | 结果类型的约束 | 按 `is_sortable` |
| `button` | **无列** | — | — |

几条"为什么这么选"的规则，比表本身更有用：

1. **`text` 而永不 `varchar(n)`**：两者性能相同，但缩小 `n` 要整表重写，而 `CHECK` 长度约束可以瞬时删掉重加（04 §2.1）。"长度是业务规则，不是存储属性。"
2. **`numeric` 而永不 `double precision`**："`0.1 + 0.2 <> 0.3` 在金额上不可接受"（04 §2.3）。precision/scale 属于类型本身，所以在 `\d` 和 OpenAPI 里都看得见。
3. **`date` 而永不 `timestamptz`**：到期日存成时刻会随时区变天；"有没有小时"只由 `field.kind` 承载，不用第二个布尔（04 §2.5）。
4. **空串在库里不存在**：所有文本/选择列强制 `ck__not_empty CHECK ("c" <> '')`，**连可选字段也加**——否则直接 SQL 写入会插入 `''`，让 `is_null` 漏行、排序错位（04 §1.3）。
5. **有限性由 `ck__range` 承担**：`NaN`/±infinity 能通过直连 SQL 进来，会破坏排序、聚合和 JSON（04 §1.7）。
6. **公式是"生成列 STORED"**，但含"今天/现在"或引用读取时计算的字段时退化为读时计算（`is_stored=false`）——因为生成列不允许依赖时区/tzdata（04 §7.1）。
7. **JSON 里的数字一律序列化成字符串**（`{"montant":"1234.50"}`）：`JSON.parse` 会静默毁掉 >2⁵³ 或 >15 位有效数字的值（04 §2.3）。
8. **多选/多值关系不用连接表**：`text[]` / `uuid[]` 一列搞定，理由是"一个字段一列"、按行历史、以及"改一个值只写一张表"；代价是完整性必须由**两个共享触发器**在 PG 内模拟（`FOR KEY SHARE` 锁目标行、`23503`/`23514`）——保证"即使直连 SQL 也成立"（A14，04 §4bis.1）。

### 3.3 "类型不可变"是整个结构的地基

02 §"Champs" 开门见山："**字段的类型是不可变的。** 换类型 = 新建字段、拷贝、删旧字段——一次显式的迁移，由 `field.superseded_by_field_id` 留痕。这条不可变性正是 `kind` 可以反范式化进卫星表和 `table_def` 的原因。"

由此派生的三个具体约束：

- 卫星表主键 = 指向 `field` 的外键，且用复合 FK `(field_id, kind) → field(id, kind)`；因为 `kind` 不可变，这条 FK 就把"给文本字段挂一个 number 配置"变成**结构性不可能**。
- 所以 02 明确拒绝 `field.config jsonb`："更短，但会让唯一要紧的事变得不可能——link 字段的目标是一枚**真**外键指向 `table_def`"（02 §"Configuration par type"）。
- 所以 `uq_field_name` 让"原地改类型"也变成**结构上不可能**：两行目录不能持有同一个名字（03 §8 第 1 点）。


### 3.4 命名规则：从「Échéance」到 `echeance`

这块属于 01，规则是**规范性的**（01 §"Rôle de ce chapitre"：所有写进 PostgreSQL 的名字，都由本章的规则产生，"且只由它们"）。要点：

**两个字母表**

| 字母表 | 正则 | 用途 |
|---|---|---|
| A（分配名） | `^[a-z][a-z0-9_]{0,62}$` 且 `octet_length <= 63` | 一切由 slug 化、手输技术名、派生名装配出来的名字 |
| B（可发出名） | `^_?[a-z][a-z0-9_]{0,62}$` 且 `octet_length <= 63` | 引擎写进 SQL 的一切标识符，**A ⊂ B** |

B 多出的那个前导 `_` 是**闭集保留**：`_basedb`、`_basedb_local`、`_id`、`_created_at`、`_updated_at`、`_created_by`、`_updated_by`。文档特意解释了为什么两个字母表用**同一个** `{0,62}` 量词而不是给 B 用 `{0,61}`：否则 63 字节、无前导下划线的名字（例如 `b_<tenantId>_<53字节slug>` 恰好 63）满足 A 却不满足 B，引擎就发不出自己刚分配的名字（01 §2.3）。

**slug 化 10 步（顺序不可换）**

1. **NFKD** 兼容分解（一次解决变音、连字 `ﬁ`、全角、上下标、`½`、土耳其 `İ`）
2. **纯删除** Mn/Me/Cc/Cf 类 + 变体选择符 U+FE00–FE0F（不是替换成 `_`——否则产生"看不见的分隔符"，这是最坏结果，因为读不出来）
3. **小写化**，用完整 Unicode 映射表，**root locale（"und"）**，绝不用系统/用户 locale（土耳其/阿塞拜疆/立陶宛三种语言下结果会不同，而这是要写进 DDL、要重放、要跨环境比较的值）
4. **第二次删除** Mn/Me/Cf——不冗余：步骤 3 会**产生**组合符（U+0130 → `i`+U+0307），不滤掉就会在步骤 6 变成 `_`
5. **音译表**（闭集：`ß→ss`、`æ→ae`、`œ→oe`、`ø→o`、`þ→th`、`ł→l`、`đ/ð→d`、`ħ→h`、`ŋ→ng`、`ə→e`、`ƀ→b`、`ĸ→k`、`ı→i`）
6. **过滤**：`[a-z0-9]` 之外一律变 `_`（空格、标点、货币符号、emoji、**一切非拉丁文字**）
7. **折叠**连续 `_`，去掉首尾 `_`
8. **空 slug？** → 兜底
9. **首字符是数字？** → 加 `n_` 前缀
10. **硬截断**到 MAX 字节，再去掉可能出现的尾部 `_`

所以中文/日文/俄文标签在第 6 步全军覆没，走第 8 步兜底。例：`Résumé` → `resume`；`Straße` → `strasse`；`2024 ventes` → `n_2024_ventes`；`½ journée` → `n_1_2_journee`；`Клиенты` → `table_k3f9x2`（01 §12）。

**四类"坑"，文档都踩过并写下来了**

| 坑 | 处理 | 依据 |
|---|---|---|
| PostgreSQL 静默截断到 63 字节，只发一条 `NOTICE`，驱动默认忽略；两个不同名字的前 63 字节相同就变成同名 | **引擎拒绝超过 63 字节的名字**，绝不让 PG 去截 | 01 §3.4 |
| 保留字/保留前缀是**两族**，处理方式不同：保留字 → 后缀循环；前缀（`pg_`/`zz_`/`_`）→ `x_` 转义 | 后缀修不好前缀；`zz_archive` → `x_zz_archive`，且 `x_` 本身**不是**保留前缀（否则转义会锁死自己） | 01 §4 |
| 保留字必须筛到 `catcode IN ('R','T','C')`——C 类是类型/函数名（`time`/`interval`/`row`/`between`…），PG 允许当列名，但 `SELECT time FROM t` 是个坑 | 只作用于**新名字分配**；旧名字不受影响（引擎永远加引号） | 01 §4 |
| 后缀从 `_2` 起（1 号就是裸候选）：`Select` → `select_2`，世上没有 `select_1` | 故意统一所有"不可用"原因，而不是写三条特例 | 01 §6.1 |

**预算表**（A6，全部按字节，因为 `NAMEDATALEN` 按字节）

| 对象 | MAX | 来历 |
|---|---|---|
| base slug | 53 | 63 − `b_<7位tenantId>_` 的 10 字节 |
| 表名 | 48 | 留 15 字节给派生名 |
| 字段名 | 48 | 同上 |
| 派生名 | 63 | PG 硬限，按组件再分配 |

15 字节预留保证的是"**单变量组件**的派生名不缩水"：`pk_<table>` = 3+48 = 51 ✔，`<target>_id` = 48+3 = 51 ✔。保证不了的是双组件以上：`fk_<table>__<col>` 最坏 3+48+2+51 = **104 字节**，`ck_…` 最坏 **113 字节**。这些走 **§9.6 的按组件预算再分配**（整数除法、短组件让出余量、余数按顺序分配、无哈希后缀），文档还给了完整算例：48 字节表名 + 15 字节列名 → `fk_liste_des_contrats_de_prevoyance_collective__client_livre_id`（正好 63）。

**为什么不用哈希后缀缩短**：文档明确拒绝了"截到 56 字节 + SHA-256 取 6 位"的方案，理由是"恰好在该被认出来的地方产出一个不透明后缀"，且引入了第二套冲突解决机制（01 §9.6 备选方案）。

**名字的"五种状态"**

| 状态 | 物理对象是否还带着这个名字 | 含义 |
|---|---|---|
| `active` | 是 | 在役 |
| `relegated` | 是 | 逻辑删除后的 `zz_supprime_…` 名 |
| `retired` | 否 | 已从 PG 释放，**永不重用**（改物理名后，或对象被 relégation 后） |
| `alias` | 是 | 旧名被一个兼容性别名对象接手 |
| `purged` | 否 | 载体已被 purge 销毁 |

允许的迁移**只有**这 6 条（01 §6.3）：

    (allocation) ──► active
    active     ──► retired     (改物理名，或对象被 relégation)
    active     ──► purged      (派生对象随父一起 purge)
    retired    ──► alias       (建兼容性别名)
    alias      ──► retired     (删别名)
    relegated  ──► purged      (对 relégation 对象执行真正的 DROP)

`retired → alias` 是"已登记的名字永不再被物理对象携带"这条规则的**唯一例外**，且被严格限定：只对 schema 名和表名、只在建别名时、且接手的不是原来那个对象（01 §6.3）。

**名字的预算与去重**（01 §9.2）：一列**最多一个生成的索引**；"系统索引"和"用户请求的索引"用**同一个模式**（因为它们是同一个对象）。用户给一个已被系统索引的列再要索引 → 目录记下请求、**不 emit 任何 DDL、不分配名字**；反过来，若已有索引以该列为**首列**，系统索引也不建。没有这条规则，第一个在 link 列上建索引的用户就会拿到 `ix_factures__clients_id_2`——两个一模一样的索引，写入成本翻倍，`\d` 里还分不出来（01 §9.2）。

**唯一性靠约束，不靠 SELECT**：`UNIQUE (scope_id, name)`。"先 SELECT 再 INSERT 是 check-then-act，READ COMMITTED 下两个并发事务都会看到名字空着"。而且文档很清醒地指出：如果不建这条注册表约束，冲突要到 DDL 阶段才暴露，而两个同名 `CREATE TABLE` 的失败信息是**卡在系统索引 `pg_class_relname_nsp_index` 上的 23505**，不是你以为的 `42P07 relation "clients" already exists`（01 §6.4）。分配本身用**按作用域的事务级咨询锁**串行化，锁键是**存在目录里的整数**（`db_schema.lock_key` / `table_def.lock_key` / instance 保留 1），而不是 `hashtext()`（A8：`hashtext` 不公开、变过算法、跨库会撞）。


---

## 4. 改字段 / 删字段 / 加关联：具体发什么 DDL，多步迁移怎么保证不锁表

### 4.1 执行模型的骨架

引擎是 **唯一** 被授权对 `b_*` 发 `CREATE/ALTER/DROP` 的组件（03 §"Rôle du moteur"）。API/UI/MCP 提交的是**结构意图（typed intention）**，不是 SQL；引擎把它变成**计划（plan）**，逐**步（step）**执行，每步顺手把目录写对。

**一步 = 一个连接 = 一个事务**（02 原则 5、03 A11）。为什么不能整段一个事务，文档给了三条硬理由，都成立：

1. `CREATE INDEX CONCURRENTLY` 不能在事务块里跑（`25001`）；
2. 一个事务里 `NOT VALID` + `VALIDATE` 等于白做——PG 不到 `COMMIT` 不释放任何表锁，遍历会在 `ACCESS EXCLUSIVE` 下跑完；
3. 大表上任何操作都会变成"整段不可用"。

那"DDL 与目录同事务"这句要求怎么办？答案是**降级到每一步**（I-DDL-2：任何一步结束时目录与物理结构描述同一个世界），再加上 `definition_state = 'pending'`：计划进行中创建的 base/table/field 对缓存、API、UI、文档、MCP **全部不可见**，直到最后一步翻成 `active`。这就是文档说的"**从消费者视角的原子性**"（03 §2.1）：

> 一个被中断的计划，绝不会留下一个"半可用"的字段；它留下一个**对谁都不存在**的字段，只对迁移管理界面存在。

**十步流程**（03 §2.1：步骤 1–6 不碰任何东西，第 7 步只读，第 8 步起才写）：接收意图（带幂等键）→ 授权（拒绝返回"不存在"，不泄露对象存在性）→ 检查 `structure_state`/`MIGRATION_IN_PROGRESS`（快速失败，第 8 步在租约下会再查一次，"这里是为了快，那里是为了决策"）→ 语义校验 → **解析全部名字**（含派生名）→ 计划（拓扑排序、切步、验 I-DDL-5/I-DDL-6、产 `up_sql`/`down_sql`/`catalog_diff`）→ **只读数据预检**（孤儿、NULL、重复、不可转换值；失败则**一个 DDL 都不发**）→ 开日志 + **拿租约** + 分配 `sequence` → 逐步执行 → 收尾（翻 `definition_state`、`catalog_version+1`、`NOTIFY basedb_catalog`、审计）。

### 4.2 三种操作的真实 DDL

#### (a) 加关联字段（`link`）：4 步

```sql
-- 步骤 1（pose，ACCESS EXCLUSIVE 极短）
ALTER TABLE "b_t4z56fq_crm"."factures" ADD COLUMN "clients_id" uuid NULL;
COMMENT ON COLUMN "b_t4z56fq_crm"."factures"."clients_id" IS 'Lien vers Clients (affichage : Raison sociale)';
ALTER TABLE "b_t4z56fq_crm"."factures"
  ADD CONSTRAINT "fk_factures__clients_id"
  FOREIGN KEY ("clients_id") REFERENCES "b_t4z56fq_crm"."clients" ("_id")
  ON DELETE NO ACTION ON UPDATE NO ACTION NOT VALID;

-- 步骤 2（concurrente，不在事务里，独立连接）
CREATE INDEX CONCURRENTLY "ix_factures__clients_id"
  ON "b_t4z56fq_crm"."factures" ("clients_id", "_id");

-- 步骤 3（scan，SHARE UPDATE EXCLUSIVE，可恢复、幂等）
ALTER TABLE "b_t4z56fq_crm"."factures" VALIDATE CONSTRAINT "fk_factures__clients_id";
```

四个关键点：

- **`NOT VALID` 立刻约束新写入**。"从这次 `COMMIT` 起，再也不会有孤儿进来，只是历史行未被证明"（03 §9.4）。这一点经常被误解成"NOT VALID = 不生效"。
- **索引必须建在约束之前**，否则删目标行时会撞上一个无索引窗口（03 §9.6）。
- **索引是 `("c","_id")` 两列**而不是单列：第二列服务"反向链接按 `_id` 倒序翻页"，两个方向都不用额外排序（04 §4.1）。
- **`ADD FOREIGN KEY` 的锁比想象中重**：`NOT VALID` 版本在**源表和目标表上**都取 `SHARE ROW EXCLUSIVE`——所以"给 `factures` 加个指向 `clients` 的链接"会**阻塞 `clients` 的写入**（哪怕只有几毫秒）。这正是"直接上验证版本"只用于小表的原因（03 §9.5）。

**大小表判据（写进安全的阈值）**：

    reltuples >= 0 AND reltuples < 100000 AND pg_relation_size(<source>) < 128 Mo

`reltuples >= 0` 不是洁癖：**从 PG14 起，从未被分析过的关系 `reltuples = -1`**，而 `-1 < 100000` 恒真——一张刚批量导入 1000 万行、还没等 autovacuum 的表会被判成"小表"，然后两张表被冻住十分钟（03 §9.4）。

#### (b) 改字段类型：不 `ALTER COLUMN … TYPE`，而是"新列 + 抄数据 + 删旧列"，4–6 步

文档的态度极其明确（03 §8）："**绝不发出任何整表重写。**"因为 `ALTER COLUMN … TYPE` 在整个执行期间持 `ACCESS EXCLUSIVE`、重建**全部**索引、重新校验引用它的约束，还要求新旧两版并存到 `COMMIT`。

实际顺序（04 §8 的六步，与 03 §8 一致）：

1. **先查依赖**：被指定为 display 字段 → `DISPLAY_FIELD_IN_USE`；有活跃公式依赖 → `FIELD_USED_BY_FORMULA`；有别名视图投射 → 走别名规则；查属性号预算。
2. **预检不可转换的值**，给 50 行样本，让用户选"取消"或"置 NULL"。失败码 `CONVERSION_VALUES_INCOMPATIBLE`。
3. **建新列**（新的物理名！），`definition_state='pending'`。
4. **分批 `UPDATE` 抄写**，每批一个事务（`ROW EXCLUSIVE`，30 s/批），表达式**必须是全函数**：

```sql
UPDATE "b_t4z56fq_crm"."factures"
   SET "echeance_2" = CASE
         WHEN "echeance" ~ '^\d{4}-\d{2}-\d{2}$'
          AND pg_input_is_valid("echeance", 'date') THEN "echeance"::date
         ELSE NULL END;
```

5. 按目标类型的模式补约束和索引（pose + concurrent 步），然后把旧字段**逻辑删除**。
6. 把旧标签给新字段、写 `superseded_by_field_id`、翻 `active`、`ANALYZE`。

两个非直觉的细节：

- **裸 `::date` 会炸**：遇到第一个非法值就整条 `UPDATE` 回滚。所以先用正则卡 ISO 形状，再上 `pg_input_is_valid`——后者正是他们把 PG 版本地板定在 16 的主要理由（03 §1.1、04 §8）。而**形状过滤不能省**：`pg_input_is_valid('01/02/2026','date')` 返回 **true**，因为 `DateStyle` 会把它解释掉。
- **转换会改变暴露的列名**，且用户会被提前告知。"`echeance` 变成 `echeance_2`"——这是"名字永不重用"的必然代价，文档直说是"被接受的代价"（04 §8 第 6 点）。

补充：**`number → number`（改精度/标度）也算转换**，走同一条路（04 §2.3）；唯一例外是 `datetime` 的时区模式变化和 `formula → 简单类型`，这两者只写目录/发 `DROP EXPRESSION`，不抄数据、也不换名（04 §8 结尾）。

#### (c) 删字段：逻辑删除 = 先拆干净，再改名

"逻辑删除"**不是**打一个 `deleted_at` 就完事，它在物理层是一次**降级（relégation）**：

- 先按 04 §1.2 的清单把该字段产生的对象**逐个撤销**——约束删掉、（唯一/搜索）索引用 **concurrent 步** `DROP INDEX CONCURRENTLY`（这一步塞不进事务，所以单独成步）、`NOT NULL` 去掉；
- 然后 `ALTER TABLE … RENAME COLUMN "remise" TO "zz_supprime_20260918_remise"`（`ACCESS EXCLUSIVE` 极短）；
- 名字注册表里原名字 `active → retired`，**新建一条 `relegated`** 记录指向 `zz_supprime_…`，`previous_name_id` 串起来（01 §6.3、02 §"Registre"）。

这里有一条**不变量**（03 §7.2）：**`zz_supprime_` 列上绝不残留任何可能拒绝写入的约束**。由漂移类 `DDL-DEL` 专门检查（03 §11.2）。

删除 link 字段时有一条专门的规则（A17、03 §9.8）：**FK 约束当步就摘掉**，不是留到 purge。理由很实在——留着一个"界面上处处看不见"的字段继续拒绝另一张表的删行，用户没有任何解释可得。恢复这个字段时则要求**完整重跑预检 + 全量校验**（期间目标表可能被删过行，孤儿是可能的），这是"在已有数据上重建 FK"的唯一真实场景。

**删表 / 删 base** 则更直接：`ALTER TABLE … RENAME TO "zz_supprime_…"` / `ALTER SCHEMA … RENAME TO "b_<t>_zz_supprime_<date>_<slug>"`，一步，瞬时（03 §7.1）。但前提是**没有任何活跃 link 指向它**——由 `ck_link_target_live` 在目录层拒绝（见 §6）。

### 4.3 多步迁移是怎么"不锁表、不出错"的

**第一原则，一条不等式**（I-DDL-5，03 §2.5）：

> **一个事务里，绝不同时出现"取 `ACCESS EXCLUSIVE` 的语句"和"全表遍历的语句"。**

PG 直到 `COMMIT` 才放开任何表锁，两件事放一起，把"非阻塞形式"的好处全部抵消。三条推论，计划器**在发 SQL 之前机械校验**（违反即 `PLAN_LOCK_CONFLICT`）：

- `ADD CONSTRAINT … CHECK … NOT VALID` 拿的是 **`ACCESS EXCLUSIVE`**（"降级只对 `ADD FOREIGN KEY` 有效"），所以后面的 `VALIDATE` 绝不能同事务；
- `DROP CONSTRAINT` 一条 FK 会在**源表和目标表**上都取 `ACCESS EXCLUSIVE`，紧跟一个 `VALIDATE` 就把目标表（通常是全库最热的 `clients`）冻住整个遍历过程；
- 同一条 `ALTER TABLE` 里把高锁子命令和低锁子命令合在一起，会**把整体抬到高锁**——所以 `ADD COLUMN` 和 `ADD CONSTRAINT … FK … NOT VALID` **永不合并**。

反过来，**同锁级、无遍历的子命令应当合并**：建 10 个字段、或一次加 3 个字段，只取一次锁而不是三次（03 §2.5 末）。

**五类步骤，各自的事务与锁**（03 §2.2）

| 类 | 事务 | 典型锁 | `statement_timeout` | 恢复方式 |
|---|---|---|---|---|
| 校验（反连接/计数/估算） | `READ ONLY`，`donnees` 池 | 无 | 30 s | 可重放，无副作用 |
| 落位（`ADD COLUMN`/`RENAME`/`DROP CONSTRAINT`/`ADD FK NOT VALID`/`SET NOT NULL`/`COMMENT ON`） | 自己的事务，`ddl` 池 | `ACCESS EXCLUSIVE` 极短，FK 为 `SHARE ROW EXCLUSIVE` 极短 | 5 s | 在 `pg_catalog` 查存在性后重放 |
| 遍历（`VALIDATE CONSTRAINT`） | 自己的事务，`ddl` 池 | `SHARE UPDATE EXCLUSIVE` | 300 s | 幂等（对已 valid 的再 VALIDATE 无效果） |
| 并发（`CREATE/DROP INDEX CONCURRENTLY`） | **无事务**，专用连接 | `SHARE UPDATE EXCLUSIVE` | 按体量派生，上限 2 h | 按既定顺序重试 |
| 抄写（分批 `UPDATE`） | 每批一事务 | `ROW EXCLUSIVE` | 30 s/批 | 表达式是全函数、确定性的，重放安全 |

**三档计时器**，全部用 `SET LOCAL`（03 §5.2）：

| 参数 | 落位/遍历 | 并发 | 抄写 | 理由 |
|---|---|---|---|---|
| `lock_timeout` | **3 s** | 3 s | 3 s | 一个等锁的 `ALTER TABLE` 会**堵住后面所有请求，连 `SELECT` 一起**（PG 按队列顺序服务）。宁可 100 次 `LOCK_UNAVAILABLE` |
| `statement_timeout` | 5 s / 300 s | 派生，≤2 h | 30 s/批 | 落位超 5 s 就是事故；遍历天然长；批次太长说明批次太大 |
| `idle_in_transaction_session_timeout` | 10 s | — | 10 s | 两步语句之间没有合法的长停顿 |

文档特意点出两个"以为覆盖了其实没覆盖"的缝隙：**`lock_timeout` 限的是等待，不是持有**（拿到 `ACCESS EXCLUSIVE` 后一直持到 `COMMIT`，只能靠"切成短步"来限持有）；**`CREATE INDEX CONCURRENTLY` 和 `VALIDATE` 等的是并发事务结束，这不在 `lock_timeout` 管辖内**——一个 `donnees` 池上挂了一小时的闲置事务，就能把它们拖到 `statement_timeout`。所以真正保护迁移的是**数据池**那边的 `idle_in_transaction_session_timeout`，不是 DDL 池的（03 §5.2 结尾）。

**先看谁在干活**（03 §5.3）：并发步和"大表落位"之前，查 `pg_stat_activity` 中 `xact_start` 超过 5 分钟的会话；有则**推迟**这一步（`STEP_DEFERRED`，`build_attempts/validate_attempts` 自增，`next_attempt_at` 指数退避 1 min → 5 → 15 → 60，封顶 6 h，5 次失败后停并告警），而不是启动一个要跑几小时、还挡住 autovacuum 的构建。

**为什么并发步的 `statement_timeout` 要按体量派生、并封顶 2 h**（03 §13.2）：长 `VALIDATE`/`CREATE INDEX CONCURRENTLY` 持有的 `SHARE UPDATE EXCLUSIVE` **会阻止该表的 autovacuum**；在写多的表上，4 小时的上限会把"建索引"变成"持续膨胀"。这个封顶正是为了避免经典死循环：超时被杀 → 索引 invalid → 重建 → 再被杀。

### 4.4 状态机（两层：物理对象状态 + 迁移状态）

**第一层：物理对象状态**，闭集 9 值，所有 `*_state` 列共用（02 §"États physiques"）

| code | is_enforced | is_terminal | 含义 |
|---|---|---|---|
| `absent` | f | t | 无物理对象（初态/终态） |
| `pending` | f | f | 步骤已计划，DDL 尚未发出 |
| `building` | f | f | `CREATE INDEX CONCURRENTLY` 进行中 |
| `not_valid` | **t** | f | 已 `ADD CONSTRAINT … NOT VALID`，历史行未验证 |
| `validating` | t | f | `VALIDATE CONSTRAINT` 进行中 |
| `active` | t | t | 存在且有效 |
| `invalid` | f | f | 残留待清理（`indisvalid=false`、废弃脚手架） |
| `dropping` | t | f | 计划 DROP，对象还在 |
| `dropped` | f | t | 已移除，行保留供对账 |

`is_terminal=false` 且**超过 24 小时**，就是漂移 `CAT-STATE`（02 §"Réconciliation"）。文档对这条的评价值得原样引用：

> 这一类是同类系统最常缺的：一个"在目录里被命名"的偏差持续一分钟可以接受，持续一周不行。没有它，一个库可以带着未证明的约束和缺失的 FK 索引运行几个月，发现它的时机是一次变成二次方的删除，而不是一次告警。

各业务列与状态的对应：`field.required_state`、`table_constraint.state`（unique/check/fk 共用）、`table_index.state`、`base.structure_state`（`open`/`frozen`）、`definition_state`（`pending`/`active`）。

**第二层：迁移状态**，闭集 8 值（02 §"Migrations de structures utilisateur"，A12）

    proposed → approved → applying → applied
             ↘ superseded      ↘ failed / interrupted
    proposed → expired (24 h)

- `sequence` **只在进入 `applying` 时分配**（`coalesce(max(sequence),0)+1`，在拿租约的那个事务里、`structure_step` 锁下），所以"序号 = 真实应用顺序"；`failed` **吃掉**自己的序号，制造一个审计可见的洞，而不是重编号（03 §4.4）。
- **租约（lease）在 `migration` 行上，不在 `base` 上**：`base.current_migration_id` 只是指针，`executor_id/lease_until/attempts/step` 在迁移行。文档特意解释了为什么不靠"锁在不在"推断状态：

> "锁空闲"不能证明事务已死（它可能还没取锁）；"锁被持有"不能证明有人在干活（网络割断能让一个 backend 活两个小时）。两个推理都是错的，裁决权在租约行。

- **重入**：`SELECT … FOR UPDATE` + 检查 `lease_until < now()` + `pg_try_advisory_xact_lock(3, base.lock_key)`（拿不到说明有步骤在跑，本轮跳过）+ 按"看到的 `executor_id`"条件更新并 `attempts+1`。任何后续写入都带同一条件，所以"刚醒过来的执行者"不会被覆盖（03 §2.3）。
- `interrupted` **保留租约**：只要 base 上挂着未完成的计划，就不接受任何新结构操作——这是 `sequence` 有序性的来源。

### 4.5 出错时写什么

日志**有意在事务之外**（一条被 abort 的事务里写自己的失败会拿到 `25P02`），所以在 `ROLLBACK` 之后用健康连接写（03 §4.8）：`status`（`failed` 或 `interrupted`）、`error_code`、原始 `pg_sqlstate/pg_message/pg_detail/pg_hint/pg_constraint_name`、**`failed_statement_n` + `failed_statement`**（"没有这两列，二十条语句的 `up_sql` 根本没法诊断"）、`step`/`duration_ms`/`pg_backend_pid`，以及 `error_sample`——最多 50 行、**只包含导致拒绝的那一列**、30 天后擦除。

最后这条是隐私设计：样本必须过与普通读取**相同的字段权限过滤器**，否则 `_basedb` 会变成绕过权限检查的平行读通道（02 §"Migrations"）。

### 4.6 可重放性（rejouabilité）与 `up_sql` 的形状

`up_sql` **不是文本块，是有序语句数组**（A12），每条带 `n/step/class/transactional`：

```json
[
  {"n":1,"step":3,"class":"pose","transactional":true,
   "sql":"ALTER TABLE \"b_t4z56fq_crm\".\"factures\" ADD COLUMN \"clients_id\" uuid NULL"},
  {"n":2,"step":4,"class":"concurrent","transactional":false,
   "sql":"CREATE INDEX CONCURRENTLY \"ix_factures__clients_id\" ON \"b_t4z56fq_crm\".\"factures\" (\"clients_id\")"}
]
```

不带这个形状，"可重放"就是无法验证的承诺：重放者会很自然地把所有语句包进一个事务，然后在第一条 `CREATE INDEX CONCURRENTLY` 上撞 `25001`；而如果干脆不写并发语句，重建出来的库既没索引也没验证过的约束（03 §4.2）。

可重放性的定义是一条可以拿来当测试的性质：

> 按 `sequence` 顺序重放某 base 所有 `applied` 迁移的 `up_sql`，在一个已应用目录迁移、且该 base 的 schema 尚不存在的宿主库上，**精确重建出当前的物理结构**。（03 §4.6）

它直接推出两条运维规则：`migration` 行**永不清理**（包含 `expired` 的 MCP 提案，03 §13.5）；以及**被释放的名字永不重用**——否则历史迁移会指向同名不同物（01 §6.3）。

配套的两个机制：`checksum` = SHA-256(canonical(`catalog_diff`) + canonical(`up_sql`))，应用前校验，不符即 `MIGRATION_TAMPERED`（**事故，不是"确认后继续"**）；审批时若 `base.catalog_version` 变了，就**从 `catalog_diff` 重新生成计划并与存的 `up_sql` 比对**，相同则照常应用，不同则 `MIGRATION_STALE` 重新走审批（03 §12.2）。这就是"意图与 SQL 都存"的用处：**意图用于审批，SQL 用于执行与重放**（03 §4.1）。

**确定性**是这套东西成立的前提（03 §3.2）：同拓扑层级内按对象性质（schema→table→column→CHECK→index→constraint→trigger→comment）、再按物理名字节序排序；SQL 不依赖任何外部状态（`up_sql` 里 `zz_supprime_` 的日期是**分配之后**才落进 SQL 的）；同意图 + 同目录状态 + 同 `planner_version` 必得同一份 `up_sql`，因而同一 `checksum`。`planner_version` 不同则直接 `MIGRATION_STALE`——灰度发布时两版计划器并存，比对它们的输出毫无意义。


---

## 5. 软删除与物理名生命周期：active / relegated / retired / alias / purged 怎么串起来

### 5.1 四个阶段的对照表

02 §Suppression logique, purge, épuration 给了一张表，是这一章的核心：

| 阶段 | 目录 | 物理库 | 标签 | 物理名 |
|---|---|---|---|---|
| 存活 | 行在，`deleted_at IS NULL` | 对象在（原名） | 占用 | `active` |
| 逻辑删除 | 行在，`deleted_at` 已填 | 对象**改名** `zz_supprime_…` | **释放** | 原名 `retired` + 新名 `relegated` |
| 已 purge（一级） | **行保留**，`purged_at` 已填 | 对象**被 DROP** | 释放 | `purged` |
| 已擦除（二级） | 行被 DELETE | — | 释放 | `purged`，**注册表行永不删** |

一句话概括：**「标签属于用户，物理名属于历史」**（01 §2.2 原话）。删掉一个「Remise」字段后，用户可以立刻再建一个「Remise」（标签马上释放），但新字段拿到的是 `remise_2`（名字永不放回）。

### 5.2 一次逻辑删除产生的**两个**名字动作

这是最容易看漏、但整个恢复链能成立的关键：

```
删除前：  field.name_id ──► [active] remise
删除时：  ① [active] remise      ──► [retired]   (原名退役，永不再用)
          ② 新建 [relegated] zz_supprime_20260918_remise
          ③ field.name_id ──► ②       (对象改绑到新名行)
          ④ ②.previous_name_id ──► ①  (链回旧名)
```

没有 ④，旧名就从对象上「消失得无从查找」；有了它，历史结构、purge、别名都能从两个名字中的任意一个找回同一个对象（02 §Le registre）。这也解释了 `physical_name` 上为什么有一条 `previous_name_id` 自引用。

### 5.3 五个状态各自的物理含义（注意「是否还带着这个名字」）

- `active` / `relegated` / `alias` —— **有**物理对象携带该名。这也正是部分索引 `idx_physical_name_state WHERE state IN ('active','relegated','alias')` 的筛选集：对账时「这三个状态的名字必须能在 pg_catalog 里找到对应对象」（不变量 I28）。
- `retired` / `purged` —— **没有**物理对象携带。

**没有一个状态会释放名字，也没有一条注册表行会被删除**，包括 `purged`。二级擦除（`catalog_tombstone` 默认 12 个月）只销毁**对象表的墓碑行**，绝不碰注册表（02 §Suppression logique）。后果被明确接受：删掉「Clients」再重建，得到 `clients_2`，终身如此。

### 5.4 恢复（un-delete）的完整路径

文档没有把「恢复」写成一个按钮，而是写成**一次普通迁移，方向相反**，这正是它可信的地方：

1. 目标名回绑：`field.name_id` 指向当前 `relegated` 行（`zz_supprime_…`）。
2. 反向 `RENAME COLUMN` —— **但名字不能原样拿回来**：`remise` 已是 `retired`，永不再分配。恢复的字段会拿到一个新名（`remise_2`），旧名继续保持 `retired`。
3. 重建它该有的一切：`NOT NULL`（三步脚手架）、各项 `ck_`、索引（concurrent）、若是 link 则**重跑完整孤儿预检**再 `NOT VALID` + `VALIDATE`（03 §9.8：这是唯一「在已有数据上建 FK 且可能有孤儿」的真实场景）。
4. 目录：`deleted_at = NULL`，`is_live` 由 `CHECK (is_live = (deleted_at IS NULL))` 跟着翻；`relegated` 行转 `retired`（它是被 DROP / 改名释放的旧名），或按路径转 `purged`。

也就是说，**恢复不是「撤销删除」，而是「用新名字重建 + 把旧数据搬回来」**。文档对代价说得很直白（04 §8、01 §6.3）：这是可重放性与「名字永不同物异指」必须付的账。

### 5.5 别名（alias）：`retired → alias` 这条唯一例外

改物理名（管理操作）后，旧名 `retired`。此时可以建一个**兼容性别名**：一个以旧 schema 名命名的 schema，里面放着**与当前 schema 中表同名**的 SQL 视图（01 §9.1 最后两行）。于是：

- `retired → alias`：旧名被「另一个对象」（视图 / schema）接手，**不是**原来那个对象；
- `alias → retired`：删掉别名；
- 这条路径只对 **schema 名和表名** 开放，只在建别名时发生（01 §6.3）。

它对 DDL 引擎的直接影响被单列成一节（03 §10）：别名视图在 `pg_depend` 上造成**真依赖**，于是 `DROP COLUMN` / `DROP TABLE RESTRICT` / `DROP SCHEMA RESTRICT` 都会在 `2BP01` 上失败，而 I-DDL-3 又禁止 `CASCADE`。解法是：**计划里显式包含别名视图的依赖图**（从 `db_schema` + `sql_view_alias` 读，**不读 `pg_depend`**——理由和「删表拒绝也读目录」一样：决策必须建立在事务锁住的行上，且要能说出人类可读的标签），顺序为「先删依赖视图 → 操作目标 → 若目标存活且形状允许则重建视图」；重建不可能时，在**发出任何写入之前** `ALIAS_DEPENDENT` 拒绝，并给出解决路径。由此 purge 规则被改写成：

> 一个失败的 `RESTRICT` **只有在没有任何已知的目录依赖能解释它时**才算漂移。（03 §10）

另一个诚实的限制：别名访问计数器**只统计走应用的那部分**。对一个视图执行 `SELECT` 在 `pg_stat_user_tables` 里不留痕迹，`pg_stat_statements` / `pgaudit` 又需要 `shared_preload_libraries`。所以重命名界面**明说「直连 SQL 的连接不可观测」**，而不是假装统计到了（02 § Projets, bases, schémas, alias）。

### 5.6 和 purge / 擦除的关系（为什么必须分两级）

- **一级 purge**：DROP 物理对象 + 写 `purged_at`，**目录行保留成墓碑**。墓碑是三件事的支点：`audit_log.object_id` 的指向、`WHERE purged_at IS NULL` 部分索引可观测的前提、以及对账「合法消失」的依据。
- **二级擦除**：超过 `catalog_tombstone`（12 个月）后 DELETE 墓碑行。这是**唯一**会 DELETE 目录的路径，也是全套 `ON DELETE` 语义唯一有意义的时刻：存在性依赖用 `CASCADE`（卫星表→field、member→constraint、`auth_identity`→`app_user`…），同级对象用 `RESTRICT`（`field_link_config`→目标表、`field_formula_dependency`、`api_token`→`role`、所有 author 列→`app_user`）。擦除顺序因此被固定为：先字段、再表、再 base（02 §Suppression logique）。

---

## 6. 这套方案的代价与局限（本节最重要）

> 本节把**文档自己承认的**（01/02/03/04 各自的 "Risques et limites connues" 节）和**可从其设计推出来的**分开写：前者标章节号，后者标「推论」。这一节的所有数字都来自原文，没有估计值。

### 6.1 DDL 就是锁：最主要、也最无法消除的代价

1. **加一个 link 字段会阻塞目标表的写入。** `ADD CONSTRAINT … FOREIGN KEY`（哪怕带 `NOT VALID`）在**源表和目标表上都取 `SHARE ROW EXCLUSIVE`**（03 §9.5）。在一个 `clients` 被几十张表引用的库里，「给 `factures` 加个客户链接」是一次**跨表的写阻塞**，只是持续时间短。文档的应对只有「3 秒 `lock_timeout` + 预检」，没有消除它。
2. **等锁比持锁更危险。** PG 按队列顺序服务：一条在等 `ACCESS EXCLUSIVE` 的 `ALTER TABLE` 会把它后面**所有**请求（含 `SELECT`）堵住。所以「这条 DDL 只要 1 毫秒」是无效论证——决定可用性的是**能不能在 3 秒内拿到锁**（03 §5.2 第 1 点）。
3. **`VALIDATE` 和 `CREATE INDEX CONCURRENTLY` 会挡住 autovacuum。** 两者都持 `SHARE UPDATE EXCLUSIVE`，长跑时该表的垃圾回收停摆；写多的表上直接变成膨胀。这就是并发步 `statement_timeout` 封顶 2 小时的理由，文档还补了一句「这个上限是上限，不是目标」（03 §5.2 尾、§13.2）。
4. **并发步等的是「事务结束」，不是锁。** 数据池上一个挂了一小时的闲置事务，就能把 `CONCURRENTLY` 拖到超时，而 `lock_timeout` 管不到这一步（03 §5.2）。**推论**：这套设计的稳定性实际依赖「应用层不泄漏长事务」——而这是业务代码里最容易回归的东西。文档自己也说：「真正的危险来自数据侧被遗忘的事务，不是 DDL 侧。」
5. **一步只能一个连接、一个事务**，于是「整个结构变更」在 PostgreSQL 眼里永远不是原子的。消费者看到的原子性全靠 `definition_state='pending'` 这个软机制。**推论**：任何绕过该字段的读取方（直查 `pg_catalog` 的外部工具、BI、`pg_dump`）都会看到中间态；这套「原子性」只对自家 API 成立。

### 6.2 字段数上限：一个会真正用完的预算

这是「每字段一列」最硬的物理代价，文档专门写了一节（04 §1.13）：

- PostgreSQL 一张表上限 **1600 列，且包含已删除的列**——`pg_attribute` 保留 `attisdropped` 条目，**任何 VACUUM（含 FULL）都收不回来**。
- 而本产品**每次改类型、每次改公式都消耗一个属性号**，「逻辑删除」又是改名而不是删列。
- 于是：**schema 界面在 1200 列告警，引擎在 1500 列拒绝**（`TABLE_ATTRIBUTES_EXHAUSTED`）。文档特意声明「这对阈值和这个错误码是全文唯一的」。
- 唯一出口是**管理性压实**：整表拷贝重建、换名、重建约束与索引（04 §1.13、03 §Risques）。普通用户做不了。

**推论（文档未写）**：一个爱改字段类型的用户，会把属性号当消耗品耗掉。100 列的宽表被反复改类型 15 次就到 1500。这正是「记录存一行 JSON」在这个维度上的**绝对优势**——它把「列数」变成「行数」，加字段不消耗任何 `pg_attribute` 条目。

### 6.3 名字只增不减：一个单调增长的账本

- 注册表**任何状态都不释放名字，任何行都不删除**（01 §Risques 1、02 §Risques 6）。同一作用域内反复创建/删除同一标签，会依次拿到 `_2` … `_99`，然后 **`NAME_COLLISION_UNRESOLVED` 永久失败**。文档算了这个场景：「需要 99 次同名逻辑删除，概率低，但一个配置不当的自动机能跑到。」
- **推论**：这是**不可修复**的——没有回收站、没有「释放名字」的管理操作。唯一出路是改物理名，而改物理名又消耗一个新名字并留下一条 `retired` 行。这个账本**只会更长**。
- 每个物理对象（列、约束、索引、序列、触发器、5 个系统列）都占一行注册表 + 一行目录。**推论**：`_basedb` 的体积随「历史上创建过的物理对象总数」线性增长，而不是随「当前对象数」。

### 6.4 跨库 / 跨实例迁移：几乎被设计掉了

- **一个 link 永不可跨 base**（`LINK_CROSS_DATABASE`，01 §9.3）。三条理由：让 `<target>_id` 不歧义、让约束/索引归属无争议、让「整 base 逻辑删除」可计算。跨库和多对多一起被推给 v2。
- **一个实例只有一个「宿主库」**（从不发 `CREATE DATABASE`）。所以「把某个 base 搬到另一个 PG 实例」在目录里**没有对应操作**；能用的只有 PG 层面的备份/恢复（03 §4.6 明说「可重放性不是灾备，灾备靠 PG 备份」）。
- **环境（prod / recette / dev）不是 schema 映射，而是「每个环境一整行 base」**（02 §base），共享 `lineage_id`。**推论**：三个环境 = 三份真实数据 = 三倍空间；「结构同步」是真正的迁移，不是指针切换。
- **推论（重要）**：这套模型把产品绑定在**单一 PG 实例 + 单一宿主库**上。想做「用户自带数据库」（BYOD）或跨区域分片，几乎要重写存储层。

### 6.5 权限：只有一个数据库角色，应用层权限挡不住 SQL

这是文档承认得最彻底的一条（02 §Pré-conditions、02 §Risques 1、03 §Rôle du moteur）：

> **「库的所有者可以读一切。」** 在单一角色、且没有 `CREATEROLE` 的情况下，无法阻止一个直连 SQL 的消费者读到 `auth_identity.password_hash`、`api_token.token_hash`、`webhook.signing_secret_encrypted`、`secret.value_encrypted`。防线是数据的**形态**，不是权限：argon2id、高熵 secret 的 SHA-256、以及用 `BASEDB_ENCRYPTION_KEY`（存在库外）加密的可逆 secret。

再加上：**引擎不发任何 `GRANT` / `REVOKE`**（03 §Rôle du moteur），权限模型完全在应用层（`permission` / `field_permission`）。**推论**：

- 字段级权限、行级谓词、字段掩码（`masked: true`）**只对走 API 的读取有效**。任何拿到数据库凭据的人（DBA、备份、一个配错的 BI 工具）绕过全部权限。
- 反过来：**产品最大的卖点（「真表，可直连 SQL」）和最大的安全弱点（「直连 SQL 绕过一切」）是同一件事。** 文档在两处把这个矛盾原样摆出来（02 §Risques 1 与 §Questions ouvertes 1：「是否要求实例管理员提供一个只读、只限 `b_*` 的角色？」）。
- 一个具体连带后果：**不能做读副本**。02 §Risques 9：「目前不可能有读副本，因为读路径上有写入」（别名访问计数等）。

### 6.6 协同 / 并发编辑：这套设计基本没管

文档对协同着墨极少，但代价可以从目录结构直接推出来：

- **结构变更是全局互斥的**：一个 base 同时只允许一条 `applying` 迁移（`uq_migration_running`）。两人同时改表结构，第二个人拿到 `MIGRATION_IN_PROGRESS`（409），并被告知「谁、什么时候、在改什么」。**推论**：结构编辑是「一次一个人」的串行体验，不是 OT/CRDT 那类实时协同。
- **制造一次结构变更的成本很高**：改一个字段类型要 6 步、跨多个事务、可能持续几分钟到几小时（抄写）。**推论**：这不是「边聊边改 schema」的产品形态。
- 行级并发走普通 PG 语义（无版本向量、无列级合并）。而且因为字段是**真列**，两人改同一行的**不同**字段仍会互相阻塞（PG 行锁是整行的）。**推论**：高频并发编辑同一行时，列模型的写冲突比 JSON 模型更粗——JSON 模型可以用 `jsonb_set` 做字段级更新，列模型做不到。

### 6.7「类型不可变」带来的产品级代价

- 改类型 = **换列名**（`echeance` → `echeance_2`），这会**打断所有直连 SQL 的消费者**：视图、报表、脚本、BI 数据源、外部 ETL。文档明确承认并「提前告知」（04 §8 第 6 点），但**没有任何兼容机制**——别名只覆盖 schema 名和表名，**不覆盖列名**（01 §6.3 的例外清单里没有列）。
- **推论**：对一家已经把 basedb 当数据源接进 BI 的公司，一次字段类型修改 = 一次下游全量返工。而在 JSON 方案里，「改类型」只是应用层解释的变化，物理列不动。
- 同一条规则也解释了为什么 §3.1 那张「物理对象清单」必须存在：删除字段时你得**逐项撤销**，漏一项就是一条 `DDL-DEL` 漂移。

### 6.8 依赖编译期假设的运维代价

不是设计缺陷，而是「PG16 + 单角色 + 无外部依赖」的直接账单：

| 依赖 | 后果 | 依据 |
|---|---|---|
| PostgreSQL **16 起**，且地板一变整套「锁行为」描述就得重新版本化 | 不能用 14/15；也不能「在 18 上自动用原生 `uuidv7()`」——那会让发出的 SQL 依赖服务器版本，直接破坏可重放性 | A1、03 §1.1、§1.3 |
| 需要 `pg_trgm`、`unaccent`、ICU collation；**引擎自己装不了**（非 trusted 扩展要实例权限） | 缺一个就拒绝启动，每个扩展一个错误码 | A3、03 §1.2 |
| 需要 `pg_read_all_stats` 才看得清阻塞者 | 没有它，只能看到 pid 和时间，看不到语句 | 03 §5.3 |
| `max_locks_per_transaction` 默认 64 | 一个 500 表的 base 在单事务里 purge 会累积约 2000 个表锁，`53200 out of shared memory` 会打穿**整个实例**，不只打穿这条 purge。所以 purge 必须拆成多条有界迁移 | 03 §3.3 |
| **引擎读不到剩余磁盘空间**（需超级用户） | 只能「报告需要多少」，不能「检查够不够」 | 03 §Risques |
| purge 一个**字段**永不还空间（`attisdropped`），只有 `VACUUM FULL` / `CLUSTER` / 外部工具能还，而引擎**从不发**这三种 | 高频编辑的表，实际体积与有效体积的差距只增不减 | 03 §13.4 |
| 物理副本上 `ACCESS EXCLUSIVE` 的 DDL 会**回放并取消备库查询** | 「真表可直接 SQL 查」的承诺一旦配上只读备库，就会周期性出现查询取消 | 03 §13.3 |

### 6.9 复杂度账单

- **目录 75 张表 + 1 视图 + 2 张同址表**；其中 `field` 一张表就有 5 条冗余 `UNIQUE (id, …)`，只为当复合外键的目标。
- **29 条不变量**（I1–I29），其中 25 条声明式、**4 条只能靠对账**（I26–I29）。
- **9 个物理状态 × 5 个名字状态 × 8 个迁移状态**，三套状态机互相关联。
- **6 类漂移前缀**（`CAT-` / `NOM-` / `DDL-` / `TYPE-` / `CYCLE-` / `HIST-`），每类下若干具体检查，且**全部不自动修复**。
- **一步 = 一连接 = 一事务** + 租约 + 咨询锁 + 三种超时 + 指数退避 + 幂等键，且明确排除两阶段提交——全都要在 Rust 里手写且正确。
- 文档体量：本主题相关的五章合计 **约 6 600 行**设计文档（还没算 05–16 章）。

**结论性判断**：这不是「一个多租户表格应用 + ORM」能达到的复杂度，而是**在 PostgreSQL 之上实现一个 schema 版本控制系统**。它的技术债不在代码里，而在「**每个新功能都得先回答一个 DDL 问题**」：加一种字段类型，要同时改 `field_kind` 表、一个卫星表、状态映射、命名模式、属性号预算、对账规则、迁移操作目录、重放测试。这是 04 章 1488 行、02 章 2667 行的根本原因。


---

## 7. 我们可以直接借用的 8 条设计点

按「投入产出比」排序，每条都写清**借什么**、**为什么值得借**、**不改会怎样**，并注明出处。

### ① 一张 `physical_name` 注册表，5 状态，只增不删

**借**：所有物理名（schema / table / column / index / constraint / sequence / trigger）只存一处，对象表用复合外键 `(name_id, scope_id)` 引用，**绝不重复存字符串**；状态机就是 §5.3 那 5 个值和 6 条合法迁移。

**为什么**：这是整套「软删除 + 恢复 + 别名 + 可重放」能同时成立的地基。没有它，删除即失名，恢复必然撞名，重放必然指向错物。**改动量最小、收益最大**——即使我们不做真列、只做 EAV/JSON，这张表也值得先建。

**不做的后果**：每次「删字段再建同名字段」，总有一处（缓存、导数、审计、API 文档）会指向错误的对象，而且这种 bug 只有在生产数据里才暴露。

### ② 标签与物理名彻底分离，且「标签释放、名字不释放」

**借**：`label` / `label_key`（归一化比较键，`COLLATE "C"` + 活跃行部分唯一索引）与 `physical_name` 完全解耦。改标签 = 一次 UPDATE，**零 DDL**。删对象后标签立即可复用，物理名永不复用。

**为什么**：用户对「删除后重建同名」的期待是**立刻可用**；而系统对「名字」的要求是**永不同物异指**。这两件事必须分开表达，否则必然二选一。这条对任何多维表格都成立，与存列还是存 JSON 无关。

**配套细节别漏**：`label_key` 必须**应用侧算好存进列**，不能用 `lower()`——文档给了反例：`lower()` 不做完整 Unicode 大小写折叠（`ß` 不会变 `ss`），且结果依赖列 collation，同一个 `Straße`/`STRASSE` 会在两套算法下分叉（01 §2.2）。`label_key` 索引用 `COLLATE "C"` + `WHERE deleted_at IS NULL` 部分索引。

### ③ 「闭集状态词表 + 每个中间态都有名字 + 非终态超时即告警」

**借**：`physical_state`（9 值，带 `is_enforced` / `is_terminal`）这一张**所有人都引用**的字典表，加上一条铁律：**非终态超过 24 小时即判为漂移**（`CAT-STATE`）。

文档对此的评论值得原样抄进我们的设计评审：

> 这一类是同类系统最常缺的：一个「在目录里被命名」的偏差持续一分钟可以接受，持续一周不行。没有它，一个库可以带着未证明的约束和缺失的 FK 索引跑几个月，发现它的时机是一次变成二次方的删除，而不是一次告警。（02 §Réconciliation）

**为什么**：任何异步/多步操作都会留下中间态。中间态**必须可枚举、可查询、可超时**，否则就是「永远修不好的半成品」。这条规则与是否真列无关——**我们的异步任务（导入、公式重算、索引重建）一样适用**。

### ④ 计划 = 「意图 + SQL」双存，SQL 存成**带 `transactional` 标记的有序数组**

**借**：`catalog_diff`（意图，给人看）与 `up_sql`（SQL 数组，给机器跑）并存，`checksum` 覆盖两者。`up_sql` 每条带 `{n, step, class, transactional}`。

**为什么**（03 §4.1 的原话，逻辑很硬）：

> **意图在评审时说话**（审批界面展示 diff，从不展示 SQL 块），**SQL 在应用与重放时说话**——用新版本计划器从意图重新生成 SQL 会产出不同的 SQL，也就是可能不同的结构。一条已应用的迁移是既成事实。

若只存意图：历史不可重放（计划器升级就变）。若只存 SQL：没人能审批（"没人会去读 ALTER TABLE 才批准它"）。**只存一个都不行**，这是双存的唯一理由。而 `transactional: false` 的存在，是为了让重放器**不会**把 `CREATE INDEX CONCURRENTLY` 包进事务（否则重放必炸 `25001`）。

### ⑤ 锁的「一条不等式」+ 三档超时 + 提交前机械校验

**借**：

> **一个事务里，绝不同时出现「取 `ACCESS EXCLUSIVE` 的语句」和「全表遍历的语句」。**（I-DDL-5）

配套：`lock_timeout = 3s`（宁可 100 次失败也不要 1 分钟不可用）、`statement_timeout` 按步骤类别分档（落位 5s / 遍历 300s / 抄写 30s/批 / 并发按体量派生上限 2h）、`idle_in_transaction_session_timeout = 10s`；并且**在发 SQL 之前用计划器机械校验**这条不等式（违反即 `PLAN_LOCK_CONFLICT`），而不是靠人记住。

**为什么**：这条不等式把「不要锁表」从口号变成可检查的规则。文档还点破了两个常见误解，值得直接抄进我们的 code review checklist：
- **`lock_timeout` 限的是等待，不是持有**（拿到锁后一直持到 `COMMIT`）；
- **`CONCURRENTLY` / `VALIDATE` 等的是「事务结束」，`lock_timeout` 管不到**。

### ⑥ 「先 `NOT VALID` 后 `VALIDATE`」+ 失败时的处置**因错误码而异**

**借**：加约束永远两步（`ADD … NOT VALID` 立刻约束新写入 → 独立事务 `VALIDATE`）；`VALIDATE` 失败时：

| 失败原因 | 动作 |
|---|---|
| `23503`（校验窗口内插入了孤儿） | 重新预检 → **撤销刚加的约束** → 迁移 `failed` |
| `55P03` / `57014` / 断连 / 重启 / 切换 | **约束保留**，`validate_attempts+1`，指数退避（1m→5m→15m→60m，封顶 6h），24h 后告警，管理界面给「立即校验」 |

**为什么**：这是「**一条 `not_valid` 长期存在是可见且被监控的缺陷，一条被删掉的约束是无声的损失**」这句判断的直接落地。大多数系统在超时后做的是「回滚一切」，这里做的是「保留已完成的、重试没完成的、只对真错误回退」——差别巨大。**推论到我们的场景**：任何「先建后校验」的异步任务（如唯一性检查、引用完整性回填）都该按错误类型分流，而不是一刀切回滚。

### ⑦ 对账：比**属性**不比名字，且**只报告不修复**

**借**：目录 ↔ `pg_catalog` 的对账，比较 `pg_get_constraintdef()` / `pg_get_indexdef()` / `pg_get_expr()` / `format_type()` 的**规范形式**（两侧都规范化，否则 `varchar(255)` vs `character varying(255)` 会全表误报）；漂移类**带章节前缀编号**（`CAT-FK2` 而不是 `FK2`）；运行在 `REPEATABLE READ, READ ONLY`；**发现即冻结该 base 的结构变更（`structure_state='frozen'`），但读写数据照常服务**；**绝不自动修复**。

**为什么**：文档的论证很扎实：

> 「锁空闲」不能证明事务已死，「锁被持有」不能证明有人在干活——两个推理都是错的。（03 §2.3）
> 自动修复每一项都更糟：重建一个「invalid」索引会毁掉另一个实例正在建的索引；自动校验一个约束会掩盖原因；重写一列会抹掉人工干预的证据。（03 §11.3）

以及一个我们一定会踩的坑，文档直接写出来了：**FK 的「参照方」没有索引时，PG 的完整性检查会做全表扫描**，而这个检查**不带部分索引的谓词**——所以「每个参照列必须有一个非部分索引」，并且这份清单要**机械生成**（`CAT-IDX`），不能手维护（02 §Indexation des clés étrangères）。

### ⑧ 可重放性作为一条可测试的性质

如果只让我带一条走，是这条：

> 按序重放某 base 所有 `applied` 迁移的 `up_sql`，在一个已应用目录迁移、且该 base 的 schema 尚不存在的宿主库上，**精确重建出当前的物理结构**。（03 §4.6）

**为什么**：它把「历史迁移有没有腐烂」变成**一个 CI 测试**，而不是一次考古。它同时推出三条运维规则：迁移行永不清理、名字永不重用、`planner_version` 必须随 SQL 一起存。**即使我们不做真列**，「结构变更历史可重放」这条性质本身就值钱——它是「能不能在测试环境复现生产」的分水岭。

---

## 附：一句话给决策者

basedb 的价值不在于它选了「真列」还是「JSON」——而在于它把 **schema 演进**当成一等公民来做：一个名字账本、一张状态字典、一条锁不等式、一份意图+SQL 双存的迁移日志、一个只报告不修复的对账器。**这五件东西，无论我们最终选哪种存储模型，都用得上**；而它为了「真列」付出的三笔硬代价——**DDL 锁表、1600 列的属性号上限、单角色无法做 SQL 级权限隔离**——是选型时必须先认账的。

如果我们的目标是「家用/小团队的多维表格」，我的判断是：**借 ①–⑧ 的设计，但不借它的物理模型**。真列换来的「可直连 SQL」，在家庭场景里是极少数人用得上的能力，却要付 1600 列上限、类型不可变换列名、以及一整套多步迁移引擎的复杂度。

-- 0002 · M1「能用」：元数据表 + 记录表。
--
-- 约定：id 用 uuid（应用侧生成 UUIDv7）；时间戳由应用侧写入并截到毫秒（默认值同样截到毫秒），
-- 这样 created_at / updated_at 能被「等于某个毫秒时间」的筛选精确命中。
-- 软删除 = deleted_at 非空；名字唯一性用「仅未删除行」的部分唯一索引，软删除后允许重名。
-- 「表」「视图」的物理名带 _def 后缀：TABLE / VIEW 是 SQL 保留字，不想处处加引号。

CREATE SCHEMA IF NOT EXISTS mt_data;

-- ══ 空间与用户 ══
-- M1 只有一个默认空间和一个本地用户（启动引导写入）；登录、邀请、角色判定在 M4 接上。
CREATE TABLE mt_meta.workspace (
    id         uuid        PRIMARY KEY,
    name       text        NOT NULL,
    slug       text        NOT NULL,
    created_at timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    deleted_at timestamptz,
    CONSTRAINT workspace_slug_unique UNIQUE (slug)
);
COMMENT ON TABLE mt_meta.workspace IS '工作区：组织边界。成员、角色挂在它下面。';

CREATE TABLE mt_meta.app_user (
    id            uuid        PRIMARY KEY,
    email         text        UNIQUE,
    name          text        NOT NULL,
    password_hash text,
    status        text        NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'disabled')),
    created_at    timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    updated_at    timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    deleted_at    timestamptz
);
COMMENT ON TABLE mt_meta.app_user IS '账号。email 允许为空：引导用户在设置登录前没有邮箱；同一邮箱只能属于一个账号。';

CREATE TABLE mt_meta.workspace_member (
    workspace_id uuid        NOT NULL REFERENCES mt_meta.workspace (id),
    user_id      uuid        NOT NULL REFERENCES mt_meta.app_user (id),
    role         text        NOT NULL CHECK (role IN ('owner', 'admin', 'editor', 'commenter', 'viewer')),
    created_at   timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    PRIMARY KEY (workspace_id, user_id)
);

-- ══ Base ══
CREATE TABLE mt_meta.base (
    id           uuid        PRIMARY KEY,
    workspace_id uuid        NOT NULL REFERENCES mt_meta.workspace (id),
    name         text        NOT NULL,
    icon         text        NOT NULL DEFAULT '',
    color        text        NOT NULL DEFAULT '',
    position     bigint      NOT NULL DEFAULT 1024,
    created_by   uuid,
    created_at   timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    updated_at   timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    deleted_at   timestamptz
);
CREATE UNIQUE INDEX base_name_live_unique ON mt_meta.base (workspace_id, name) WHERE deleted_at IS NULL;
CREATE INDEX base_live_idx ON mt_meta.base (workspace_id, position) WHERE deleted_at IS NULL;

-- ══ 表 ══
CREATE TABLE mt_meta.table_def (
    id               uuid        PRIMARY KEY,
    base_id          uuid        NOT NULL REFERENCES mt_meta.base (id),
    name             text        NOT NULL,
    description      text,
    primary_field_id uuid,
    position         bigint      NOT NULL DEFAULT 1024,
    -- 自动编号字段的发号器：插入记录时 UPDATE … RETURNING 取号，行锁天然串行化同一张表的取号
    auto_number_seq  bigint      NOT NULL DEFAULT 0,
    created_by       uuid,
    created_at       timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    updated_at       timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    deleted_at       timestamptz
);
CREATE UNIQUE INDEX table_name_live_unique ON mt_meta.table_def (base_id, name) WHERE deleted_at IS NULL;
CREATE INDEX table_live_idx ON mt_meta.table_def (base_id, position) WHERE deleted_at IS NULL;

-- ══ 字段 ══
CREATE TABLE mt_meta.field (
    id            uuid        PRIMARY KEY,
    table_id      uuid        NOT NULL REFERENCES mt_meta.table_def (id),
    -- data 里的短键（表内唯一、不可变）。不直接用 36 字符的 UUID 当键：那会让每行白涨十几个 × 36 字节
    key           text        NOT NULL CHECK (key ~ '^[a-z0-9]{3}$'),
    name          text        NOT NULL,
    type          text        NOT NULL CHECK (type IN (
        'singleLineText', 'longText', 'number', 'autoNumber',
        'singleSelect', 'multiSelect', 'checkbox', 'date', 'dateTime',
        'createdAt', 'updatedAt')),
    options       jsonb       NOT NULL DEFAULT '{}'::jsonb,
    is_primary    boolean     NOT NULL DEFAULT false,
    is_required   boolean     NOT NULL DEFAULT false,
    default_value jsonb,
    description   text,
    position      bigint      NOT NULL DEFAULT 1024,
    created_by    uuid,
    created_at    timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    updated_at    timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    deleted_at    timestamptz
);
-- 键含已删除字段也不复用：老记录里的旧键不会被新字段误读
CREATE UNIQUE INDEX field_key_unique ON mt_meta.field (table_id, key);
CREATE UNIQUE INDEX field_name_live_unique ON mt_meta.field (table_id, name) WHERE deleted_at IS NULL;
CREATE INDEX field_live_idx ON mt_meta.field (table_id, position) WHERE deleted_at IS NULL;

-- ══ 视图 ══
-- 视图不是数据：一份「查询配置 + 呈现配置」（config）。删除视图不删记录。
CREATE TABLE mt_meta.view_def (
    id         uuid        PRIMARY KEY,
    table_id   uuid        NOT NULL REFERENCES mt_meta.table_def (id),
    type       text        NOT NULL CHECK (type IN ('grid', 'kanban', 'calendar', 'gantt', 'form', 'gallery', 'list')),
    name       text        NOT NULL,
    position   bigint      NOT NULL DEFAULT 1024,
    config     jsonb       NOT NULL DEFAULT '{}'::jsonb,
    created_by uuid,
    created_at timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    updated_at timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    deleted_at timestamptz
);
CREATE INDEX view_live_idx ON mt_meta.view_def (table_id, position) WHERE deleted_at IS NULL;

-- ══ 记录：一行一 JSONB（技术方案 D1）══
-- 全部表共用这一张：一行一条记录，data 的键是字段的短键（mt_meta.field.key），按 table_id 区分。
-- 加字段 / 删字段 / 改类型都只是元数据操作，对这张表零 DDL。
-- 主字段等需要的索引按字段另建「表达式 + 部分」索引（见 mt-db::indexing），不在这里写死。
CREATE TABLE mt_data.record (
    id          uuid        PRIMARY KEY,
    table_id    uuid        NOT NULL,
    data        jsonb       NOT NULL DEFAULT '{}'::jsonb,
    -- 记录的手动顺序（用户拖拽行）。只保证相对大小，不保证连续；同值按 id 决胜
    position    bigint      NOT NULL DEFAULT 0,
    -- 乐观锁：每次写 +1（说明书 §2.3）
    version     integer     NOT NULL DEFAULT 1 CHECK (version >= 1),
    created_by  uuid,
    created_at  timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    updated_by  uuid,
    updated_at  timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    deleted_at  timestamptz
);
COMMENT ON TABLE mt_data.record IS '全站共用的一行一 JSONB 记录表：data 的键 = mt_meta.field.key，按 table_id 区分。';
-- 列表页必带 table_id + 未删除：这一条部分索引就是默认顺序（position）的取数路径
CREATE INDEX record_live_pos_idx ON mt_data.record (table_id, position) WHERE deleted_at IS NULL;

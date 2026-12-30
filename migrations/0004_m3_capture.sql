-- 0004 · M3「能自动」第一步：变更捕获管线（技术方案 §5、D9；说明书 §2.15、§3）。
--
-- 一个捕获点、三层分开落表（L1 是普通表，不在这里）：
--   mt_data.record ──行级触发器──▶ mt_meta.capture_buffer（缓冲：drain 的输入，处理完即删）
--                                         │ drain worker（事务外算字段级 diff）
--                                         ├─▶ mt_meta.record_revision（+ _field）  L2 变更历史：给人回溯
--                                         └─▶ mt_meta.change_event                 L3 事件流：给机器吃
--
-- 触发器里只做一件事：把整行 before / after 原样 jsonb 写进缓冲。不查元数据、不算 diff、不算显示值 ——
-- 这些都在 drain 里做（写事务不跨边界：业务写只碰 record，历史写只碰 mt_meta）。
--
-- 操作者来自会话变量，应用在每个写事务的开头 SET LOCAL（见 mt-db::capture::set_write_context）：
--   mt.actor_id    操作者用户 id
--   mt.actor_kind  user | public_form | automation | system（没设 = system）
--   mt.is_cascade  'on' = 元数据操作的连带修改（例如删选项时清掉记录里的值）
--   mt.bulk_id     批量写的批次 id（一次 bulk 请求一个）
--   mt.source      jsonb 文本：事件的来源（如 {"formViewId":"…"}）
--
-- 与方案的两处出入（都是有意的简化，量级上来再改，接口不变）：
--   1. record_revision 不做月分区：家庭 / 小团队的量级下，按 occurred_at 建索引 + 每天分批清理足够；
--      分区要有人按月建新分区，少一步就写不进去。
--   2. 缓冲处理完即删（不保留 drained_at）：它就是一条队列，幂等靠「同一事务里删缓冲 + 写历史」。

CREATE TABLE mt_meta.capture_buffer (
    id          uuid        PRIMARY KEY,
    table_id    uuid        NOT NULL,
    record_id   uuid        NOT NULL,
    op          text        NOT NULL CHECK (op IN ('insert', 'update', 'delete')),
    actor_id    uuid,
    actor_kind  text        NOT NULL,
    is_cascade  boolean     NOT NULL DEFAULT false,
    bulk_id     uuid,
    source      jsonb,
    before      jsonb,
    after       jsonb,
    occurred_at timestamptz NOT NULL
);
COMMENT ON TABLE mt_meta.capture_buffer IS '变更捕获缓冲：只由 mt_data.record 上的触发器写，drain worker 消费后删除。';
CREATE INDEX capture_buffer_order_idx ON mt_meta.capture_buffer (occurred_at);

-- ══ L2 变更历史 ══
-- 两级表：头（谁、什么时候、对哪条、什么操作）+ 字段明细（每个字段从什么改成什么）。
CREATE TABLE mt_meta.record_revision (
    id          uuid        PRIMARY KEY,
    table_id    uuid        NOT NULL,
    record_id   uuid        NOT NULL,
    op          text        NOT NULL CHECK (op IN ('insert', 'update', 'delete')),
    -- 变更之后的记录版本；删除 = 软删占掉的那个版本
    version     integer     NOT NULL,
    actor_id    uuid,
    actor_kind  text        NOT NULL CHECK (actor_kind IN ('user', 'public_form', 'automation', 'system')),
    -- 元数据操作的连带修改（删选项时清值等）：历史里单独标出来，不与用户编辑混在一起
    is_cascade  boolean     NOT NULL DEFAULT false,
    bulk_id     uuid,
    occurred_at timestamptz NOT NULL
);
COMMENT ON TABLE mt_meta.record_revision IS 'L2 变更历史（头）：每条记录的每次 insert / update / delete 一行。id = 捕获行 id。';
-- 记录详情的「历史」页签：按记录倒序取
CREATE INDEX record_revision_record_idx ON mt_meta.record_revision (record_id, occurred_at DESC, id DESC);
-- 清理过期历史用
CREATE INDEX record_revision_time_idx ON mt_meta.record_revision (occurred_at);

CREATE TABLE mt_meta.record_revision_field (
    revision_id  uuid        NOT NULL REFERENCES mt_meta.record_revision (id) ON DELETE CASCADE,
    field_id     uuid        NOT NULL,
    -- 冗余快照：字段以后改名、改类型、被删除，历史里显示的仍是当时的名字
    field_name   text        NOT NULL,
    field_type   text        NOT NULL,
    position     bigint      NOT NULL,
    before       jsonb,
    after        jsonb,
    -- 关联字段的显示值冻结（当时显示的是「张三」，张三改名后历史里仍是「张三」）。关联字段落地前为空。
    before_display text,
    after_display  text,
    PRIMARY KEY (revision_id, field_id)
);
COMMENT ON TABLE mt_meta.record_revision_field IS 'L2 变更历史（明细）：insert 只写非空字段；update 只写变化的字段；delete 写全部非空字段。';

-- ══ L3 事件流 ══
-- 整行 + 操作，短保留。自动化、Webhook 都从这里取。before / after 是对外的 Record 形状（字段 id 为键）。
CREATE TABLE mt_meta.change_event (
    id          uuid        PRIMARY KEY,
    table_id    uuid        NOT NULL,
    record_id   uuid        NOT NULL,
    op          text        NOT NULL CHECK (op IN ('insert', 'update', 'delete')),
    actor_id    uuid,
    actor_kind  text        NOT NULL CHECK (actor_kind IN ('user', 'public_form', 'automation', 'system')),
    is_cascade  boolean     NOT NULL DEFAULT false,
    bulk_id     uuid,
    source      jsonb,
    -- 这次变化涉及的字段（update = 变化了的；insert / delete = 非空的）。自动化的「监听字段」靠它。
    changed_field_ids uuid[] NOT NULL DEFAULT '{}',
    before      jsonb,
    after       jsonb,
    occurred_at timestamptz NOT NULL
);
COMMENT ON TABLE mt_meta.change_event IS 'L3 事件流：一次记录变更一行，整行 before / after。保留 7 天，由 drain 写入。';
CREATE INDEX change_event_table_idx ON mt_meta.change_event (table_id, occurred_at, id);
CREATE INDEX change_event_time_idx ON mt_meta.change_event (occurred_at);

-- ══ 触发器 ══
-- 捕获函数：不查任何东西，只把整行原样写进缓冲。
CREATE OR REPLACE FUNCTION mt_meta.capture_record_change() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    _before jsonb;
    _after  jsonb;
    _op     text;
    _row    jsonb;
BEGIN
    IF TG_OP = 'INSERT' THEN
        _op := 'insert';
        _before := NULL;
        _after := to_jsonb(NEW);
    ELSIF TG_OP = 'DELETE' THEN
        _op := 'delete';
        _before := to_jsonb(OLD);
        _after := NULL;
    ELSE
        _before := to_jsonb(OLD);
        _after := to_jsonb(NEW);
        -- 软删（deleted_at 从空变成非空）按删除记；从回收站恢复按修改记
        IF OLD.deleted_at IS NULL AND NEW.deleted_at IS NOT NULL THEN
            _op := 'delete';
        ELSE
            _op := 'update';
        END IF;
    END IF;
    _row := COALESCE(_after, _before);
    INSERT INTO mt_meta.capture_buffer
        (id, table_id, record_id, op, actor_id, actor_kind, is_cascade, bulk_id, source, before, after, occurred_at)
    VALUES (
        gen_random_uuid(),
        (_row->>'table_id')::uuid,
        (_row->>'id')::uuid,
        _op,
        nullif(current_setting('mt.actor_id', true), '')::uuid,
        COALESCE(nullif(current_setting('mt.actor_kind', true), ''), 'system'),
        COALESCE(current_setting('mt.is_cascade', true), '') = 'on',
        nullif(current_setting('mt.bulk_id', true), '')::uuid,
        nullif(current_setting('mt.source', true), '')::jsonb,
        _before,
        _after,
        clock_timestamp()
    );
    RETURN NULL;
END;
$$;

-- 只关心「数据变了」和「软删标记变了」：拖拽排序只动 position、别的写只 bump 版本，都不进历史。
CREATE TRIGGER record_capture_insert AFTER INSERT ON mt_data.record
    FOR EACH ROW EXECUTE FUNCTION mt_meta.capture_record_change();
CREATE TRIGGER record_capture_update AFTER UPDATE ON mt_data.record
    FOR EACH ROW
    WHEN (OLD.data IS DISTINCT FROM NEW.data OR OLD.deleted_at IS DISTINCT FROM NEW.deleted_at)
    EXECUTE FUNCTION mt_meta.capture_record_change();
CREATE TRIGGER record_capture_delete AFTER DELETE ON mt_data.record
    FOR EACH ROW EXECUTE FUNCTION mt_meta.capture_record_change();

-- 缺口 1（技术方案 §5.2）：TRUNCATE 不触发行级触发器，会绕过捕获。直接禁止。
CREATE OR REPLACE FUNCTION mt_meta.forbid_record_truncate() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'mt_data.record 不允许 TRUNCATE：会绕过变更捕获。请用 DELETE。'
        USING ERRCODE = 'feature_not_supported';
END;
$$;
CREATE TRIGGER record_forbid_truncate BEFORE TRUNCATE ON mt_data.record
    FOR EACH STATEMENT EXECUTE FUNCTION mt_meta.forbid_record_truncate();

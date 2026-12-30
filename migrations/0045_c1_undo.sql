-- 0045 · C1 撤销：可撤销动作的明细（实施方案 12 · C1，合同 docs/API-M1.md §2.6）。
--
-- 撤销不能只靠变更历史：bulk_id 只覆盖批量、capture_buffer 由 worker 异步转历史，drain 之前什么都查不到。
-- 所以登录用户的交互写入在**同一个数据事务**里把「动了哪些行、从什么版本到什么版本、改前是什么」
-- 登记到下面两张表；撤销按明细逆序回填。事务 id 由应用生成（接口层 new_id），通过会话变量 mt.txn_id
-- 传给捕获触发器——触发器写缓冲时顺手记下，登记时按它取本事务的全部捕获行（含双向镜像 / 摘链的连带行）。
--
--   mt_meta.undo_action   动作头：谁、何时、哪张表、是否已撤销、撤销结果（重复请求原样返回）
--   mt_meta.undo_detail   有序明细：第几步、哪条记录、什么操作、写前 / 写后版本、写前 / 写后 data（短键）、
--                          非连带行另存字段级变化 changes（键、字段 id、当时类型），撤销时据此校验字段是否还在 / 类型是否没变
--
-- 只给登录用户的交互写入登记：自动化、公开表单、MCP、导入、结构变更不登记（接口层不设 mt.txn_id）。
-- 保留 24 小时（合同），worker 的例行清理按 created_at 删；明细随头级联删除。

ALTER TABLE mt_meta.capture_buffer ADD COLUMN txn_id uuid;
COMMENT ON COLUMN mt_meta.capture_buffer.txn_id IS '所属可撤销事务（会话变量 mt.txn_id）；只有登记撤销的写入才有。';
CREATE INDEX capture_buffer_txn_idx ON mt_meta.capture_buffer (txn_id) WHERE txn_id IS NOT NULL;

CREATE TABLE mt_meta.undo_action (
    id          uuid        PRIMARY KEY,               -- 事务 id：接口以 X-MT-Transaction-Id 回给前端
    user_id     uuid        NOT NULL,                 -- 操作者：只有本人能撤
    kind        text        NOT NULL CHECK (kind IN ('insert', 'update', 'delete', 'bulk')),
    table_id    uuid        NOT NULL,                 -- 一次写入只碰一张表（批量也是）
    created_at  timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    undone_at   timestamptz,
    undone_by   uuid,
    undo_result jsonb                                   -- 首次撤销的响应；重复请求原样返回
);
COMMENT ON TABLE mt_meta.undo_action IS 'C1 可撤销动作头：登录用户的一次交互写入一行；24 小时后由 worker 清理。';
CREATE INDEX undo_action_user_idx ON mt_meta.undo_action (user_id, created_at DESC);
CREATE INDEX undo_action_time_idx ON mt_meta.undo_action (created_at);

CREATE TABLE mt_meta.undo_detail (
    action_id   uuid        NOT NULL REFERENCES mt_meta.undo_action (id) ON DELETE CASCADE,
    seq         integer     NOT NULL,                 -- 执行顺序；撤销按 seq 逆序回填
    table_id    uuid        NOT NULL,
    record_id   uuid        NOT NULL,
    op          text        NOT NULL CHECK (op IN ('insert', 'update', 'delete')),
    -- 连带行（双向镜像、删除时的摘链）：只在撤销删除时按 before 把链接补回去，不做版本校验
    is_cascade  boolean     NOT NULL DEFAULT false,
    pre_version integer,                               -- 写前版本；新增没有
    post_version integer    NOT NULL,                  -- 写后版本：撤销时行必须还停在这个版本（或经连续撤销映射到它）
    before      jsonb,                                 -- 写前 data（短键）；新增为空
    after       jsonb,                                 -- 写后 data（短键）；删除为空
    -- 非连带行的字段级变化：[{key, fieldId, fieldType, before, after}]，只列值变了的键
    changes     jsonb,
    undo_version integer,                              -- 撤销这一行之后产生的版本（连续撤销的版本映射靠它）
    PRIMARY KEY (action_id, seq)
);
COMMENT ON TABLE mt_meta.undo_detail IS 'C1 可撤销动作明细：本事务对每条记录的写前 / 写后快照，逆序回填的依据。';
CREATE INDEX undo_detail_record_idx ON mt_meta.undo_detail (record_id) WHERE NOT is_cascade;

-- 捕获触发器：与 0009 相同，只多记一列 txn_id。
CREATE OR REPLACE FUNCTION mt_meta.capture_record_change() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    _before jsonb;
    _after  jsonb;
    _op     text;
    _row    jsonb;
    _actor_id uuid;
    _actor_kind text;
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
    _actor_id := nullif(current_setting('mt.actor_id', true), '')::uuid;
    _actor_kind := COALESCE(nullif(current_setting('mt.actor_kind', true), ''), 'system');
    INSERT INTO mt_meta.capture_buffer
        (id, table_id, record_id, op, actor_id, actor_kind, is_cascade, bulk_id, source, before, after, occurred_at, txn_id)
    VALUES (
        gen_random_uuid(),
        (_row->>'table_id')::uuid,
        (_row->>'id')::uuid,
        _op,
        _actor_id,
        _actor_kind,
        COALESCE(current_setting('mt.is_cascade', true), '') = 'on',
        nullif(current_setting('mt.bulk_id', true), '')::uuid,
        nullif(current_setting('mt.source', true), '')::jsonb,
        _before,
        _after,
        clock_timestamp(),
        nullif(current_setting('mt.txn_id', true), '')::uuid
    );
    -- 实时信号：只发定位信息（键名是 snake_case，mt_core::live::Signal 照这个解析）。
    -- 同一事务里改了很多行就会有很多条，订阅方按表合并。
    PERFORM pg_notify('mt_live', jsonb_build_object(
        'kind', 'records',
        'table_id', (_row->>'table_id')::uuid,
        'record_id', (_row->>'id')::uuid,
        'op', _op,
        'actor_id', _actor_id,
        'actor_kind', _actor_kind
    )::text);
    RETURN NULL;
END;
$$;

-- 撤销产生的变更照常进历史、事件流与实时信号，但不扇出到站 Webhook、不触发自动化、不通知关注者（按来源排除）。
CREATE OR REPLACE FUNCTION mt_meta.fan_out_webhooks(p_event_ids uuid[]) RETURNS integer
LANGUAGE sql AS $$
    WITH src AS (
        SELECT e.id AS event_id, e.table_id, e.record_id, e.op, e.actor_id, e.actor_kind,
               e.changed_field_ids, e.before, e.after, e.occurred_at, td.name AS table_name
        FROM mt_meta.change_event e
        JOIN mt_meta.table_def td ON td.id = e.table_id
        WHERE e.id = ANY (p_event_ids)
          AND e.source->>'undoOf' IS NULL
    ), ins AS (
        INSERT INTO mt_meta.webhook_delivery
            (id, webhook_id, event_id, record_id, op, payload, next_attempt_at, created_at)
        SELECT gen_random_uuid(), w.id, s.event_id, s.record_id, s.op,
               jsonb_build_object(
                   'event', jsonb_build_object(
                       'op', s.op,
                       'occurredAt', to_char(s.occurred_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
                       'tableId', s.table_id,
                       'tableName', s.table_name,
                       'actor', jsonb_build_object('id', s.actor_id, 'kind', s.actor_kind),
                       'changedFieldIds', to_jsonb(s.changed_field_ids)),
                   'recordId', s.record_id,
                   'before', s.before,
                   'after', s.after),
               now(), now()
        FROM src s
        JOIN mt_meta.webhook w
          ON w.table_id = s.table_id AND w.active AND w.deleted_at IS NULL
        WHERE s.op = ANY (w.ops)
          AND (w.field_ids IS NULL OR s.changed_field_ids && w.field_ids)
        RETURNING 1
    )
    SELECT count(*)::integer FROM ins;
$$;

CREATE OR REPLACE FUNCTION mt_meta.fan_out_automations(p_event_ids uuid[]) RETURNS integer
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    _n integer := 0;
BEGIN
    INSERT INTO mt_meta.automation_run (id, automation_id, base_id, status, trigger, created_at)
    SELECT gen_random_uuid(), a.id, a.base_id, 'queued',
           jsonb_build_object(
               'type', a.trigger->>'type',
               'recordId', e.record_id,
               'viewId', CASE WHEN a.trigger->>'type' = 'form_submitted'
                              THEN e.source->>'formViewId' END,
               'manual', false),
           e.occurred_at
    FROM mt_meta.change_event e
    JOIN mt_meta.automation a ON a.table_id = e.table_id
    WHERE e.id = ANY(p_event_ids)
      AND e.op <> 'delete'
      AND e.actor_kind <> 'automation'
      AND NOT e.is_cascade
      AND e.source->>'undoOf' IS NULL
      AND a.deleted_at IS NULL
      AND a.active
      AND a.published_at IS NOT NULL
      AND (
            (a.trigger->>'type' = 'record_created' AND e.op = 'insert')
         OR (a.trigger->>'type' = 'record_updated' AND e.op = 'update'
             AND (CASE WHEN jsonb_typeof(a.trigger->'config'->'watchFieldIds') = 'array'
                       THEN jsonb_array_length(a.trigger->'config'->'watchFieldIds')
                       ELSE 0 END = 0
              OR EXISTS (SELECT 1 FROM jsonb_array_elements_text(a.trigger->'config'->'watchFieldIds') w
                         WHERE w.value::uuid = ANY(e.changed_field_ids))))
         OR (a.trigger->>'type' = 'record_enters_condition' AND e.op = 'update')
         OR (a.trigger->>'type' = 'form_submitted' AND e.op = 'insert'
             AND e.source->>'formViewId' = a.trigger->'config'->>'viewId')
      );
    GET DIAGNOSTICS _n = ROW_COUNT;
    RETURN _n;
END $$;

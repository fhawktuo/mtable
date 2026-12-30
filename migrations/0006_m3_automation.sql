-- 0006 · M3「能自动」第三步：自动化引擎与站内通知（说明书 §2.11；合同 API-M3 §4、§6）。
--
-- 一条自动化 = 1 个触发器 + 有序步骤。只有**已发布**的版本才会跑；发布之后再改的存成草稿（§4.1）。
--
--   事件落表 ──mt_meta.fan_out_automations()（与事件同一事务）──▶ automation_run（queued，候选）
--                                                                     │ drain：按 after / before 求条件，不满足的删掉
--   定时节拍（worker 每分钟扫 next_run_at）─────────────────────────▶ queued
--   按钮点击 / 手动跑（接口）───────────────────────────────────────▶ queued
--                                                                     ▼ worker：按步骤顺序执行，同一自动化串行
--                                                           success | failed（steps 只存状态 / 耗时 / 错误）
--
-- 防环地基（说明书 §2.11.2 第 3 条）：自动化写入的记录 actor_kind = automation，扇出一律不看这类事件。
-- 日志不存值（第 4 条，照 basedb）：steps 里只有状态 / 耗时 / 错误与引用路径。

CREATE TABLE mt_meta.automation (
    id            uuid PRIMARY KEY,
    base_id       uuid NOT NULL REFERENCES mt_meta.base (id),
    -- 触发器的上下文表：记录类触发器监听它，模板里的 {{字段id}} 默认取它
    table_id      uuid NOT NULL REFERENCES mt_meta.table_def (id),
    name          text NOT NULL,
    description   text,
    -- 线上版本（已发布）；发布之前它就是正在编辑的版本。形状 {type, config}
    trigger       jsonb NOT NULL,
    steps         jsonb NOT NULL,
    -- 发布之后再来改，先存草稿；发布 = 覆盖线上版本并清空
    draft_trigger jsonb,
    draft_steps   jsonb,
    active        boolean NOT NULL DEFAULT false,
    published_at  timestamptz,
    -- 定时 / 相对日期触发器的下一次节拍；其它类型为 NULL
    next_run_at   timestamptz,
    created_by    uuid,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now(),
    deleted_at    timestamptz
);
COMMENT ON TABLE mt_meta.automation IS '自动化：触发器 + 有序步骤。已发布且 active 才会跑；发布后的修改先存草稿。';
CREATE INDEX automation_base_idx ON mt_meta.automation (base_id, created_at, id) WHERE deleted_at IS NULL;
CREATE INDEX automation_table_idx ON mt_meta.automation (table_id) WHERE deleted_at IS NULL;
CREATE INDEX automation_due_idx ON mt_meta.automation (next_run_at) WHERE deleted_at IS NULL AND next_run_at IS NOT NULL;

CREATE TABLE mt_meta.automation_run (
    id            uuid PRIMARY KEY,
    automation_id uuid NOT NULL REFERENCES mt_meta.automation (id),
    base_id       uuid NOT NULL,
    status        text NOT NULL CHECK (status IN ('queued', 'running', 'success', 'failed')),
    -- 触发上下文 {type, recordId, fieldId, time, date, viewId, manual}（合同 §4.4）
    trigger       jsonb NOT NULL,
    -- 每一步 {key, type, status, ms, error, detail}；不存输入输出值
    steps         jsonb NOT NULL DEFAULT '[]',
    error         jsonb,
    created_at    timestamptz NOT NULL DEFAULT now(),
    started_at    timestamptz,
    finished_at   timestamptz
);
COMMENT ON TABLE mt_meta.automation_run IS '自动化的运行日志：排队 = 表当队列（FOR UPDATE SKIP LOCKED）。保留 30 天。';
CREATE INDEX automation_run_log_idx ON mt_meta.automation_run (automation_id, created_at DESC, id DESC);
CREATE INDEX automation_run_queue_idx ON mt_meta.automation_run (created_at, id) WHERE status IN ('queued', 'running');
CREATE INDEX automation_run_time_idx ON mt_meta.automation_run (created_at);

-- 相对日期提醒的去重键：同一条记录、同一天只触发一次
CREATE TABLE mt_meta.automation_fired (
    automation_id uuid NOT NULL REFERENCES mt_meta.automation (id),
    record_id     uuid NOT NULL,
    fire_key      text NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (automation_id, record_id, fire_key)
);
CREATE INDEX automation_fired_time_idx ON mt_meta.automation_fired (created_at);

-- 站内通知：send_notification 步骤写的，每个收件人一行（合同 §6，接口随 M3-D）
CREATE TABLE mt_meta.notification (
    id            uuid PRIMARY KEY,
    user_id       uuid NOT NULL,
    base_id       uuid NOT NULL REFERENCES mt_meta.base (id),
    automation_id uuid,
    run_id        uuid,
    title         text NOT NULL,
    body          text,
    -- 点回那条记录用
    table_id      uuid,
    record_id     uuid,
    read_at       timestamptz,
    created_at    timestamptz NOT NULL DEFAULT now()
);
COMMENT ON TABLE mt_meta.notification IS '站内通知，每个收件人一行。';
CREATE INDEX notification_inbox_idx ON mt_meta.notification (user_id, created_at DESC, id DESC);
CREATE INDEX notification_unread_idx ON mt_meta.notification (user_id) WHERE read_at IS NULL;

-- ══ 扇出 ══
-- 给每条「记录类触发器」的已发布自动化生成一条候选运行，与事件落表同一事务（不丢事件）。
-- 只看表 + 类型 + 监听字段这种便宜的条件；condition 由 drain 在 Rust 里按 after / before 求值后删掉不满足的候选。
-- 自动化写入（actor_kind = automation）与系统连带修改（is_cascade）一律不看：防环地基。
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

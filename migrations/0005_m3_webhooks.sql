-- 0005 · M3「能自动」第二步：出站 Webhook 与投递日志（说明书 §2.11.3；合同 API-M3 §3）。
--
-- Webhook 是挂在表上的一条轻量通道：表里每来一条事件（change_event，与事件流同一来源），
-- 就给每个「启用且匹配」的 Webhook 生成一条待投递记录，由 worker 异步发出去。
--
--   change_event ──mt_meta.fan_out_webhooks()（与事件落表同一事务）──▶ webhook_delivery（pending）
--                                                                        │ worker：渲染 → 发送 → 写结果
--                                                                        ▼
--                                                              success | failed | skipped
--
-- 同一事务生成投递记录 = 不丢事件；「发出去但结果没写回就挂了」会重发（至少一次），接收方按 X-Mt-Delivery 去重。
-- payload 在生成时就定格成最终 JSON：之后字段改名、记录再改都不影响这一条；模板在发送时再套。

CREATE TABLE mt_meta.webhook (
    id              uuid PRIMARY KEY,
    table_id        uuid NOT NULL REFERENCES mt_meta.table_def (id),
    name            text NOT NULL,
    -- 关心哪些 op；非空、⊆ {insert, update, delete}
    ops             text[] NOT NULL DEFAULT '{insert,update,delete}',
    -- 触发字段白名单：NULL = 任何字段变化都发；否则「本次变化的字段」至少一个在名单里才发
    field_ids       uuid[],
    url             text NOT NULL,
    method          text NOT NULL DEFAULT 'POST',
    headers         jsonb NOT NULL DEFAULT '{}',
    -- NULL = 默认载荷（合同 §3.2）
    body_template   text,
    -- HMAC-SHA256 签名密钥；只写不读（接口只回 has_secret）
    secret          text,
    retries         integer NOT NULL DEFAULT 3,
    active          boolean NOT NULL DEFAULT true,
    created_by      uuid,
    created_at      timestamptz NOT NULL,
    updated_at      timestamptz NOT NULL,
    deleted_at      timestamptz,
    CONSTRAINT webhook_method CHECK (method IN ('POST', 'PUT', 'PATCH')),
    CONSTRAINT webhook_retries CHECK (retries BETWEEN 0 AND 5),
    CONSTRAINT webhook_ops CHECK (cardinality(ops) > 0
                                 AND ops <@ ARRAY['insert', 'update', 'delete']::text[])
);

-- 同一张表里不重名（仅未删除行；软删后允许重名）
CREATE UNIQUE INDEX webhook_name_uq ON mt_meta.webhook (table_id, name) WHERE deleted_at IS NULL;
-- fan-out 只看「这张表上启用的」
CREATE INDEX webhook_table_idx ON mt_meta.webhook (table_id) WHERE deleted_at IS NULL AND active;

CREATE TABLE mt_meta.webhook_delivery (
    id               uuid PRIMARY KEY,
    webhook_id       uuid NOT NULL REFERENCES mt_meta.webhook (id) ON DELETE CASCADE,
    -- 事件流只留 7 天：事件被清掉后日志仍可查，只是 event_id 变空
    event_id         uuid REFERENCES mt_meta.change_event (id) ON DELETE SET NULL,
    record_id        uuid,
    -- NULL = 「发送测试」产生的
    op               text,
    -- 发出去的默认载荷 / 模板的输入（合同 §3.2）
    payload          jsonb NOT NULL,
    -- pending → sending → success | failed；skipped = Webhook 已停用 / 删除
    status           text NOT NULL DEFAULT 'pending',
    -- 每次真正尝试发送 +1（含失败）
    attempts         integer NOT NULL DEFAULT 0,
    -- 实际发出的请求 { method, url, headers, body }（不含签名头与自动加的头）
    request          jsonb,
    response_status  integer,
    -- 只留前 2 KB
    response_body    text,
    error            text,
    ms               integer,
    next_attempt_at  timestamptz NOT NULL,
    -- sending 的认领时间：超过 2 分钟还没结果的，视为发送方挂了，退回 pending
    claimed_at       timestamptz,
    created_at       timestamptz NOT NULL,
    finished_at      timestamptz,
    CONSTRAINT webhook_delivery_status CHECK (status IN ('pending', 'sending', 'success', 'failed', 'skipped'))
);

-- 投递日志按 Webhook 倒序翻页
CREATE INDEX webhook_delivery_log_idx ON mt_meta.webhook_delivery (webhook_id, created_at DESC, id DESC);
-- worker 找「到点的待发」
CREATE INDEX webhook_delivery_due_idx ON mt_meta.webhook_delivery (status, next_attempt_at);
-- 保留期清理
CREATE INDEX webhook_delivery_time_idx ON mt_meta.webhook_delivery (created_at);

-- ══ 事件 → 投递记录（drain 在事件落表的同一个事务里调用）══
-- 匹配规则只写在这一处：同表、启用、未删除、ops 包含这条 op、字段白名单为空或与变化字段有交集。
-- occurredAt 用毫秒 RFC3339 UTC，与接口其它时间戳一致。
CREATE FUNCTION mt_meta.fan_out_webhooks(p_event_ids uuid[]) RETURNS integer
LANGUAGE sql AS $$
    WITH src AS (
        SELECT e.id AS event_id, e.table_id, e.record_id, e.op, e.actor_id, e.actor_kind,
               e.changed_field_ids, e.before, e.after, e.occurred_at, td.name AS table_name
        FROM mt_meta.change_event e
        JOIN mt_meta.table_def td ON td.id = e.table_id
        WHERE e.id = ANY (p_event_ids)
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

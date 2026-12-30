-- 0039 · X2 公开表单回执：访客回执邮件队列（实施方案 05 · X2，合同 docs/API-M2.md §2.6、API-M4 §6）。
--
-- mt_meta.form_receipt  一次成功提交最多一封：(record_id, purpose) 唯一，重复入队直接忽略。
--                       队列里不存邮箱地址——发送时按 (table_id, record_id, field_id) 回读记录里填写者
--                       留下的邮箱；记录删了 / 表单不再配回执 → 永久失败。正文固定，不带任何访客填写的内容。
--                       重试与外发队列同策略：可重试错误指数退避、最多 5 次。
--                       限频：每张表单每小时最多 30 封，超了不入队，但提交照常成功。

CREATE TABLE mt_meta.form_receipt (
    id              uuid        PRIMARY KEY,
    -- mt_data.record 不建外键（与 notification.record_id 一致）
    record_id       uuid        NOT NULL,
    table_id        uuid        NOT NULL REFERENCES mt_meta.table_def(id) ON DELETE CASCADE,
    -- 回执邮箱字段
    field_id        uuid        NOT NULL,
    view_id         uuid        NOT NULL REFERENCES mt_meta.view_def(id) ON DELETE CASCADE,
    base_id         uuid        NOT NULL REFERENCES mt_meta.base(id) ON DELETE CASCADE,
    purpose         text        NOT NULL CHECK (purpose IN ('submission_receipt')),
    status          text        NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'sending', 'sent', 'failed')),
    attempts        integer     NOT NULL DEFAULT 0,
    next_attempt_at timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    error           text,
    created_at      timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    finished_at     timestamptz,
    updated_at      timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    UNIQUE (record_id, purpose)
);

COMMENT ON TABLE mt_meta.form_receipt IS 'X2 表单回执队列：一次成功提交最多一封；不存邮箱地址，发送时按记录回读；正文固定。';

-- 认领到点的
CREATE INDEX form_receipt_queue_idx ON mt_meta.form_receipt (next_attempt_at, created_at) WHERE status IN ('queued', 'sending');
-- 限频：按表单数最近一小时
CREATE INDEX form_receipt_view_created_idx ON mt_meta.form_receipt (view_id, created_at);

-- T2：外发通知使用独立队列。自动化步骤只入队，不等待 SMTP / 群机器人。
CREATE TABLE mt_meta.notification_delivery (
    id uuid PRIMARY KEY,
    run_id uuid NOT NULL REFERENCES mt_meta.automation_run (id) ON DELETE CASCADE,
    base_id uuid NOT NULL REFERENCES mt_meta.base (id) ON DELETE CASCADE,
    step_path text NOT NULL,
    channel text NOT NULL CHECK (channel IN ('email', 'dingtalk', 'wecom')),
    recipient_key text NOT NULL,
    recipient_id uuid,
    title text NOT NULL,
    body text,
    status text NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'sending', 'sent', 'failed')),
    attempts integer NOT NULL DEFAULT 0,
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    error text,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (run_id, step_path, channel, recipient_key)
);
CREATE INDEX notification_delivery_queue_idx
    ON mt_meta.notification_delivery (next_attempt_at, created_at)
    WHERE status IN ('queued', 'sending');
CREATE INDEX notification_delivery_run_idx
    ON mt_meta.notification_delivery (run_id, created_at, id);

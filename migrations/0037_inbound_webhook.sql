-- 0037 · T3 入站 Webhook：端点表 + 收件去重表（实施方案 04 · T3，合同 docs/API-M12.md）。
--
-- mt_meta.hook_endpoint  一个自动化最多一个端点。凭据只存摘要：bearer 模式存 token 的 SHA-256，
--                        signature 模式存密钥的 AES-256-GCM 密文（enc1:…，由应用用模型根密钥封），
--                        明文只在创建 / 轮换的响应里出现一次。输入字段是发布时的快照：收件只认这份。
-- mt_meta.hook_receipt    收件去重：(endpoint_id, event_id) 唯一。同一事务里写收件 + 入队，所以
--                        「受理 = 入队」不会一个成一个不成。保留到 expires_at（默认 7 天，盖过发送端重试窗口）。
-- mt_data.record         新建记录可带来源事件号：同一事件、同一步骤只写一条（worker 重试不重复建草稿）。

CREATE TABLE mt_meta.hook_endpoint (
    id              uuid        PRIMARY KEY,
    automation_id   uuid        NOT NULL REFERENCES mt_meta.automation(id) ON DELETE CASCADE,
    base_id         uuid        NOT NULL REFERENCES mt_meta.base(id) ON DELETE CASCADE,
    -- bearer | signature
    mode            text        NOT NULL CHECK (mode IN ('bearer', 'signature')),
    -- bearer: token 的 sha256 十六进制；signature: 密钥的 sha256（只为撤销时比对，不用于验签）
    credential_hash text        NOT NULL,
    -- signature 模式：密钥密文（enc1:…）；bearer 模式为空
    secret_enc      text,
    -- 发布时的输入字段快照 [{name, type, required, maxLength}]
    fields          jsonb       NOT NULL DEFAULT '[]'::jsonb,
    retention_days  integer     NOT NULL DEFAULT 7 CHECK (retention_days BETWEEN 1 AND 90),
    status          text        NOT NULL DEFAULT 'enabled' CHECK (status IN ('enabled', 'disabled')),
    -- 每次换凭据 +1
    version         bigint      NOT NULL DEFAULT 1 CHECK (version > 0),
    created_by      uuid        NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    updated_at      timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    rotated_at      timestamptz,
    disabled_at     timestamptz
);
COMMENT ON TABLE mt_meta.hook_endpoint IS 'T3 入站 Webhook 端点：一个自动化最多一个；凭据只存摘要 / 密文，明文只在创建或轮换时返回一次。';
CREATE UNIQUE INDEX hook_endpoint_automation_unique ON mt_meta.hook_endpoint (automation_id);
CREATE INDEX hook_endpoint_base_idx ON mt_meta.hook_endpoint (base_id);

CREATE TABLE mt_meta.hook_receipt (
    endpoint_id     uuid        NOT NULL REFERENCES mt_meta.hook_endpoint(id) ON DELETE CASCADE,
    -- 发送端给的事件号
    event_id        text        NOT NULL CHECK (event_id <> ''),
    -- 原始请求体的 sha256：同号异内容 → 409
    body_hash       text        NOT NULL,
    -- 受理号：对外只给这个
    receipt_no      uuid        NOT NULL,
    -- 受理时入队的运行；运行被清理后置空
    run_id          uuid        REFERENCES mt_meta.automation_run(id) ON DELETE SET NULL,
    -- 最小输入：只含声明的字段，不含原始请求体
    input           jsonb       NOT NULL DEFAULT '{}'::jsonb,
    accepted_at     timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    -- 过了就删：要盖过发送端的重试窗口
    expires_at      timestamptz NOT NULL,
    PRIMARY KEY (endpoint_id, event_id)
);
COMMENT ON TABLE mt_meta.hook_receipt IS 'T3 入站收件去重：同端点同事件号只受理一次；同事务入队。保留到 expires_at，不存原始请求体。';
CREATE INDEX hook_receipt_expires_idx ON mt_meta.hook_receipt (expires_at);
CREATE INDEX hook_receipt_run_idx ON mt_meta.hook_receipt (run_id) WHERE run_id IS NOT NULL;

-- 自动化为入站事件新建记录时带上来源：同一事件、同一步骤在同一张表只建一条（部分唯一索引）。
ALTER TABLE mt_data.record ADD COLUMN source_event_id  text;
ALTER TABLE mt_data.record ADD COLUMN source_step_key  text;
CREATE UNIQUE INDEX record_source_event_unique ON mt_data.record (table_id, source_event_id, source_step_key)
    WHERE source_event_id IS NOT NULL;

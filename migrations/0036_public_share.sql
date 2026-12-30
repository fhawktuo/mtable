-- S1：视图公开链接（合同 docs/API-M11.md）。一条链接 = 一个视图 + 一组授权字段 + 发布时的筛选 / 范围快照。
-- token 只存摘要（SHA-256），原文仅创建 / 轮换时返回一次；密码存 argon2id 哈希。
-- 轮换 = version+1 并换 token 摘要：旧授权是用旧摘要签的，自然失效；撤销只打时间戳，行保留供审计对照。
CREATE TABLE mt_meta.public_share (
    id            uuid        PRIMARY KEY,
    kind          text        NOT NULL DEFAULT 'view' CHECK (kind IN ('view')),
    target_id     uuid        NOT NULL REFERENCES mt_meta.view_def (id) ON DELETE CASCADE,
    created_by    uuid        NOT NULL,
    field_ids     jsonb       NOT NULL,
    filter        jsonb,
    scope         jsonb,
    token_hash    text        NOT NULL,
    password_hash text,
    expires_at    timestamptz,
    revoked_at    timestamptz,
    version       bigint      NOT NULL DEFAULT 1 CHECK (version > 0),
    created_at    timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    updated_at    timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    CONSTRAINT public_share_token_unique UNIQUE (token_hash)
);
CREATE INDEX public_share_target_idx ON mt_meta.public_share (target_id) WHERE revoked_at IS NULL;
COMMENT ON TABLE mt_meta.public_share IS 'S1 视图公开链接：授权字段白名单、发布时筛选与范围快照、token 摘要、密码哈希、有效期与撤销。';
COMMENT ON COLUMN mt_meta.public_share.field_ids IS '授权公开的字段 id 数组（发布后新增字段不自动公开）。';
COMMENT ON COLUMN mt_meta.public_share.filter IS '发布时视图保存的筛选快照（FilterGroup JSON），访客只能在此基础上收窄。';
COMMENT ON COLUMN mt_meta.public_share.scope IS '发布人当时的 Scope 快照（行列权限）；访客范围 = 快照 AND 发布人当前范围。';
COMMENT ON COLUMN mt_meta.public_share.token_hash IS 'token 的 SHA-256 十六进制摘要；也是短期授权的 HMAC 密钥。';
COMMENT ON COLUMN mt_meta.public_share.version IS '每次轮换 +1；授权里带版本，轮换后旧授权作废。';

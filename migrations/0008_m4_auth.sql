-- 0008 · M4「能协作」第一步：身份与会话（合同 docs/API-M4.md §1、§2）。
--
-- M1–M3 没有登录：所有读写都算在引导写入的默认 owner 头上（app_user 里那一行没有邮箱、没有密码）。
-- 从这一版起请求要带凭据：会话（Cookie）或个人令牌（Bearer）。库里只存两者的 SHA-256 摘要。
--
-- app_user 和 workspace_member 是 0002 建的，这里的列已经够用：
--   password_hash 为空 = 还没设置登录（/auth/status 的 setupRequired 据此判断）。

CREATE TABLE mt_meta.session (
    id                  uuid        PRIMARY KEY,
    user_id             uuid        NOT NULL REFERENCES mt_meta.app_user (id),
    token_hash          text        NOT NULL,
    created_at          timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    last_seen_at        timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    -- 闲置过期：每次使用往后推（最多 5 分钟写一次库）
    expires_at          timestamptz NOT NULL,
    -- 绝对期限：登录时定死，不往后推
    absolute_expires_at timestamptz NOT NULL,
    ip                  text,
    user_agent          text,
    revoked_at          timestamptz,
    CONSTRAINT session_token_unique UNIQUE (token_hash)
);
CREATE INDEX session_user_idx ON mt_meta.session (user_id);

CREATE TABLE mt_meta.api_token (
    id          uuid        PRIMARY KEY,
    user_id     uuid        NOT NULL REFERENCES mt_meta.app_user (id),
    name        text        NOT NULL,
    token_hash  text        NOT NULL,
    -- 'read' 或 'read' + 'write'
    scopes      text[]      NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    last_used_at timestamptz,
    expires_at  timestamptz NOT NULL,
    revoked_at  timestamptz,
    CONSTRAINT api_token_token_unique UNIQUE (token_hash)
);
CREATE INDEX api_token_user_idx ON mt_meta.api_token (user_id);

-- 邀请：一条链接。M4-B 读写；表先建好，和会话、令牌同一版。
CREATE TABLE mt_meta.invite (
    id           uuid        PRIMARY KEY,
    workspace_id uuid        NOT NULL REFERENCES mt_meta.workspace (id),
    role         text        NOT NULL CHECK (role IN ('admin', 'editor', 'commenter', 'viewer')),
    email        text,
    token_hash   text        NOT NULL,
    created_by   uuid,
    created_at   timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    expires_at   timestamptz NOT NULL,
    accepted_at  timestamptz,
    accepted_by  uuid,
    revoked_at   timestamptz,
    -- rotate：旧的那条作废的时刻
    rotated_at   timestamptz,
    CONSTRAINT invite_token_unique UNIQUE (token_hash)
);
CREATE INDEX invite_workspace_idx ON mt_meta.invite (workspace_id, created_at);

COMMENT ON TABLE mt_meta.session IS '登录会话。Cookie mt_session 的 SHA-256 摘要查这张表；撤销 / 过期后不再认。';
COMMENT ON TABLE mt_meta.api_token IS '个人令牌（脚本用）。能力上限 editor，受 scopes 限制。';
COMMENT ON TABLE mt_meta.invite IS '加入空间的邀请链接。库里只存令牌摘要，明文只在创建 / rotate 时出现一次。';

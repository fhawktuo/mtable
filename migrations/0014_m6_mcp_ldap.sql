-- 0014 · M6「能接」：MCP key 与目录登录（合同 docs/API-M6.md §1.8、§2.5）
--
-- MCP：一个 key 绑一个 Base。库里只存 SHA-256 摘要，明文只在创建时出现一次。
--      认证只发生在 POST /api/v1/mcp；拿它调别的接口一律当没带凭据（mt-auth 的 parse_bearer 只认 mt_ 前缀）。
-- 目录登录：app_user 多记「账号来源」与绑定的 DN；既有账号全是 local，不用回填。

CREATE TABLE mt_meta.mcp_token (
    id           uuid        PRIMARY KEY,
    base_id      uuid        NOT NULL REFERENCES mt_meta.base (id),
    user_id      uuid        NOT NULL REFERENCES mt_meta.app_user (id),
    name         text        NOT NULL,
    token_hash   text        NOT NULL,
    -- 'read' 或 'read' + 'write'（与个人令牌同一套规矩）
    scopes       text[]      NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    last_used_at timestamptz,
    expires_at   timestamptz NOT NULL,
    revoked_at   timestamptz,
    CONSTRAINT mcp_token_token_unique UNIQUE (token_hash)
);
COMMENT ON TABLE mt_meta.mcp_token IS 'MCP key：一个 key 只能操作它绑定的那一个 Base。库里只存 SHA-256 摘要。';
COMMENT ON COLUMN mt_meta.mcp_token.user_id IS '创建人：key 的能力上限 = min(创建人当前角色, editor)，写操作也记在它头上';
COMMENT ON COLUMN mt_meta.mcp_token.scopes IS 'read 只能读；read + write 才能建 / 改 / 删记录';
CREATE INDEX mcp_token_base_idx ON mt_meta.mcp_token (base_id);
-- 一个 Base 的未撤销 key 数（上限 20，接口层判）
CREATE INDEX mcp_token_live_idx ON mt_meta.mcp_token (base_id) WHERE revoked_at IS NULL;

-- 操作者种类多一种：通过 MCP 写的数据算「智能体」。
-- 只放开 CHECK，不改触发器：mt.actor_kind 原样透传，'mcp' 落在缓冲与事件里。
ALTER TABLE mt_meta.record_revision DROP CONSTRAINT record_revision_actor_kind_check;
ALTER TABLE mt_meta.record_revision
    ADD CONSTRAINT record_revision_actor_kind_check
    CHECK (actor_kind IN ('user', 'public_form', 'automation', 'system', 'mcp'));

ALTER TABLE mt_meta.change_event DROP CONSTRAINT change_event_actor_kind_check;
ALTER TABLE mt_meta.change_event
    ADD CONSTRAINT change_event_actor_kind_check
    CHECK (actor_kind IN ('user', 'public_form', 'automation', 'system', 'mcp'));

-- 目录登录：账号来源与绑定的 DN。
ALTER TABLE mt_meta.app_user
    ADD COLUMN source  text NOT NULL DEFAULT 'local' CHECK (source IN ('local', 'ldap')),
    ADD COLUMN ldap_dn text;
-- 一个 DN 只绑一个账号；解绑后可以再绑
CREATE UNIQUE INDEX app_user_ldap_dn_unique ON mt_meta.app_user (ldap_dn) WHERE ldap_dn IS NOT NULL;
COMMENT ON COLUMN mt_meta.app_user.source  IS '账号来源：local = 有本地密码；ldap = 密码在目录里，本地改不了';
COMMENT ON COLUMN mt_meta.app_user.ldap_dn IS '绑定的目录 DN；LDAP 登录按邮箱找到账号后写入，用来排查「这个人是目录里的谁」';

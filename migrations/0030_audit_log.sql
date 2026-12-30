-- 0030：Base 级操作日志 audit_log（方案 docs/审计日志与防篡改方案.md "6）。
-- 谁在什么来源下对什么做了什么。行由应用在业务事务里写（mt_db::audit::log），
-- 入链靠触发器——和另外四张日志表同一套链、同一套校验。
-- 只许追加：不许改、不许 TRUNCATE；DELETE 到 P4 归档接上后再禁（和其它日志表一致）。
-- 这张表不设保留期：条目少，而且是「谁干了什么」的唯一出处。

CREATE TABLE mt_meta.audit_log (
    id          uuid PRIMARY KEY,                       -- UUIDv7
    created_at  timestamptz(3) NOT NULL DEFAULT date_trunc('milliseconds', now()),
    base_id     uuid,                                  -- 系统级操作为空（系统设置、成员、登录）
    actor_id    uuid,                                  -- 登录失败等不知道是谁时为空
    actor_kind  text NOT NULL,                         -- user | system | automation | public_form
    action      text NOT NULL,                         -- 词表见方案 "6.2
    target_type text NOT NULL,
    target_id   uuid,                                  -- 设置项等没有 uuid 时为空
    target_name text,                                  -- 当时的名字快照
    before      jsonb,                                 -- 只记变化的键；密钥只记路径
    after       jsonb,
    source      jsonb,                                 -- {ip, userAgent, requestId, mcpKeyId?}
    request_id  text
);
CREATE INDEX audit_log_time_idx  ON mt_meta.audit_log (created_at DESC, id DESC);
CREATE INDEX audit_log_base_idx  ON mt_meta.audit_log (base_id, created_at DESC, id DESC);
CREATE INDEX audit_log_actor_idx ON mt_meta.audit_log (actor_id, created_at DESC);

-- 规范化（算法 1）：显式列清单，时间定 UTC。校验与触发器用的是同一个函数。
CREATE OR REPLACE FUNCTION mt_meta.audit_canonical_audit_log_v1(r mt_meta.audit_log)
RETURNS jsonb LANGUAGE sql STABLE SET timezone = 'UTC' AS $$
    SELECT jsonb_build_object(
        'id', r.id, 'createdAt', to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'baseId', r.base_id, 'actorId', r.actor_id, 'actorKind', r.actor_kind,
        'action', r.action, 'targetType', r.target_type, 'targetId', r.target_id, 'targetName', r.target_name,
        'before', r.before, 'after', r.after, 'source', r.source, 'requestId', r.request_id);
$$;

CREATE OR REPLACE FUNCTION mt_meta.audit_on_audit_log() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    r mt_meta.audit_log;
BEGIN
    r := NEW;
    PERFORM mt_meta.audit_chain_append('audit_log', r.id, 1, mt_meta.audit_canonical_audit_log_v1(r));
    RETURN NULL;
END;
$$;
CREATE TRIGGER audit_chain_audit_log AFTER INSERT ON mt_meta.audit_log
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_on_audit_log();

-- 只许追加（方案 "8）
CREATE TRIGGER audit_log_no_update BEFORE UPDATE ON mt_meta.audit_log
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER audit_log_no_truncate BEFORE TRUNCATE ON mt_meta.audit_log
    FOR EACH STATEMENT EXECUTE FUNCTION mt_meta.audit_forbid_change();

-- 链头：空链也算一条链。守卫只认 push 用的那个事务标记。
DO $$
BEGIN
    PERFORM set_config('mt.audit_append', 'on', true);
    INSERT INTO mt_meta.audit_chain_head (chain) VALUES ('audit_log') ON CONFLICT DO NOTHING;
END;
$$;

COMMENT ON TABLE mt_meta.audit_log IS '操作日志（方案 "6）：谁在什么来源下对什么做了什么。只许追加；每行进 audit_log 链。';
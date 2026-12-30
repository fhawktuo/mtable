-- 0028 · 审计链：日志表逐行哈希链 + 只许追加（方案 docs/审计日志与防篡改方案.md §4、§8）。

-- 每张日志表的每一行进一条哈希链：改任何一行、删任何一行、插一行假的，校验都能指出断在哪一条。
-- 链本身挡不住有数据库写权限的人重算整条链——那要靠把链头哈希写到数据库之外的「锚点」（§5，P2）。
--
--   日志表 ──AFTER INSERT 触发器──▶ audit_chain_append(链名, 行 id, algo, 规范化(行))
--                                        │ FOR UPDATE 链头 → seq+1 → 写链行(prev_hash/hash) → 更新链头
--                                        ▼
--                     mt_meta.audit_chain（永不改、永不删）+ audit_chain_head（每链一行）
--
-- 四条链：record_revision（连 _field 明细一起算）、app_setting_log、mcp_call、llm_call。
-- audit_log（Base 级操作日志）到 0030 用同一套入链。
--
-- 几个有意的决定：
--   1. 链放独立表而不是给日志表加列（方案 D2）：日志行被保留期清掉后链行还在，校验才分得清
--      「按期清理」（链行早于保留期）、「显式释放」（回收站彻底删除，入链一条 release）和
--      「记录不见了」（别的都不是——红的）。
--   2. 规范化 = 显式列清单的 jsonb，带版本号 algo（D4）：以后日志表加列就新建 v2 给新行用，
--      旧行仍按 v1 校验。写入和校验用同一个 SQL 函数，不会两边算法不一致。
--   3. record_revision 用延迟约束触发器（D3）：字段明细在同事务里后插，提交时才看得见全貌。
--   4. timestamptz 进哈希的文本一律 UTC（函数 SET timezone = 'UTC'；链行时间用 to_char 定格式)。
--   5. llm_call 的 overridden / final_value 不进哈希：用户在核对页改了那一格会 UPDATE 这两列
--      （crates/mt-db/src/llm_calls.rs override），是合法的事后标注；标注动作本身进 audit_log（P3）。
--   6. 日志表「禁改」现在就加（D9），「禁删」等 P4 归档到位后再加——现在保留期清理和回收站彻底删除
--      都要删日志行。

-- ───────────── 1. 表 ─────────────

CREATE TABLE mt_meta.audit_chain_head (
    chain       text PRIMARY KEY,
    seq         bigint NOT NULL DEFAULT 0,
    hash        bytea NOT NULL DEFAULT '\x00'::bytea,   -- 创世：空哈希的前身是一个 0x00
    updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE mt_meta.audit_chain (
    chain       text NOT NULL,
    seq         bigint NOT NULL,                        -- 每条链从 1 起连续
    row_id      uuid NOT NULL,                          -- 日志行 id；release 行 = 被释放的那行 id
    kind        text NOT NULL CHECK (kind IN ('row', 'release')),
    algo        smallint NOT NULL,                      -- 规范化版本；release 行为 0
    row_hash    bytea,                                  -- sha256(规范化文本)；release 行为空
    prev_hash   bytea NOT NULL,                         -- 上一条链行的 hash
    hash        bytea NOT NULL,                         -- audit_link_hash(...)
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (chain, seq),
    UNIQUE (chain, row_id, kind)
);

-- 锚点：所有链头打包后的哈希，由 worker 定期写一行并发布到数据库之外（§5，P2）。链表在这里，P1 先建表。
CREATE TABLE mt_meta.audit_anchor (
    seq         bigserial PRIMARY KEY,
    heads       jsonb NOT NULL,                         -- {链名: {seq, hash}}
    prev_hash   bytea NOT NULL,                         -- 上一个锚点的 hash
    hash        bytea NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    published   jsonb NOT NULL DEFAULT '[]'::jsonb,      -- [{sink, at, key}]
    archives    jsonb NOT NULL DEFAULT '[]'::jsonb       -- [{chain, batchId, key, rows}]（§7，P4）
);

-- ───────────── 2. 哈希与入链 ─────────────

-- 链行哈希 = sha256(前身 ‖ 链名 ‖ kind ‖ 行 id ‖ algo ‖ 行哈希 ‖ 时间)，文本用 | 隔开、时间定 UTC 毫秒。
-- 写入和校验都调这一个函数。
CREATE OR REPLACE FUNCTION mt_meta.audit_link_hash(
    p_prev bytea, p_chain text, p_kind text, p_row uuid, p_algo integer, p_row_hash bytea, p_at timestamptz
) RETURNS bytea LANGUAGE sql IMMUTABLE AS $$
    SELECT sha256(convert_to(
        encode(p_prev, 'hex') || '|' || p_chain || '|' || p_kind || '|' || p_row::text || '|' || p_algo::text || '|'
        || coalesce(encode(p_row_hash, 'hex'), '') || '|'
        || to_char(p_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
        'UTF8'));
$$;

-- 往链尾追加一条。幂等：同一 (链, 行, kind) 已入过链就什么都不做。
-- set_config 第三个参数 true = 只在本事务内有效，链头表的守卫触发器靠它放行。
CREATE OR REPLACE FUNCTION mt_meta.audit_chain_push(
    p_chain text, p_kind text, p_row uuid, p_algo integer, p_canonical jsonb
) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, mt_meta SET timezone = 'UTC' AS $$
DECLARE
    v_prev     bytea;
    v_seq      bigint;
    v_row_hash bytea := NULL;
    v_hash     bytea;
    v_at       timestamptz := now();
BEGIN
    IF EXISTS (SELECT 1 FROM mt_meta.audit_chain
               WHERE chain = p_chain AND row_id = p_row AND kind = p_kind) THEN
        RETURN;
    END IF;
    IF p_kind = 'release' AND NOT EXISTS (SELECT 1 FROM mt_meta.audit_chain
                                          WHERE chain = p_chain AND row_id = p_row AND kind = 'row') THEN
        RETURN;                                          -- 没入过链的行没什么可释放
    END IF;
    PERFORM set_config('mt.audit_append', 'on', true);
    INSERT INTO mt_meta.audit_chain_head (chain) VALUES (p_chain) ON CONFLICT DO NOTHING;
    SELECT seq, hash INTO v_seq, v_prev FROM mt_meta.audit_chain_head WHERE chain = p_chain FOR UPDATE;
    IF p_kind = 'row' THEN
        v_row_hash := sha256(convert_to(p_canonical::text, 'UTF8'));
    END IF;
    v_seq := v_seq + 1;
    v_hash := mt_meta.audit_link_hash(v_prev, p_chain, p_kind, p_row, p_algo, v_row_hash, v_at);
    INSERT INTO mt_meta.audit_chain (chain, seq, row_id, kind, algo, row_hash, prev_hash, hash, created_at)
    VALUES (p_chain, v_seq, p_row, p_kind, p_algo, v_row_hash, v_prev, v_hash, v_at);
    UPDATE mt_meta.audit_chain_head SET seq = v_seq, hash = v_hash, updated_at = v_at WHERE chain = p_chain;
END;
$$;

-- 触发器用：日志行入链。
CREATE OR REPLACE FUNCTION mt_meta.audit_chain_append(p_chain text, p_row uuid, p_algo integer, p_canonical jsonb)
RETURNS void LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, mt_meta
AS $$ SELECT mt_meta.audit_chain_push(p_chain, 'row', p_row, p_algo, p_canonical); $$;

-- 日志行要被显式删掉（回收站彻底删除）之前调用：每个 id 入链一条 release，校验时算 RELEASED 而不是 ROW_MISSING。
CREATE OR REPLACE FUNCTION mt_meta.audit_chain_release_rows(p_chain text, p_rows uuid[])
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, mt_meta SET timezone = 'UTC' AS $$
DECLARE
    r uuid;
BEGIN
    FOREACH r IN ARRAY p_rows LOOP
        PERFORM mt_meta.audit_chain_push(p_chain, 'release', r, 0, NULL);
    END LOOP;
END;
$$;

-- ───────────── 3. 规范化 v1 ─────────────
-- 每个函数把一行变成一串确定的文本：显式列清单、时间定 UTC 微秒、明细按固定顺序聚合。改列清单 = 新建 v2。

CREATE OR REPLACE FUNCTION mt_meta.audit_canonical_record_revision_v1(r mt_meta.record_revision)
RETURNS jsonb LANGUAGE sql STABLE SET timezone = 'UTC' AS $$
    SELECT jsonb_build_object(
        'id', r.id, 'tableId', r.table_id, 'recordId', r.record_id, 'op', r.op, 'version', r.version,
        'actorId', r.actor_id, 'actorKind', r.actor_kind, 'isCascade', r.is_cascade, 'bulkId', r.bulk_id,
        'occurredAt', to_char(r.occurred_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'fields', coalesce((
            SELECT jsonb_agg(jsonb_build_object(
                       'fieldId', f.field_id, 'fieldName', f.field_name, 'fieldType', f.field_type,
                       'position', f.position, 'before', f.before, 'after', f.after,
                       'beforeDisplay', f.before_display, 'afterDisplay', f.after_display)
                   ORDER BY f.position, f.field_id)
            FROM mt_meta.record_revision_field f WHERE f.revision_id = r.id
        ), '[]'::jsonb));
$$;

ALTER TABLE mt_meta.app_setting_log ADD COLUMN id uuid NOT NULL DEFAULT gen_random_uuid();
ALTER TABLE mt_meta.app_setting_log ADD CONSTRAINT app_setting_log_id_key UNIQUE (id);

CREATE OR REPLACE FUNCTION mt_meta.audit_canonical_app_setting_log_v1(r mt_meta.app_setting_log)
RETURNS jsonb LANGUAGE sql STABLE SET timezone = 'UTC' AS $$
    SELECT jsonb_build_object(
        'id', r.id, 'version', r.version, 'changedPaths', to_jsonb(r.changed_paths), 'updatedBy', r.updated_by,
        'createdAt', to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'));
$$;

CREATE OR REPLACE FUNCTION mt_meta.audit_canonical_mcp_call_v1(r mt_meta.mcp_call)
RETURNS jsonb LANGUAGE sql STABLE SET timezone = 'UTC' AS $$
    SELECT jsonb_build_object(
        'id', r.id, 'createdAt', to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'keyId', r.key_id, 'baseId', r.base_id, 'userId', r.user_id, 'tool', r.tool, 'status', r.status,
        'code', r.code, 'ms', r.ms, 'resultBytes', r.result_bytes);
$$;

CREATE OR REPLACE FUNCTION mt_meta.audit_canonical_llm_call_v1(r mt_meta.llm_call)
RETURNS jsonb LANGUAGE sql STABLE SET timezone = 'UTC' AS $$
    SELECT jsonb_build_object(
        'id', r.id, 'createdAt', to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'origin', r.origin, 'runId', r.run_id, 'rowNumber', r.row_number, 'stepId', r.step_id, 'stepName', r.step_name,
        'outputColumn', r.output_column, 'attempt', r.attempt, 'baseId', r.base_id, 'actorId', r.actor_id,
        'connectionId', r.connection_id, 'model', r.model, 'endpointHost', r.endpoint_host, 'responseModel', r.response_model,
        'responseId', r.response_id, 'input', r.input, 'instructions', r.instructions, 'candidates', r.candidates,
        'promptVariant', r.prompt_variant, 'promptVersion', r.prompt_version, 'taskKey', r.task_key, 'status', r.status,
        'httpStatus', r.http_status, 'rawContent', r.raw_content, 'category', r.category, 'categoryPath', r.category_path,
        'errorCode', r.error_code, 'error', r.error, 'latencyMs', r.latency_ms,
        'promptTokens', r.prompt_tokens, 'completionTokens', r.completion_tokens);
$$;

-- ───────────── 4. 入链触发器 ─────────────

CREATE OR REPLACE FUNCTION mt_meta.audit_on_record_revision() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    r mt_meta.record_revision;
BEGIN
    r := NEW;
    PERFORM mt_meta.audit_chain_append('record_revision', r.id, 1, mt_meta.audit_canonical_record_revision_v1(r));
    RETURN NULL;
END;
$$;
-- 延迟到提交：字段明细在同一个事务里晚于表头插入，提交时才算得全。
CREATE CONSTRAINT TRIGGER audit_chain_record_revision AFTER INSERT ON mt_meta.record_revision
DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_on_record_revision();

CREATE OR REPLACE FUNCTION mt_meta.audit_on_app_setting_log() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    r mt_meta.app_setting_log;
BEGIN
    r := NEW;
    PERFORM mt_meta.audit_chain_append('app_setting_log', r.id, 1, mt_meta.audit_canonical_app_setting_log_v1(r));
    RETURN NULL;
END;
$$;
CREATE TRIGGER audit_chain_app_setting_log AFTER INSERT ON mt_meta.app_setting_log
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_on_app_setting_log();

CREATE OR REPLACE FUNCTION mt_meta.audit_on_mcp_call() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    r mt_meta.mcp_call;
BEGIN
    r := NEW;
    PERFORM mt_meta.audit_chain_append('mcp_call', r.id, 1, mt_meta.audit_canonical_mcp_call_v1(r));
    RETURN NULL;
END;
$$;
CREATE TRIGGER audit_chain_mcp_call AFTER INSERT ON mt_meta.mcp_call
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_on_mcp_call();

CREATE OR REPLACE FUNCTION mt_meta.audit_on_llm_call() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    r mt_meta.llm_call;
BEGIN
    r := NEW;
    PERFORM mt_meta.audit_chain_append('llm_call', r.id, 1, mt_meta.audit_canonical_llm_call_v1(r));
    RETURN NULL;
END;
$$;
CREATE TRIGGER audit_chain_llm_call AFTER INSERT ON mt_meta.llm_call
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_on_llm_call();

-- ───────────── 5. 只许追加（方案 §8） ─────────────

CREATE OR REPLACE FUNCTION mt_meta.audit_forbid_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'mt_meta.% 不允许 %：审计数据只许追加', TG_TABLE_NAME, TG_OP
        USING ERRCODE = 'insufficient_privilege';
END;
$$;

-- 链行、锚点：不改不删；链行的插入只能来自 audit_chain_push。
CREATE TRIGGER audit_chain_guard BEFORE INSERT OR UPDATE OR DELETE ON mt_meta.audit_chain
    FOR EACH ROW WHEN (current_setting('mt.audit_append', true) IS DISTINCT FROM 'on')
    EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER audit_anchor_guard BEFORE UPDATE OR DELETE ON mt_meta.audit_anchor
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER audit_chain_head_guard BEFORE INSERT OR UPDATE ON mt_meta.audit_chain_head
    FOR EACH ROW WHEN (current_setting('mt.audit_append', true) IS DISTINCT FROM 'on')
    EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER audit_chain_head_no_delete BEFORE DELETE ON mt_meta.audit_chain_head
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_change();

-- 日志表：不许改（llm_call 只许改 overridden / final_value）。
CREATE TRIGGER record_revision_no_update BEFORE UPDATE ON mt_meta.record_revision
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER record_revision_field_no_update BEFORE UPDATE ON mt_meta.record_revision_field
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER app_setting_log_no_update BEFORE UPDATE ON mt_meta.app_setting_log
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER mcp_call_no_update BEFORE UPDATE ON mt_meta.mcp_call
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_change();

CREATE OR REPLACE FUNCTION mt_meta.audit_guard_llm_call() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF to_jsonb(NEW) - 'overridden' - 'final_value' IS DISTINCT FROM to_jsonb(OLD) - 'overridden' - 'final_value' THEN
        RAISE EXCEPTION 'mt_meta.llm_call 只允许改 overridden / final_value：模型调用日志不许改'
            USING ERRCODE = 'insufficient_privilege';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER llm_call_guard BEFORE UPDATE ON mt_meta.llm_call
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_guard_llm_call();

CREATE TRIGGER audit_chain_no_truncate BEFORE TRUNCATE ON mt_meta.audit_chain
    FOR EACH STATEMENT EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER audit_chain_head_no_truncate BEFORE TRUNCATE ON mt_meta.audit_chain_head
    FOR EACH STATEMENT EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER audit_anchor_no_truncate BEFORE TRUNCATE ON mt_meta.audit_anchor
    FOR EACH STATEMENT EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER record_revision_field_no_truncate BEFORE TRUNCATE ON mt_meta.record_revision_field
    FOR EACH STATEMENT EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER app_setting_log_no_truncate BEFORE TRUNCATE ON mt_meta.app_setting_log
    FOR EACH STATEMENT EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER mcp_call_no_truncate BEFORE TRUNCATE ON mt_meta.mcp_call
    FOR EACH STATEMENT EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER llm_call_no_truncate BEFORE TRUNCATE ON mt_meta.llm_call
    FOR EACH STATEMENT EXECUTE FUNCTION mt_meta.audit_forbid_change();

-- ───────────── 6. 回填 ─────────────
-- 已有的日志行按时间顺序入链。以后再插的行由触发器入链。

DO $$
DECLARE
    r mt_meta.record_revision%ROWTYPE;
    s mt_meta.app_setting_log%ROWTYPE;
    m mt_meta.mcp_call%ROWTYPE;
    l mt_meta.llm_call%ROWTYPE;
BEGIN
    -- 四条链的链头先建好（空链也算一条链）；守卫触发器只认 push 用的同一个事务标记。
    PERFORM set_config('mt.audit_append', 'on', true);
    INSERT INTO mt_meta.audit_chain_head (chain) VALUES
        ('record_revision'), ('app_setting_log'), ('mcp_call'), ('llm_call')
        ON CONFLICT DO NOTHING;
    FOR r IN SELECT * FROM mt_meta.record_revision ORDER BY occurred_at, id LOOP
        PERFORM mt_meta.audit_chain_append('record_revision', r.id, 1, mt_meta.audit_canonical_record_revision_v1(r));
    END LOOP;
    FOR s IN SELECT * FROM mt_meta.app_setting_log ORDER BY version LOOP
        PERFORM mt_meta.audit_chain_append('app_setting_log', s.id, 1, mt_meta.audit_canonical_app_setting_log_v1(s));
    END LOOP;
    FOR m IN SELECT * FROM mt_meta.mcp_call ORDER BY created_at, id LOOP
        PERFORM mt_meta.audit_chain_append('mcp_call', m.id, 1, mt_meta.audit_canonical_mcp_call_v1(m));
    END LOOP;
    FOR l IN SELECT * FROM mt_meta.llm_call ORDER BY created_at, id LOOP
        PERFORM mt_meta.audit_chain_append('llm_call', l.id, 1, mt_meta.audit_canonical_llm_call_v1(l));
    END LOOP;
END;
$$;

COMMENT ON TABLE mt_meta.audit_chain IS '审计链（方案 §4）：日志表每行一条，hash = audit_link_hash(prev, chain, kind, row, algo, row_hash, created_at)。只许追加；链头定期发布到数据库之外做锚点。';
COMMENT ON TABLE mt_meta.audit_anchor IS '审计锚点（方案 §5）：所有链头打包后的哈希。每行对应数据库之外（Object Lock / 钉钉）的一份副本。';
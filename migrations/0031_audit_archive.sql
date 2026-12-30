-- 0031 · 审计归档与收口（方案 docs/审计日志与防篡改方案.md "7、"8）
-- 1. 归档清单 audit_archive：保留期清理把行归档到 WORM 之后记一笔；下一个锚点把清单哈希进去，
--    所以「归档了什么」和「链头是什么」绑在同一个锚点里，桶里那份可以对得上。
-- 2. 日志表禁删：只许删「已经登记 release」的行（回收站彻底删除、保留期清理都先 release 再删）。
--    没登记就删 = 42501。在此之前（0028）靠校验事后发现，现在是事前拒绝。
-- 3. 锚点哈希 v2：含归档清单。没有清单时和 v1 逐字节相同——已有锚点照样能重算。

-- ───────────── 1. 归档清单 ─────────────
CREATE TABLE mt_meta.audit_archive (
    id          uuid PRIMARY KEY,
    chain       text        NOT NULL,                 -- 哪条链的行
    day         date        NOT NULL,                 -- 归档目录按日：archive/{chain}/{yyyy-mm-dd}/{batch}.ndjson
    object_key  text        NOT NULL,                 -- 桶里的键
    sha256      bytea       NOT NULL,                 -- NDJSON 正文的 sha256
    rows        bigint      NOT NULL,
    bytes       bigint      NOT NULL,
    seq_from    bigint      NOT NULL,                 -- 覆盖的链 seq 区间（闭区间）
    seq_to      bigint      NOT NULL,
    created_at  timestamptz(3) NOT NULL DEFAULT date_trunc('milliseconds', now())
);
CREATE INDEX audit_archive_time_idx ON mt_meta.audit_archive (created_at DESC, id DESC);

-- 记一笔归档。和 release / delete 在同一个事务里：归档成功才删，删了必有清单。
CREATE OR REPLACE FUNCTION mt_meta.audit_archive_record(
    p_chain text, p_day date, p_object_key text, p_sha256 bytea,
    p_rows bigint, p_bytes bigint, p_seq_from bigint, p_seq_to bigint)
RETURNS mt_meta.audit_archive LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    v_row mt_meta.audit_archive;
BEGIN
    INSERT INTO mt_meta.audit_archive (id, chain, day, object_key, sha256, rows, bytes, seq_from, seq_to)
    VALUES (gen_random_uuid(), p_chain, p_day, p_object_key, p_sha256, p_rows, p_bytes, p_seq_from, p_seq_to)
    RETURNING * INTO v_row;
    RETURN v_row;
END;
$$;

CREATE TRIGGER audit_archive_no_change BEFORE UPDATE OR DELETE ON mt_meta.audit_archive
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_change();
CREATE TRIGGER audit_archive_no_truncate BEFORE TRUNCATE ON mt_meta.audit_archive
    FOR EACH STATEMENT EXECUTE FUNCTION mt_meta.audit_forbid_change();

-- ───────────── 2. 日志表禁删 ─────────────
-- 只许删已经登记 release 的行。登记（audit_chain_release_rows）和删除在同一个事务里，
-- 所以「删了但没登记」在数据库这一层就被拒绝，不用等校验。
CREATE OR REPLACE FUNCTION mt_meta.audit_forbid_unreleased_delete() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM mt_meta.audit_chain c
         WHERE c.chain = TG_TABLE_NAME AND c.kind = 'release' AND c.row_id = OLD.id)
    THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'mt_meta.% 里的行没登记 release 就要删：审计数据只许删明确登记过的', TG_TABLE_NAME
        USING ERRCODE = 'insufficient_privilege';
END;
$$;

CREATE TRIGGER record_revision_no_delete BEFORE DELETE ON mt_meta.record_revision
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_unreleased_delete();
CREATE TRIGGER app_setting_log_no_delete BEFORE DELETE ON mt_meta.app_setting_log
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_unreleased_delete();
CREATE TRIGGER mcp_call_no_delete BEFORE DELETE ON mt_meta.mcp_call
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_unreleased_delete();
CREATE TRIGGER llm_call_no_delete BEFORE DELETE ON mt_meta.llm_call
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_unreleased_delete();
CREATE TRIGGER audit_log_no_delete BEFORE DELETE ON mt_meta.audit_log
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_forbid_unreleased_delete();

-- ───────────── 3. 锚点哈希 v2 ─────────────
-- v2 = sha256(v1 输入 ‖ | ‖ 清单文本)，清单为空时逐字节等于 v1。
DROP FUNCTION mt_meta.audit_anchor_hash(bytea, jsonb, timestamptz);
CREATE FUNCTION mt_meta.audit_anchor_hash(p_prev bytea, p_heads jsonb, p_archives jsonb, p_at timestamptz)
RETURNS bytea LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN p_archives IS NULL OR p_archives = '[]'::jsonb THEN
            sha256(convert_to(encode(p_prev, 'hex') || '|' || p_heads::text || '|' ||
                to_char(p_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"Z'), 'UTF8'))
        ELSE
            sha256(convert_to(encode(p_prev, 'hex') || '|' || p_heads::text || '|' ||
                to_char(p_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"Z') || '|' || p_archives::text, 'UTF8'))
    END;
$$;

-- 写锚点时把上一个锚点之后新记的归档清单带上。
CREATE OR REPLACE FUNCTION mt_meta.audit_anchor_insert(p_heads jsonb)
RETURNS mt_meta.audit_anchor LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    v_prev     bytea;
    v_since    timestamptz;
    v_archives jsonb;
    v_row      mt_meta.audit_anchor;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtext('mt_meta.audit_anchor'));
    SELECT hash, created_at INTO v_prev, v_since FROM mt_meta.audit_anchor ORDER BY seq DESC LIMIT 1;
    IF v_prev IS NULL THEN v_prev := '\x00'::bytea; END IF;
    SELECT coalesce(jsonb_agg(jsonb_build_object(
                'id', a.id, 'chain', a.chain, 'day', a.day, 'objectKey', a.object_key,
                'sha256', encode(a.sha256, 'hex'), 'rows', a.rows, 'bytes', a.bytes,
                'seqFrom', a.seq_from, 'seqTo', a.seq_to,
                'createdAt', to_char(a.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"Z'))
            ORDER BY a.created_at, a.id), '[]'::jsonb)
      INTO v_archives
      FROM mt_meta.audit_archive a
     WHERE v_since IS NULL OR a.created_at > v_since;
    INSERT INTO mt_meta.audit_anchor (heads, archives, prev_hash, hash)
    VALUES (p_heads, v_archives, v_prev, mt_meta.audit_anchor_hash(v_prev, p_heads, v_archives, now()))
    RETURNING * INTO v_row;
    RETURN v_row;
END;
$$;

-- 旧锚点（v1 哈希、archives 为空）仍然能对上：空清单时 v2 == v1。

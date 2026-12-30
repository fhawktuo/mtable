-- 0029 · 审计锚点（方案 docs/审计日志与防篡改方案.md "5、"6）：worker 把所有链头打包写一行 audit_anchor，
-- 再发布到数据库之外（Object Lock 桶 / 钉钉审计群）。锚点自己也是一条链：每个锚点的哈希含上一个锚点的哈希，
-- 所以「删掉最新几个锚点」或「回拨」都和外面那份对不上。

-- ───────────── 1. 哈希 ─────────────
-- 锚点哈希 = sha256(前身 hex ‖ heads 的 jsonb 文本 ‖ 时间 UTC 毫秒)，用 | 隔开。写入和核对都调这一个函数；
-- jsonb 的文本形式由 PostgreSQL 决定（键按长度再按字节排），同一个值在任何会话里都一样。
CREATE OR REPLACE FUNCTION mt_meta.audit_anchor_hash(p_prev bytea, p_heads jsonb, p_at timestamptz)
RETURNS bytea LANGUAGE sql IMMUTABLE AS $$
    SELECT sha256(convert_to(
        encode(p_prev, 'hex') || '|' || p_heads::text || '|' ||
        to_char(p_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'), 'UTF8'));
$$;

-- ───────────── 2. 写入与发布标记 ─────────────
-- 写一个锚点：前身 = 最新锚点的 hash（没有 = 0x00）。advisory 锁串行化，免得并发写出两个「最新」。
-- SECURITY DEFINER + 固定 search_path：以后库角色拆分（方案 "9）时应用账号不必是表 owner。
CREATE OR REPLACE FUNCTION mt_meta.audit_anchor_insert(p_heads jsonb)
RETURNS mt_meta.audit_anchor LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    v_prev bytea;
    v_row  mt_meta.audit_anchor;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtext('mt_meta.audit_anchor'));
    SELECT hash INTO v_prev FROM mt_meta.audit_anchor ORDER BY seq DESC LIMIT 1;
    IF v_prev IS NULL THEN v_prev := '\x00'::bytea; END IF;
    INSERT INTO mt_meta.audit_anchor (heads, prev_hash, hash)
    VALUES (p_heads, v_prev, mt_meta.audit_anchor_hash(v_prev, p_heads, now()))
    RETURNING * INTO v_row;
    RETURN v_row;
END;
$$;

-- 标记某个锚点已经发到了某个目标：published 追加 {sink, at}。重复标记不会重复追加。
CREATE OR REPLACE FUNCTION mt_meta.audit_anchor_mark_published(p_seq bigint, p_sink text)
RETURNS void LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, mt_meta AS $$
    UPDATE mt_meta.audit_anchor
       SET published = published || jsonb_build_object('sink', p_sink, 'at', now())
     WHERE seq = p_seq
       AND NOT published @> jsonb_build_array(jsonb_build_object('sink', p_sink));
$$;

-- ───────────── 3. 守卫 ─────────────
-- 锚点行：seq / heads / 哈希 / 时间不改，永不删；只有 published 可以追加（发布标记），而且只能变多。
CREATE OR REPLACE FUNCTION mt_meta.audit_anchor_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE'
       AND (to_jsonb(NEW) - 'published') IS NOT DISTINCT FROM (to_jsonb(OLD) - 'published')
       AND (to_jsonb(NEW)->'published') @> (to_jsonb(OLD)->'published') THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'mt_meta.% 不允许 %：审计锚点只许追加、只许标记已发布', TG_TABLE_NAME, TG_OP
        USING ERRCODE = 'insufficient_privilege';
END;
$$;
DROP TRIGGER audit_anchor_guard ON mt_meta.audit_anchor;
CREATE TRIGGER audit_anchor_guard BEFORE UPDATE OR DELETE ON mt_meta.audit_anchor
    FOR EACH ROW EXECUTE FUNCTION mt_meta.audit_anchor_guard();

COMMENT ON FUNCTION mt_meta.audit_anchor_insert IS '写一个锚点：hash = audit_anchor_hash(最新锚点 hash, heads, now())。只许 worker 调。';

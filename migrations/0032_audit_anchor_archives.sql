-- 0031 的时间格式多了一个 Z，导致旧 v1 哈希无法重算。新锚点使用约定的格式。
CREATE OR REPLACE FUNCTION mt_meta.audit_anchor_hash(p_prev bytea, p_heads jsonb, p_archives jsonb, p_at timestamptz)
RETURNS bytea LANGUAGE sql IMMUTABLE AS $$
    SELECT sha256(convert_to(
        encode(p_prev, 'hex') || '|' || p_heads::text || '|' ||
        to_char(p_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') ||
        CASE WHEN p_archives IS NULL OR p_archives = '[]'::jsonb THEN ''
             ELSE '|' || p_archives::text END, 'UTF8'));
$$;

-- 归档事务可能晚于锚点提交，时间戳也可能相同。按清单 ID 判断是否已经进入锚点。
CREATE OR REPLACE FUNCTION mt_meta.audit_anchor_insert(p_heads jsonb)
RETURNS mt_meta.audit_anchor LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    v_prev bytea;
    v_at timestamptz;
    v_archives jsonb;
    v_row mt_meta.audit_anchor;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtext('mt_meta.audit_anchor'));
    SELECT hash INTO v_prev FROM mt_meta.audit_anchor ORDER BY seq DESC LIMIT 1;
    IF v_prev IS NULL THEN v_prev := '\x00'::bytea; END IF;
    SELECT coalesce(jsonb_agg(jsonb_build_object(
                'id', a.id, 'chain', a.chain, 'day', a.day, 'objectKey', a.object_key,
                'sha256', encode(a.sha256, 'hex'), 'rows', a.rows, 'bytes', a.bytes,
                'seqFrom', a.seq_from, 'seqTo', a.seq_to,
                'createdAt', to_char(a.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))
            ORDER BY a.created_at, a.id), '[]'::jsonb)
      INTO v_archives
      FROM mt_meta.audit_archive a
     WHERE NOT EXISTS (
         SELECT 1 FROM mt_meta.audit_anchor old
          WHERE old.archives @> jsonb_build_array(jsonb_build_object('id', a.id))
     );
    v_at := clock_timestamp();
    INSERT INTO mt_meta.audit_anchor (heads, archives, prev_hash, hash, created_at)
    VALUES (p_heads, v_archives, v_prev,
            mt_meta.audit_anchor_hash(v_prev, p_heads, v_archives, v_at), v_at)
    RETURNING * INTO v_row;
    RETURN v_row;
END;
$$;

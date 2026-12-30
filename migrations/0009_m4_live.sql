-- 0009 · M4「能协作」实时（合同 API-M4 §4.3）。
--
-- 记录变更的实时信号走 PostgreSQL 的 LISTEN / NOTIFY：捕获触发器在写缓冲的同一步 pg_notify('mt_live', …)。
-- NOTIFY 随事务提交才发出（回滚不发），所以订阅方拿到的都是已经落库的变更。
-- 负载只有定位信息（表 / 记录 / 操作 / 操作者），不带整行：每个实例收到后攒 150 毫秒合并再推给各条 SSE。
--
-- 0004 已经在环境里跑过，不能改它（sqlx 会校验迁移文件的校验和），所以整段 CREATE OR REPLACE。

CREATE OR REPLACE FUNCTION mt_meta.capture_record_change() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    _before jsonb;
    _after  jsonb;
    _op     text;
    _row    jsonb;
    _actor_id uuid;
    _actor_kind text;
BEGIN
    IF TG_OP = 'INSERT' THEN
        _op := 'insert';
        _before := NULL;
        _after := to_jsonb(NEW);
    ELSIF TG_OP = 'DELETE' THEN
        _op := 'delete';
        _before := to_jsonb(OLD);
        _after := NULL;
    ELSE
        _before := to_jsonb(OLD);
        _after := to_jsonb(NEW);
        -- 软删（deleted_at 从空变成非空）按删除记；从回收站恢复按修改记
        IF OLD.deleted_at IS NULL AND NEW.deleted_at IS NOT NULL THEN
            _op := 'delete';
        ELSE
            _op := 'update';
        END IF;
    END IF;
    _row := COALESCE(_after, _before);
    _actor_id := nullif(current_setting('mt.actor_id', true), '')::uuid;
    _actor_kind := COALESCE(nullif(current_setting('mt.actor_kind', true), ''), 'system');
    INSERT INTO mt_meta.capture_buffer
        (id, table_id, record_id, op, actor_id, actor_kind, is_cascade, bulk_id, source, before, after, occurred_at)
    VALUES (
        gen_random_uuid(),
        (_row->>'table_id')::uuid,
        (_row->>'id')::uuid,
        _op,
        _actor_id,
        _actor_kind,
        COALESCE(current_setting('mt.is_cascade', true), '') = 'on',
        nullif(current_setting('mt.bulk_id', true), '')::uuid,
        nullif(current_setting('mt.source', true), '')::jsonb,
        _before,
        _after,
        clock_timestamp()
    );
    -- 实时信号：只发定位信息（键名是 snake_case，mt_core::live::Signal 照这个解析）。
    -- 同一事务里改了很多行就会有很多条，订阅方按表合并。
    PERFORM pg_notify('mt_live', jsonb_build_object(
        'kind', 'records',
        'table_id', (_row->>'table_id')::uuid,
        'record_id', (_row->>'id')::uuid,
        'op', _op,
        'actor_id', _actor_id,
        'actor_kind', _actor_kind
    )::text);
    RETURN NULL;
END;
$$;

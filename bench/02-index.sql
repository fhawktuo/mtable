-- 02-index.sql：两边建等价索引，量建索引成本
\timing on
CREATE INDEX ON c(status);  CREATE INDEX ON c(cat);  CREATE INDEX ON c(d);
CREATE INDEX ON c(status,d);
CREATE INDEX ON j((data->>'status'));
CREATE INDEX ON j((data->>'cat'));
CREATE INDEX ON j((data->>'d'));
CREATE INDEX ON j((data->>'status'),(data->>'d'));

-- 数值 cast 可以当表达式索引（immutable）
CREATE INDEX ON j(((data->>'amount')::numeric));

-- 日期 cast 不行：ERROR: functions in index expression must be marked IMMUTABLE
-- 对策：自己写 IMMUTABLE 的严格解析函数
CREATE FUNCTION mt_text_to_date(text) RETURNS date
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
  SELECT CASE WHEN $1 ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}$'
              THEN make_date(substr($1,1,4)::int, substr($1,6,2)::int, substr($1,9,2)::int) END
$$;
CREATE INDEX ON j(mt_text_to_date(data->>'d'));

-- GIN 最贵，只在字段多到无法逐个建索引时才建
CREATE INDEX ON j USING gin (data jsonb_path_ops);

ANALYZE c; ANALYZE j;
SELECT 'HEAP  c='||pg_size_pretty(pg_relation_size('c'))||'  j='||pg_size_pretty(pg_relation_size('j'));
SELECT 'TOTAL c='||pg_size_pretty(pg_total_relation_size('c'))||'  j='||pg_size_pretty(pg_total_relation_size('j'));

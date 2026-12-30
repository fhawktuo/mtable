-- 04-ddl-cost.sql：真列路线的 DDL 代价（这是选型的关键证据）
\timing on

\echo D1-加可空列（瞬时）
ALTER TABLE c ADD COLUMN newf text;

\echo D2-加带默认值的列
ALTER TABLE c ADD COLUMN newg int DEFAULT 0;

\echo D3-改类型（全表重写，阻塞 1.2 s）
ALTER TABLE c ALTER COLUMN newf TYPE varchar(200);

\echo D4-加生成列（全表重写，阻塞 7.4 s —— 这就是不选真列的理由）
ALTER TABLE j ADD COLUMN g_n1 int GENERATED ALWAYS AS (((data->>'n1')::int)) STORED;

\echo D5-JSONB 加 key / 改"类型"：元数据操作，0 成本
SELECT 'JSONB 侧没有对应的 DDL' AS note;

\echo D6-大文本字段让行变宽（读放大）
ALTER TABLE c ADD COLUMN bigmemo text;   UPDATE c SET bigmemo = repeat('x',4000);
ALTER TABLE j ADD COLUMN bigmemo text;   UPDATE j SET data = jsonb_set(data,'{bigmemo}',to_jsonb(repeat('x',4000)));
SELECT relname, pg_size_pretty(pg_relation_size(oid)) AS heap, pg_size_pretty(pg_total_relation_size(oid)) AS total
FROM pg_class WHERE relname IN ('c','j') ORDER BY relname;

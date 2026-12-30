-- 03-bench.sql：逐项对照。每项两条（c = 真列，j = JSONB），成对看倍数。
\timing on
\echo Q1-列表页: 筛选+排序+取50行
SELECT id,title FROM c WHERE status='done' ORDER BY d DESC LIMIT 50;
SELECT id,title FROM c WHERE status='done' ORDER BY d DESC LIMIT 50;
SELECT id,data->>'title' FROM j WHERE data->>'status'='done' ORDER BY (data->>'d') DESC LIMIT 50;
SELECT id,data->>'title' FROM j WHERE data->>'status'='done' ORDER BY (data->>'d') DESC LIMIT 50;

\echo Q2-双条件count
SELECT count(*) FROM c WHERE status='done' AND cat='cat3';
SELECT count(*) FROM j WHERE data->>'status'='done' AND data->>'cat'='cat3';

\echo Q3-分组聚合SUM
SELECT cat,sum(amount) FROM c GROUP BY cat;
SELECT data->>'cat',sum((data->>'amount')::numeric) FROM j GROUP BY 1;

\echo Q4-模糊搜索
SELECT count(*) FROM c WHERE memo LIKE '%memo1734%';
SELECT count(*) FROM j WHERE data->>'memo' LIKE '%memo1734%';

\echo Q5-单行更新
UPDATE c SET status='blocked' WHERE id=123456;
UPDATE c SET status='blocked' WHERE id=123456;
UPDATE j SET data=jsonb_set(data,'{status}','"blocked"') WHERE id=123456;
UPDATE j SET data=jsonb_set(data,'{status}','"blocked"') WHERE id=123456;

\echo Q6-批量插入1000行
INSERT INTO c (title,amount,status,cat,d) SELECT 'i'||g,1,'todo','cat1',now()::date FROM generate_series(1,1000) g;
INSERT INTO j (data) SELECT jsonb_build_object('title','i'||g,'amount',1,'status','todo','cat','cat1','d',(now()::date)::text) FROM generate_series(1,1000) g;

\echo Q7-全表扫描(导出)
SELECT count(*), sum(length(title)) FROM c;
SELECT count(*), sum(length(data->>'title')) FROM j;

\echo Q8-多键排序
SELECT id FROM c ORDER BY d DESC, id DESC LIMIT 50;
SELECT id FROM j ORDER BY (data->>'d') DESC, id DESC LIMIT 50;

\echo Q9-文本区间比较(日期存成 ISO 文本时可直接比)
SELECT count(*) FROM j WHERE (data->>'d') >= '2026-11-01' AND (data->>'d') < '2026-12-01';

-- 01-seed.sql：建两张等价的表，各 20 万行 × 18 字段
SET synchronous_commit=off;

CREATE TABLE c (
  id bigint generated always as identity primary key,
  title text, amount numeric(14,2), status text, cat text, d date,
  memo text, who text, tag text, note text,
  c1 text, c2 text, c3 text, c4 text, c5 text,
  n1 int, n2 int, n3 int, created_at timestamptz default now()
);
CREATE TABLE j (id bigint generated always as identity primary key, data jsonb not null, created_at timestamptz default now());

INSERT INTO c (title,amount,status,cat,d,memo,who,tag,note,c1,c2,c3,c4,c5,n1,n2,n3)
SELECT 'row '||i, (i%1000)::numeric, (ARRAY['todo','doing','done','blocked'])[1+(i%4)],
       'cat'||(i%20), date '2026-01-01'+(i%365), 'memo'||i, 'user'||(i%50), 'tag'||(i%7),
       'note'||i, 'x'||i,'y'||i,'z'||i,'p'||i,'q'||i, i%100, i%50, i%10
FROM generate_series(1,200000) i;

INSERT INTO j (data)
SELECT jsonb_build_object('title','row '||i,'amount',i%1000,
       'status',(ARRAY['todo','doing','done','blocked'])[1+(i%4)],'cat','cat'||(i%20),
       'd',(date '2026-01-01'+(i%365))::text,'memo','memo'||i,'who','user'||(i%50),
       'tag','tag'||(i%7),'note','note'||i,
       'c1','x'||i,'c2','y'||i,'c3','z'||i,'c4','p'||i,'c5','q'||i,
       'n1',i%100,'n2',i%50,'n3',i%10)
FROM generate_series(1,200000) i;

# bench/ —— 存储模型对照实测（2026-12-09）

这组脚本支撑 [技术方案 D1](../docs/技术方案.md) 的选型结论："真列 vs 一行一 JSONB"。
**结论摘要**：20 万行 × 18 字段下，最热路径（列表页 0.9×–1.1×、单行更新 1.1×）几乎无差；
最坏是分组聚合 2.4×（绝对差 83 ms）；而真列路线的 DDL 代价是「加生成列 7.4 s ACCESS EXCLUSIVE 锁」。

## 怎么跑

```bash
# 1) 起一个专用 PG（与基准设置一致，关闭并行 maintenance worker）
docker run -d --name mtable-pg2 -p 127.0.0.1:55433:5432 postgres:16-alpine \
  sh -c 'mkdir -p /pgd && chown postgres /pgd && su postgres -c "initdb -D /pgd -U postgres --auth=trust && postgres -D /pgd -c listen_addresses=0.0.0.0 -c fsync=off -c max_parallel_maintenance_workers=0 -c max_parallel_workers_per_gather=0 -c max_parallel_workers=0"'

# 2) 依次跑
docker cp 01-seed.sql  mtable-pg2:/01.sql && docker exec -u postgres mtable-pg2 psql -U postgres -f /01.sql
docker cp 02-index.sql mtable-pg2:/02.sql && docker exec -u postgres mtable-pg2 psql -U postgres -f /02.sql
docker cp 03-bench.sql mtable-pg2:/03.sql && docker exec -u postgres mtable-pg2 psql -U postgres -f /03.sql
docker cp 04-ddl-cost.sql mtable-pg2:/04.sql && docker exec -u postgres mtable-pg2 psql -U postgres -f /04.sql
```

## 复现说明

脚本使用独立的测试数据库，手动初始化并关闭并行工作进程。若容器初始化或索引创建一直等待，
请检查容器日志、进程间信号权限和 PostgreSQL 的等待事件。
测量环境有其他负载，结果只用于比较相对耗时。验收时请在独立环境重新测量。

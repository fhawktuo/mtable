-- 任务由同步请求或后台 worker 执行。刚进入 running 尚未续约的任务以 started_at 为准。
ALTER TABLE mt_meta.job ADD COLUMN heartbeat_at timestamptz;
COMMENT ON COLUMN mt_meta.job.heartbeat_at IS '执行方最近一次成功续约的数据库时间。超时只标失败，不自动重跑。';
CREATE INDEX job_running_heartbeat_idx
    ON mt_meta.job ((coalesce(heartbeat_at, started_at, created_at)))
    WHERE status = 'running';

-- 认领时按实际执行的已发布版本写入。升级前认领的运行无法可靠推断版本，保留 NULL。
ALTER TABLE mt_meta.automation_run ADD COLUMN stale_after_secs integer;
COMMENT ON COLUMN mt_meta.automation_run.stale_after_secs IS
    '失联回收阈值。普通自动化 300 秒，数据流程执行上限 3600 秒、回收阈值 7200 秒。';

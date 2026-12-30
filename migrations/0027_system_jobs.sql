-- 0027 · 系统任务（合同 API-M9 §2.4）：存储迁移 / 清理不挂在某个 Base 下。
-- base_id 改可空：导入 / 导出一定属于某个 Base；系统任务（storage_migrate / storage_cleanup）没有 Base，
-- 只在系统设置的存储页签上看得到。

ALTER TABLE mt_meta.job ALTER COLUMN base_id DROP NOT NULL;

ALTER TABLE mt_meta.job DROP CONSTRAINT job_kind_check,
    ADD CONSTRAINT job_kind_check CHECK (kind IN ('import', 'export', 'storage_migrate', 'storage_cleanup'));

-- 导入 / 导出必须挂 Base；系统任务必须不挂。
ALTER TABLE mt_meta.job ADD CONSTRAINT job_base_kind_check CHECK (
    (kind IN ('import', 'export')) = (base_id IS NOT NULL));

COMMENT ON TABLE mt_meta.job IS '后台任务：一行一个任务，也是它的日志（合同 API-M5 §1、§2）。导入 / 导出挂在 Base 下；存储迁移 / 清理是系统任务，不挂 Base（API-M9 §2.4）。';
COMMENT ON COLUMN mt_meta.job.base_id IS '属于哪个 Base；系统任务（storage_migrate / storage_cleanup）为空。';

-- 0011 · M5「能离开」：导入 / 导出任务（合同 docs/API-M5.md §1、§2）。
--
-- 一张表装两类后台任务：export（按视图查记录 → 写成 CSV / XLSX 文件）、import（分析 → 写入）。
-- 任务行本身就是日志：结果文件到期删了，行还留着（MT_JOB_RETENTION_DAYS）。
-- request 里存「建任务那一刻定下来的东西」，执行时照着它跑、不回看现在改没改的视图配置：
--   导出 = 筛选 / 排序 / 时区 / 列 / 请求人当时的可见范围；导入 = 映射与选项。
-- 结果文件放文件存储（键在 storage_key），二进制永远不进数据库。

CREATE TABLE mt_meta.job (
    id               uuid PRIMARY KEY,
    kind             text NOT NULL CHECK (kind IN ('import', 'export')),
    base_id          uuid NOT NULL REFERENCES mt_meta.base (id),
    table_id         uuid REFERENCES mt_meta.table_def (id),
    view_id          uuid REFERENCES mt_meta.view_def (id),
    -- analyzed（导入分析完，等确认）→ queued → running → done | failed | discarded | cancelled
    status           text NOT NULL CHECK (status IN (
                         'analyzed', 'queued', 'running', 'done', 'failed', 'discarded', 'cancelled')),
    file_name        text NOT NULL,
    size             bigint,
    storage_key      text,
    request          jsonb NOT NULL DEFAULT '{}',
    result           jsonb,
    progress         jsonb,
    error            text,
    requested_by     uuid NOT NULL REFERENCES mt_meta.app_user (id),
    created_at       timestamptz NOT NULL DEFAULT now(),
    started_at       timestamptz,
    finished_at      timestamptz,
    -- 结果文件保留到什么时候（到期由 worker 删文件；任务行另按保留期删）
    expires_at       timestamptz,
    file_deleted_at  timestamptz
);
COMMENT ON TABLE mt_meta.job IS '导入 / 导出任务：一行一个任务，也是它的日志（合同 API-M5 §1、§2）。';
COMMENT ON COLUMN mt_meta.job.request IS '建任务那一刻定下来的参数：导出的筛选 / 排序 / 时区 / 列 / 可见范围，导入的映射。';
CREATE INDEX job_base_idx ON mt_meta.job (base_id, created_at DESC, id DESC);
-- worker 认领排队中的任务
CREATE INDEX job_queued_idx ON mt_meta.job (created_at) WHERE status = 'queued';
-- worker 找到期该删的结果文件
CREATE INDEX job_expiring_idx ON mt_meta.job (expires_at)
    WHERE storage_key IS NOT NULL AND file_deleted_at IS NULL;

-- 通知多了两种来源：导入完成、导出完成（发给发起人）
ALTER TABLE mt_meta.notification DROP CONSTRAINT notification_kind_check,
    ADD CONSTRAINT notification_kind_check CHECK (kind IN (
        'automation', 'mention', 'record_updated', 'form_submitted', 'import_finished', 'export_ready'));
COMMENT ON COLUMN mt_meta.notification.kind IS
    'automation | mention | record_updated | form_submitted | import_finished | export_ready';

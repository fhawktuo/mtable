-- 触发数据与暂停中的导入预览随自动化运行一起清理。
ALTER TABLE mt_meta.automation_run DROP CONSTRAINT IF EXISTS automation_run_status_check;
ALTER TABLE mt_meta.automation_run ADD CONSTRAINT automation_run_status_check
    CHECK (status IN ('queued','running','review','success','failed'));
CREATE TABLE mt_meta.automation_run_input (
    run_id uuid PRIMARY KEY REFERENCES mt_meta.automation_run(id) ON DELETE CASCADE,
    payload jsonb NOT NULL DEFAULT '{}',
    checkpoint jsonb
);
ALTER TABLE mt_meta.import_plan ADD COLUMN migrated_automation_id uuid
    REFERENCES mt_meta.automation(id) ON DELETE SET NULL;

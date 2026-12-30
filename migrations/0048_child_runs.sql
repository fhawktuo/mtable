ALTER TABLE mt_meta.automation_run
    ADD COLUMN parent_run_id uuid,
    ADD COLUMN root_run_id uuid,
    ADD COLUMN call_path uuid[] NOT NULL DEFAULT '{}',
    ADD COLUMN parent_step text;
CREATE UNIQUE INDEX automation_child_once ON mt_meta.automation_run(parent_run_id, parent_step);
CREATE INDEX automation_root ON mt_meta.automation_run(root_run_id);

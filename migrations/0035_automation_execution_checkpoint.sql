-- T1：失败续跑保留已经成功的顶层节点与容器子步骤输出。
CREATE TABLE mt_meta.automation_execution_checkpoint (
    run_id uuid PRIMARY KEY REFERENCES mt_meta.automation_run (id) ON DELETE CASCADE,
    definition jsonb NOT NULL,
    completed jsonb NOT NULL DEFAULT '{}'::jsonb,
    updated_at timestamptz NOT NULL DEFAULT now()
);
COMMENT ON TABLE mt_meta.automation_execution_checkpoint IS
    '自动化运行续跑检查点，key 为完整步骤路径；随运行日志级联清理。';

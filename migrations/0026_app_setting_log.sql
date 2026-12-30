-- 0026 · 系统设置的修改记录（合同 docs/API-M9.md §1.5）。
--
-- 每次 PUT 一行：谁、哪一版、改了哪些键（只记路径，不记值——密钥字段也只出现路径）。
-- 行数极少，不清理。
CREATE TABLE mt_meta.app_setting_log (
    version       bigint PRIMARY KEY,                                -- 对应 app_setting.version
    changed_paths text[] NOT NULL DEFAULT '{}',
    updated_by    uuid REFERENCES mt_meta.app_user (id),
    created_at    timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now())
);
CREATE INDEX app_setting_log_created_idx ON mt_meta.app_setting_log (created_at DESC);
COMMENT ON TABLE mt_meta.app_setting_log IS '系统设置修改记录：每次 PUT 一行，只记改动的键路径，不记值。';

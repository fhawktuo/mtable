-- 画布与节点配置一起保存、发布和丢弃草稿。
ALTER TABLE mt_meta.automation
    ADD COLUMN graph jsonb,
    ADD COLUMN draft_graph jsonb,
    ADD COLUMN draft_table_id uuid REFERENCES mt_meta.table_def(id);

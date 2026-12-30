-- 0013 · M5 回收站（合同 API-M5 §4）
-- 所有删除本来就是软删（deleted_at）；回收站要把它们列出来、能恢复、到期清掉。
-- 记下是谁删的：列表里显示「谁删的」，老的软删行是 NULL → 界面显示「—」。
ALTER TABLE mt_meta.base      ADD COLUMN deleted_by uuid;
ALTER TABLE mt_meta.table_def  ADD COLUMN deleted_by uuid;
ALTER TABLE mt_meta.field      ADD COLUMN deleted_by uuid;
ALTER TABLE mt_meta.view_def   ADD COLUMN deleted_by uuid;
ALTER TABLE mt_data.record     ADD COLUMN deleted_by uuid;

COMMENT ON COLUMN mt_meta.base.deleted_by     IS '谁把它放进回收站的（app_user.id）；迁移 0013 之前的软删是 NULL';
COMMENT ON COLUMN mt_data.record.deleted_by   IS '谁删的这条记录；自动化 / 系统删的也是 NULL';

-- 回收站列表按「删的时间倒序」翻页；到期清理按 deleted_at 扫
CREATE INDEX base_trash_idx      ON mt_meta.base (deleted_at, id) WHERE deleted_at IS NOT NULL;
CREATE INDEX table_def_trash_idx ON mt_meta.table_def (deleted_at, id) WHERE deleted_at IS NOT NULL;
CREATE INDEX field_trash_idx     ON mt_meta.field (deleted_at, id) WHERE deleted_at IS NOT NULL;
CREATE INDEX view_def_trash_idx  ON mt_meta.view_def (deleted_at, id) WHERE deleted_at IS NOT NULL;
CREATE INDEX record_trash_idx    ON mt_data.record (deleted_at, id) WHERE deleted_at IS NOT NULL;

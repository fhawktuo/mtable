-- 每种目标保留真实外键，彻底删除时随目标清理。
ALTER TABLE mt_meta.public_share DROP CONSTRAINT public_share_kind_check,
 DROP CONSTRAINT public_share_target_id_fkey,
 ADD CONSTRAINT public_share_kind_check CHECK(kind IN ('view','record','dashboard')),
 ADD COLUMN view_ref uuid GENERATED ALWAYS AS (CASE WHEN kind='view' THEN target_id END) STORED REFERENCES mt_meta.view_def(id) ON DELETE CASCADE,
 ADD COLUMN record_ref uuid GENERATED ALWAYS AS (CASE WHEN kind='record' THEN target_id END) STORED REFERENCES mt_data.record(id) ON DELETE CASCADE,
 ADD COLUMN dashboard_ref uuid GENERATED ALWAYS AS (CASE WHEN kind='dashboard' THEN target_id END) STORED REFERENCES mt_meta.dashboard(id) ON DELETE CASCADE,
 ADD COLUMN definition jsonb;
CREATE FUNCTION mt_meta.close_report_link() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE mt_meta.public_share SET revoked_at=now(), updated_at=now()
 WHERE target_id=NEW.id AND kind=TG_ARGV[0] AND revoked_at IS NULL;
 RETURN NEW;
END $$;
CREATE TRIGGER revoke_record_links AFTER UPDATE OF deleted_at ON mt_data.record FOR EACH ROW WHEN (NEW.deleted_at IS NOT NULL) EXECUTE FUNCTION mt_meta.close_report_link('record');
CREATE TRIGGER revoke_dashboard_links AFTER UPDATE OF deleted_at ON mt_meta.dashboard FOR EACH ROW WHEN (NEW.deleted_at IS NOT NULL) EXECUTE FUNCTION mt_meta.close_report_link('dashboard');

-- 批量回收表和 Base 时未逐行删除记录。恢复后不能让旧链接复活。
CREATE FUNCTION mt_meta.close_nested_report_links() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF TG_TABLE_NAME = 'table_def' THEN
  UPDATE mt_meta.public_share s SET revoked_at=now(), updated_at=now()
  FROM mt_data.record r WHERE s.record_ref=r.id AND r.table_id=NEW.id AND s.revoked_at IS NULL;
 ELSE
  UPDATE mt_meta.public_share s SET revoked_at=now(), updated_at=now()
  FROM mt_meta.dashboard d WHERE s.dashboard_ref=d.id AND d.base_id=NEW.id AND s.revoked_at IS NULL;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER close_table_reports AFTER UPDATE OF deleted_at ON mt_meta.table_def
 FOR EACH ROW WHEN (NEW.deleted_at IS NOT NULL) EXECUTE FUNCTION mt_meta.close_nested_report_links();
CREATE TRIGGER close_base_reports AFTER UPDATE OF deleted_at ON mt_meta.base
 FOR EACH ROW WHEN (NEW.deleted_at IS NOT NULL) EXECUTE FUNCTION mt_meta.close_nested_report_links();

ALTER TABLE mt_meta.dashboard_filter DROP CONSTRAINT dashboard_filter_parent_id_check,
  ADD CONSTRAINT dashboard_filter_parent_fk FOREIGN KEY (parent_id) REFERENCES mt_meta.dashboard_filter(id),
  ADD CHECK (parent_id IS NULL OR (parent_id <> id AND kind = 'select'));
CREATE INDEX dashboard_filter_children ON mt_meta.dashboard_filter(parent_id) WHERE deleted_at IS NULL;

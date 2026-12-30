-- 通知合并为每设备一次提醒，不存正文。
CREATE TABLE mt_meta.push_device (
  endpoint text PRIMARY KEY CHECK(octet_length(endpoint)<=2048),
  workspace_id uuid NOT NULL, user_id uuid NOT NULL,
  generation bigint NOT NULL DEFAULT 0,
  pending_at timestamptz, attempts integer NOT NULL DEFAULT 0,
  FOREIGN KEY(workspace_id,user_id) REFERENCES mt_meta.workspace_member(workspace_id,user_id) ON DELETE CASCADE
);
CREATE INDEX push_device_user ON mt_meta.push_device(user_id);
CREATE INDEX push_device_pending ON mt_meta.push_device(pending_at) WHERE pending_at IS NOT NULL;
CREATE FUNCTION mt_meta.wake_push() RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog,mt_meta AS $$
BEGIN
  UPDATE mt_meta.push_device SET pending_at=now(), generation=generation+1, attempts=0 WHERE user_id=NEW.user_id;
  RETURN NEW;
END $$;
CREATE TRIGGER push_after_insert AFTER INSERT ON mt_meta.notification FOR EACH ROW EXECUTE FUNCTION mt_meta.wake_push();

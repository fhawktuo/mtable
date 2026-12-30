-- 0012 · M5 附件：文件登记表（合同 API-M5 §3）。
-- 上传即登记；写进单元格后 attached_record_id 指向那条记录；从格子里拿掉就清空。
-- 没人引用的文件 worker 在 24 小时后软删（deleted_at），30 天后物理删除。
-- 记录只是软删时文件保持挂着（回收站恢复后附件还在）；记录彻底没了才算没人引用。

CREATE TABLE mt_meta.file (
  id                  uuid PRIMARY KEY,
  base_id             uuid NOT NULL REFERENCES mt_meta.base(id),
  table_id            uuid NOT NULL REFERENCES mt_meta.table_def(id),
  name                text NOT NULL,
  size                bigint NOT NULL,
  mime_type           text NOT NULL,
  width               integer,
  height              integer,
  sha256              bytea NOT NULL,
  storage_key         text NOT NULL,
  attached_record_id  uuid,
  created_by          uuid NOT NULL REFERENCES mt_meta.app_user(id),
  created_at          timestamptz NOT NULL DEFAULT now(),
  deleted_at          timestamptz
);

COMMENT ON TABLE mt_meta.file IS '附件登记：一个文件同一时间只属于一个单元格（attached_record_id）。';
COMMENT ON COLUMN mt_meta.file.attached_record_id IS '挂在哪条记录上；为空 = 上传了还没用上，或已从格子里拿掉（24 小时后清理）。';
COMMENT ON COLUMN mt_meta.file.sha256 IS '内容摘要，去重与校验用。';

CREATE INDEX file_table_idx ON mt_meta.file (table_id, created_at DESC);
-- 清理用：没用上的、还活着的
CREATE INDEX file_orphan_idx ON mt_meta.file (created_at)
  WHERE attached_record_id IS NULL AND deleted_at IS NULL;
-- 清理用：已软删、到期要物理删的
CREATE INDEX file_purge_idx ON mt_meta.file (deleted_at)
  WHERE deleted_at IS NOT NULL;

-- 字段类型多了一种：附件
ALTER TABLE mt_meta.field DROP CONSTRAINT field_type_check;
ALTER TABLE mt_meta.field ADD CONSTRAINT field_type_check CHECK (type IN (
  'singleLineText', 'longText', 'number', 'autoNumber', 'singleSelect', 'multiSelect', 'checkbox',
  'date', 'dateTime', 'createdAt', 'updatedAt', 'button', 'attachment'));

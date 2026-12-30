-- M8: 字段唯一性。唯一索引按字段动态创建；此列保存字段定义。
ALTER TABLE mt_meta.field
    ADD COLUMN is_unique boolean NOT NULL DEFAULT false;

COMMENT ON COLUMN mt_meta.field.is_unique IS
    '非空单元格值在同一张表内唯一；软删除记录不参与冲突判定。';

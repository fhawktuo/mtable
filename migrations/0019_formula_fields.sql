-- 同行公式的结果在读取时计算，不写入记录。
ALTER TABLE mt_meta.field DROP CONSTRAINT field_type_check;
ALTER TABLE mt_meta.field ADD CONSTRAINT field_type_check CHECK (type IN (
  'singleLineText', 'longText', 'number', 'autoNumber', 'singleSelect', 'multiSelect', 'checkbox',
  'date', 'dateTime', 'createdAt', 'updatedAt', 'button', 'attachment',
  'link', 'rollup', 'conditionalRollup', 'formula'));

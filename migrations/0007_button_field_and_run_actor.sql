-- 0007 · M3「能自动」第四步的两处补丁（说明书 §2.11；合同 API-M3 §4、§5）。
--
-- 1) 按钮字段。mt_meta.field.type 上有一条 CHECK 约束列着合法的字段类型（0002 建表时写死的 11 种），
--    新增的 button 必须加进去，否则加字段时会被数据库拒绝。
-- 2) 自动化运行日志补「谁触发的」。按钮点击要按「同人、同记录、同字段 1 秒内合并」（合同 API-M3 §5），
--    日志里也要看得出是手动点的还是按钮点的。
--
-- 0006 已经在环境里跑过，不能改它（sqlx 会校验迁移文件的校验和），所以另起一个。

ALTER TABLE mt_meta.field DROP CONSTRAINT field_type_check;
ALTER TABLE mt_meta.field ADD CONSTRAINT field_type_check CHECK (type IN (
    'singleLineText', 'longText', 'number', 'autoNumber',
    'singleSelect', 'multiSelect', 'checkbox', 'date', 'dateTime',
    'createdAt', 'updatedAt', 'button'));

ALTER TABLE mt_meta.automation_run ADD COLUMN created_by uuid;

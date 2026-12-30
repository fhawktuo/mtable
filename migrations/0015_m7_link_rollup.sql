-- 0015 · M7 关联与汇总第一步：类型放行 + 派生缓存两张表（说明书 §2.5；合同 API-M7 §0）。
--
-- 1) mt_meta.field.type 的 CHECK 放宽：+ link / rollup / conditionalRollup。一次放宽到位、
--    代码里按片分期（0007 按钮、0012 附件的先例）；rollup / conditionalRollup 在 M7-B / C 才开放。
-- 2) 派生值缓存（说明书 §3 设计点 3、方案 D5）：建好但首版不启用——读时直算；
--    哪天直算的读放大压过家庭场景，把 rollup 读路径切到缓存即可，接口不变。
-- 3) mt_data.record 零变更：link 的值就是 data 里的一个 jsonb 数组（目标记录 uuid）。

ALTER TABLE mt_meta.field DROP CONSTRAINT field_type_check;
ALTER TABLE mt_meta.field ADD CONSTRAINT field_type_check CHECK (type IN (
  'singleLineText', 'longText', 'number', 'autoNumber', 'singleSelect', 'multiSelect', 'checkbox',
  'date', 'dateTime', 'createdAt', 'updatedAt', 'button', 'attachment',
  'link', 'rollup', 'conditionalRollup'));

-- 启用条件（方案 D5）：网格打开耗时压测不达标时，写路径在同一事务里 upsert 本表
-- （dep_version 按 field_dep_version 递增），读路径先查缓存、未命中再直算。
CREATE TABLE mt_meta.derived_cache (
    record_id    uuid        NOT NULL,
    field_id     uuid        NOT NULL,
    value        jsonb       NOT NULL,
    dep_version  bigint      NOT NULL,
    computed_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (record_id, field_id)
);
COMMENT ON TABLE mt_meta.derived_cache IS
  'rollup/lookup 派生值缓存。首版不启用（读时直算），启用条件见 docs/关联字段与汇总方案.md D5';

CREATE TABLE mt_meta.field_dep_version (
    field_id uuid   PRIMARY KEY,
    version  bigint NOT NULL DEFAULT 1
);
COMMENT ON TABLE mt_meta.field_dep_version IS
  '派生字段依赖版本：被引用字段/链接变化时递增，缓存行 dep_version 不一致即失效'

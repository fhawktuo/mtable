-- 0040 · V2 甘特依赖：依赖边的附加属性（实施方案 08 · V2，合同 docs/API-M7.md §1.7）。
--
-- mt_data.dependency_edge  一条边 = 「前置字段 + 前置记录 + 当前记录」。边本身存在记录的前置字段里
--                            （同表多值单向 link，值是前置记录 id 数组），这张表只存附加属性：
--                            关系类型 kind（FS 完成→开始 / SS / FF / SF）与缓冲天数 lag_days（可为负 = 允许重叠）。
--                            没有行的边按默认 FS / 0 处理；记录或字段删除时同事务清掉相关行。
--                            环检测不在这里：写路径在 mt-db/src/links.rs 对最终边集跑 DFS。

CREATE TABLE mt_data.dependency_edge (
    field_id        uuid        NOT NULL,
    from_record_id  uuid        NOT NULL,
    to_record_id    uuid        NOT NULL,
    kind            text        NOT NULL DEFAULT 'FS' CHECK (kind IN ('FS', 'SS', 'FF', 'SF')),
    lag_days        integer     NOT NULL DEFAULT 0 CHECK (lag_days BETWEEN -365 AND 365),
    created_by      uuid,
    created_at      timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    updated_at      timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    PRIMARY KEY (field_id, from_record_id, to_record_id)
);

COMMENT ON TABLE mt_data.dependency_edge IS 'V2 甘特依赖边附加属性：关系类型与缓冲天数；边本身在记录的前置字段里。';

-- 删记录 / 清理失效边时按两端记录找
CREATE INDEX dependency_edge_from_idx ON mt_data.dependency_edge (from_record_id);
CREATE INDEX dependency_edge_to_idx ON mt_data.dependency_edge (to_record_id);

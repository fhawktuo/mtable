-- 0041 · V4 视图锁定：锁模式、锁定人、配置版本（实施方案 07 · V4，合同 docs/API-M2.md §2.1.2）。
--
-- mt_meta.view_def  lock_mode        collaborative（协作中，旧数据与新建视图的默认值）/ locked（锁定：谁都不能再保存配置、
--                                    改名、删除、移动、改分享，管理员先解锁）。
--                    locked_by / locked_at  锁定时记下管理员与时间；解锁时清空。
--                    config_version   配置版本，每次保存配置 / 改名 / 锁定或解锁 / 系统清理（删字段摘引用）都 +1。
--                                    页面保存时带上加载时的版本，不一致 → 412，过期页面不能覆盖别人刚写的东西。
-- 恢复回收站里的视图不动画状态：锁着的恢复回来还是锁着。

ALTER TABLE mt_meta.view_def
    ADD COLUMN lock_mode      text        NOT NULL DEFAULT 'collaborative'
        CHECK (lock_mode IN ('collaborative', 'locked')),
    ADD COLUMN locked_by      uuid,
    ADD COLUMN locked_at      timestamptz,
    ADD COLUMN config_version bigint      NOT NULL DEFAULT 1;

COMMENT ON COLUMN mt_meta.view_def.lock_mode IS 'V4 视图锁：collaborative 协作中 / locked 锁定（管理员先解锁才能改）';
COMMENT ON COLUMN mt_meta.view_def.config_version IS '配置版本：保存配置、改名、锁定 / 解锁、系统清理都 +1；PATCH 带旧版本 → 412';

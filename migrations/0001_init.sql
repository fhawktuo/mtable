-- M0 地基：只放实例表。元数据表（workspace/base/table/field/view…）与记录表在 M1 的迁移里加。
--
-- 约定：id 用 uuid（应用侧生成 UUIDv7）；时间一律 timestamptz；表名小写单数；蛇形命名。
CREATE SCHEMA IF NOT EXISTS mt_meta;

-- 单行表：PK 恒为 true，天然只能有一行。/readyz 读它证明 meta 池可读；首次启动写入实例 ID。
CREATE TABLE IF NOT EXISTS mt_meta.instance (
    singleton    boolean      PRIMARY KEY DEFAULT true CHECK (singleton),
    instance_id  uuid         NOT NULL,
    installed_at timestamptz  NOT NULL DEFAULT now(),
    app_version  text         NOT NULL
);

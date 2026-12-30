-- 0025 · 系统设置（合同 docs/API-M9.md §1）。
--
-- 一份 JSON 文档、单行：页面上能改、改完运行时生效的东西都在这里（时区、上限、保留期、LDAP、文件存储……）。
-- 升级后首次启动若没有这一行，服务把原来的环境变量导入一次；之后只认这张表，不再读那些变量。
-- 密钥类字段（LDAP 密码、S3 密钥）在文档里是密文，接口返回时脱敏。
-- version 给页面做乐观锁：PUT 带的版本不对回 412。
CREATE TABLE mt_meta.app_setting (
    id         smallint PRIMARY KEY CHECK (id = 1),
    doc        jsonb NOT NULL,
    version    bigint NOT NULL DEFAULT 1,
    updated_by uuid REFERENCES mt_meta.app_user (id),          -- 首次从环境变量导入时为空
    updated_at timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now())
);
COMMENT ON TABLE mt_meta.app_setting IS '系统设置：单行 JSON 文档（合同 API-M9 §1）；密钥字段存密文，接口脱敏返回。';
COMMENT ON COLUMN mt_meta.app_setting.version IS '每改一次加一；PUT 带旧版本回 412 VERSION_CONFLICT。';


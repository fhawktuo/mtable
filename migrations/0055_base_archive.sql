-- 迁移包校验只用服务器保存的密钥，不信任上传者提供的摘要。
CREATE TABLE mt_meta.archive_secret(singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton), secret text NOT NULL);
CREATE TABLE mt_meta.archive_restore (
 package_id uuid NOT NULL, name text NOT NULL, base_id uuid NOT NULL REFERENCES mt_meta.base(id) ON DELETE CASCADE,
 PRIMARY KEY(package_id,name)
);

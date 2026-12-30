-- 0046 · A3 视图级可见角色。NULL 保持现有访问方式；空数组仅 owner 会话可恢复。
ALTER TABLE mt_meta.view_def
    ADD COLUMN visible_roles text[];

ALTER TABLE mt_meta.view_def
    ADD CONSTRAINT view_visible_roles_valid CHECK (
        visible_roles IS NULL OR
        visible_roles <@ ARRAY['viewer', 'commenter', 'editor', 'admin', 'owner']::text[]
    );

COMMENT ON COLUMN mt_meta.view_def.visible_roles IS
    'A3 视图可见角色白名单；NULL 表示不限制，空数组仅 owner 会话可见';

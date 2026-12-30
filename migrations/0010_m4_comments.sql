-- 0010 · M4「能协作」第五步：评论、关注记录、通知的来源（合同 docs/API-M4.md §5、§6）。
--
-- 评论挂在记录上（也可以指向某个单元格 field_id）；根评论是一条「讨论」，下面一层回复。
-- 删除是软删除：正文清空、回复保留，楼不断。解决 / 重开只对根评论。
-- 记录、表、Base 删了之后评论不清理（软删的东西本来就还在）。
CREATE TABLE mt_meta.record_comment (
    id                uuid PRIMARY KEY,
    table_id          uuid NOT NULL REFERENCES mt_meta.table_def (id),
    record_id         uuid NOT NULL,
    field_id          uuid,
    parent_id         uuid REFERENCES mt_meta.record_comment (id),
    author_id         uuid NOT NULL REFERENCES mt_meta.app_user (id),
    -- 纯文本，保留换行；软删除后清空
    body              text NOT NULL,
    -- 被提及的人（文本里的 @名字 只是文本，谁被提及以这个数组为准）
    mention_user_ids  uuid[] NOT NULL DEFAULT '{}',
    resolved_at       timestamptz,
    resolved_by       uuid,
    deleted_at        timestamptz,
    created_at        timestamptz NOT NULL DEFAULT now(),
    updated_at        timestamptz NOT NULL DEFAULT now()
);
COMMENT ON TABLE mt_meta.record_comment IS '记录 / 单元格的评论：根评论 = 一条讨论，下面一层回复。软删除。';
CREATE INDEX record_comment_record_idx ON mt_meta.record_comment (record_id, created_at, id);
CREATE INDEX record_comment_table_idx ON mt_meta.record_comment (table_id, created_at DESC, id DESC)
    WHERE parent_id IS NULL AND deleted_at IS NULL;
CREATE INDEX record_comment_root_idx ON mt_meta.record_comment (parent_id) WHERE parent_id IS NOT NULL;

-- 表情回应：同一人对同一条评论的同一个表情只有一行；再点一次 = 删掉这行
CREATE TABLE mt_meta.comment_reaction (
    comment_id  uuid NOT NULL REFERENCES mt_meta.record_comment (id) ON DELETE CASCADE,
    user_id     uuid NOT NULL,
    emoji       text NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (comment_id, user_id, emoji)
);

-- 关注记录：这条被别人改了 / 删了要通知我
CREATE TABLE mt_meta.record_watch (
    record_id   uuid NOT NULL,
    table_id    uuid NOT NULL,
    user_id     uuid NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (record_id, user_id)
);
CREATE INDEX record_watch_user_idx ON mt_meta.record_watch (user_id);

-- 通知多了来源：M3 只有自动化发的一种
ALTER TABLE mt_meta.notification
    ADD COLUMN kind        text NOT NULL DEFAULT 'automation'
        CHECK (kind IN ('automation', 'mention', 'record_updated', 'form_submitted')),
    ADD COLUMN actor_id    uuid,
    ADD COLUMN comment_id  uuid;
COMMENT ON COLUMN mt_meta.notification.kind IS 'automation | mention | record_updated | form_submitted';
COMMENT ON COLUMN mt_meta.notification.actor_id IS '是谁引起的；自动化 / 匿名表单为 NULL';

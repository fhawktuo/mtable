-- 0003 · M2「能看」：仪表盘、组件、表单分享。
--
-- 仪表盘是 Base 下与表平级的独立实体（不是视图）：一个仪表盘由若干组件拼成，每个组件自带数据源（source）
-- 与 12 栅格布局（layout）。拆成两张表而不是一个 jsonb 数组，是为了能单独改一个组件、单独排它的位置。
-- 表单分享：一个视图最多一个 token；轮换 = 覆盖写。token 泄漏只需轮换，不必删视图。

-- ══ 仪表盘 ══
CREATE TABLE mt_meta.dashboard (
    id         uuid        PRIMARY KEY,
    base_id    uuid        NOT NULL REFERENCES mt_meta.base (id),
    name       text        NOT NULL,
    position   bigint      NOT NULL DEFAULT 1024,
    created_by uuid,
    created_at timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    updated_at timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    deleted_at timestamptz
);
COMMENT ON TABLE mt_meta.dashboard IS '仪表盘：Base 下与表平级，由组件拼成。';
CREATE UNIQUE INDEX dashboard_name_live_unique ON mt_meta.dashboard (base_id, name) WHERE deleted_at IS NULL;
CREATE INDEX dashboard_live_idx ON mt_meta.dashboard (base_id, position) WHERE deleted_at IS NULL;

-- ══ 组件 ══
CREATE TABLE mt_meta.dashboard_widget (
    id           uuid   PRIMARY KEY,
    dashboard_id uuid   NOT NULL REFERENCES mt_meta.dashboard (id),
    type         text   NOT NULL CHECK (type IN ('metric', 'bar', 'hbar', 'pie', 'line', 'area', 'table', 'pivot', 'text')),
    title        text   NOT NULL DEFAULT '',
    source       jsonb  NOT NULL DEFAULT '{}',
    layout       jsonb  NOT NULL DEFAULT '{"x": 0, "y": 0, "w": 6, "h": 8}',
    position     bigint NOT NULL DEFAULT 1024,
    created_at   timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    updated_at   timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    deleted_at   timestamptz
);
COMMENT ON TABLE mt_meta.dashboard_widget IS '仪表盘组件：type 决定 source 的形状（合同 API-M2 §3.3），layout 是 12 栅格位置。';
CREATE INDEX dashboard_widget_live_idx ON mt_meta.dashboard_widget (dashboard_id, position) WHERE deleted_at IS NULL;

-- ══ 表单分享 ══
CREATE TABLE mt_meta.view_share (
    view_id    uuid        PRIMARY KEY REFERENCES mt_meta.view_def (id),
    token      text        NOT NULL,
    created_at timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    CONSTRAINT view_share_token_unique UNIQUE (token)
);
COMMENT ON TABLE mt_meta.view_share IS '视图的公开分享凭证。目前只有表单视图用；一个视图最多一个 token。';
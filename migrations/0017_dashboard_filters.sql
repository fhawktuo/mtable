CREATE TABLE mt_meta.dashboard_filter (
    id uuid PRIMARY KEY,
    dashboard_id uuid NOT NULL REFERENCES mt_meta.dashboard(id),
    label text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('date', 'select', 'timeGrain')),
    bindings jsonb NOT NULL DEFAULT '{}',
    value jsonb,
    applies_to jsonb NOT NULL DEFAULT '{"mode":"all"}',
    parent_id uuid CHECK (parent_id IS NULL),
    required boolean NOT NULL DEFAULT false,
    position bigint NOT NULL DEFAULT 1024,
    created_at timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    updated_at timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    deleted_at timestamptz
);
CREATE INDEX dashboard_filter_live_idx ON mt_meta.dashboard_filter (dashboard_id, position) WHERE deleted_at IS NULL;

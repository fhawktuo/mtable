-- 手动文件处理方案及运行快照。
CREATE TABLE mt_meta.import_plan (
    id uuid PRIMARY KEY,
    base_id uuid NOT NULL REFERENCES mt_meta.base(id),
    name text NOT NULL,
    draft jsonb NOT NULL,
    published jsonb,
    version integer NOT NULL DEFAULT 0,
    revision bigint NOT NULL DEFAULT 1,
    created_by uuid NOT NULL REFERENCES mt_meta.app_user(id),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    deleted_at timestamptz
);
CREATE INDEX import_plan_base_idx ON mt_meta.import_plan(base_id) WHERE deleted_at IS NULL;

CREATE TABLE mt_meta.model_connection (
    id uuid PRIMARY KEY,
    name text NOT NULL,
    endpoint text NOT NULL,
    model text NOT NULL,
    secret bytea NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE mt_meta.import_plan_run (
    id uuid PRIMARY KEY,
    plan_id uuid NOT NULL REFERENCES mt_meta.import_plan(id),
    plan_version integer NOT NULL,
    config jsonb NOT NULL,
    file_name text NOT NULL,
    sheet_name text NOT NULL,
    requested_by uuid NOT NULL REFERENCES mt_meta.app_user(id),
    status text NOT NULL CHECK (status IN ('processing', 'review', 'writing', 'done', 'partial', 'failed', 'cancelled')),
    lease_token uuid,
    lease_until timestamptz,
    error text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX import_plan_run_plan_idx ON mt_meta.import_plan_run(plan_id, created_at DESC);

CREATE TABLE mt_meta.import_plan_row (
    run_id uuid NOT NULL REFERENCES mt_meta.import_plan_run(id) ON DELETE CASCADE,
    row_number bigint NOT NULL,
    source jsonb NOT NULL,
    result jsonb,
    PRIMARY KEY(run_id, row_number)
);

-- 与业务记录同事务写入，进程中断后可安全恢复。
CREATE TABLE mt_data.import_plan_applied (
    run_id uuid NOT NULL,
    row_number bigint NOT NULL,
    record_id uuid NOT NULL,
    PRIMARY KEY(run_id, row_number)
);

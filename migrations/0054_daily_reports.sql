CREATE TABLE mt_meta.daily_report (
 dashboard_id uuid NOT NULL REFERENCES mt_meta.dashboard(id) ON DELETE CASCADE,
 user_id uuid NOT NULL, zone text NOT NULL, send_time time NOT NULL,
 widget_ids uuid[] NOT NULL, enabled boolean NOT NULL, email boolean NOT NULL,
 PRIMARY KEY(dashboard_id,user_id)
);
CREATE TABLE mt_meta.daily_issue (
 dashboard_id uuid NOT NULL, user_id uuid NOT NULL, day date NOT NULL,
 lease_until timestamptz NOT NULL, attempts int NOT NULL DEFAULT 1,
 created_at timestamptz NOT NULL DEFAULT now(), content jsonb, status text NOT NULL DEFAULT 'pending',
 PRIMARY KEY(dashboard_id,user_id,day),
 FOREIGN KEY (dashboard_id,user_id) REFERENCES mt_meta.daily_report ON DELETE CASCADE
);
CREATE INDEX daily_issue_expiry ON mt_meta.daily_issue(created_at);

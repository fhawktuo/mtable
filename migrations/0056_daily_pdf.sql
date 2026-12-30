ALTER TABLE mt_meta.daily_issue ADD COLUMN pdf bytea;
ALTER TABLE mt_meta.daily_report ADD COLUMN attach_pdf boolean NOT NULL DEFAULT false;

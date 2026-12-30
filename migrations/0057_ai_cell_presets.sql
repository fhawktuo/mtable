CREATE TABLE mt_meta.ai_field_preset (
  field_id uuid PRIMARY KEY REFERENCES mt_meta.field(id) ON DELETE CASCADE,
  config jsonb NOT NULL
);

CREATE TABLE mt_data.ai_cell_input (
  record_id uuid NOT NULL REFERENCES mt_data.record(id) ON DELETE CASCADE,
  field_id uuid NOT NULL REFERENCES mt_meta.field(id) ON DELETE CASCADE,
  input_ids uuid[] NOT NULL,
  digest bytea NOT NULL,
  CONSTRAINT ai_cell_input_pk PRIMARY KEY (record_id, field_id)
);

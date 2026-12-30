ALTER TABLE mt_meta.field DROP CONSTRAINT field_type_check;
ALTER TABLE mt_meta.field ADD CONSTRAINT field_type_check CHECK (type IN (
  'singleLineText', 'longText', 'number', 'autoNumber', 'singleSelect', 'multiSelect', 'checkbox',
  'date', 'dateTime', 'createdAt', 'updatedAt', 'button', 'attachment',
  'link', 'rollup', 'conditionalRollup', 'formula','collaborator','createdBy','updatedBy'));

CREATE TABLE mt_meta.table_policy (
    table_id uuid NOT NULL REFERENCES mt_meta.table_def(id) ON DELETE CASCADE,
    role text NOT NULL CHECK (role IN ('viewer','commenter','editor','admin')),
    revision bigint NOT NULL CHECK (revision > 0),
    rules jsonb NOT NULL,
    updated_by uuid NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (table_id, role)
);

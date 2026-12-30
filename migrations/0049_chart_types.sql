ALTER TABLE mt_meta.dashboard_widget DROP CONSTRAINT dashboard_widget_type_check,
  ADD CONSTRAINT dashboard_widget_type_check CHECK (type IN
  ('metric','bar','hbar','pie','line','area','table','pivot','text','funnel','gauge','radar','scatter'));

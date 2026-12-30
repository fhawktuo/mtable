-- 按事件而非时间戳关联快照；重跑不复用自动扇出键。
CREATE UNIQUE INDEX automation_event_once ON mt_meta.automation_run
    (automation_id, (trigger->>'eventId')) WHERE trigger ? 'eventId';

CREATE OR REPLACE FUNCTION mt_meta.fan_out_automations(p_event_ids uuid[]) RETURNS integer
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, mt_meta AS $$
DECLARE
    _n integer := 0;
BEGIN
    INSERT INTO mt_meta.automation_run (id, automation_id, base_id, status, trigger, created_at)
    SELECT gen_random_uuid(), a.id, a.base_id, 'queued',
           jsonb_build_object(
               'type', a.trigger->>'type',
               'recordId', e.record_id,
               'eventId', e.id,
               'viewId', CASE WHEN a.trigger->>'type' = 'form_submitted'
                              THEN e.source->>'formViewId' END,
               'manual', false),
           e.occurred_at
    FROM mt_meta.change_event e
    JOIN mt_meta.automation a ON a.table_id = e.table_id
    WHERE e.id = ANY(p_event_ids)
      AND e.actor_kind <> 'automation'
      AND NOT e.is_cascade
      AND e.source->>'undoOf' IS NULL
      AND a.deleted_at IS NULL
      AND a.active
      AND a.published_at IS NOT NULL
      AND (
            (a.trigger->>'type' = 'record_created' AND e.op = 'insert')
         OR (a.trigger->>'type' = 'record_deleted' AND e.op = 'delete' AND e.before IS NOT NULL)
         OR (a.trigger->>'type' = 'record_updated' AND e.op = 'update'
             AND (CASE WHEN jsonb_typeof(a.trigger->'config'->'watchFieldIds') = 'array'
                       THEN jsonb_array_length(a.trigger->'config'->'watchFieldIds')
                       ELSE 0 END = 0
              OR EXISTS (SELECT 1 FROM jsonb_array_elements_text(a.trigger->'config'->'watchFieldIds') w
                         WHERE w.value::uuid = ANY(e.changed_field_ids))))
         OR (a.trigger->>'type' = 'record_enters_condition' AND e.op = 'update')
         OR (a.trigger->>'type' = 'form_submitted' AND e.op = 'insert'
             AND e.source->>'formViewId' = a.trigger->'config'->>'viewId')
      ) ON CONFLICT DO NOTHING;
    GET DIAGNOSTICS _n = ROW_COUNT;
    RETURN _n;
END $$;

import { expect, it } from 'vitest';
import { createDb, insertRecordRow } from '../../../mock/db';
import { createFieldEntity, createTableFromInput } from '../../../mock/handlers-schema';
import { runQuery } from '../../../mock/handlers-records';

it('分组游标只在相同时区下继续翻页', () => {
  const db = createDb();
  const table = createTableFromInput(db, [...db.bases.values()][0]!, { name: '发生时间' });
  const when = createFieldEntity(db, table, { name: '时刻', type: 'dateTime' });
  for (const value of ['2026-09-06T00:00:00Z', '2026-09-06T19:00:00Z']) {
    insertRecordRow(db, table.id, { [when.id]: value }, db.clock());
  }
  const source = { tableId: table.id, saved: { filter: null, sort: [] } };
  const query = { groupBy: [{ fieldId: when.id, granularity: 'day' }], timeZone: 'UTC', limit: 1 };
  const first = runQuery(db, source, query);
  const cursor = first.page.nextCursor;
  expect(cursor).toBeTruthy();
  expect(runQuery(db, source, { ...query, cursor }).records[0]?.id).not.toBe(first.records[0]?.id);
  expect(() => runQuery(db, source, { ...query, cursor, timeZone: 'Pacific/Kiritimati' }))
    .toThrowError(expect.objectContaining({ code: 'CURSOR_STALE' }));
});

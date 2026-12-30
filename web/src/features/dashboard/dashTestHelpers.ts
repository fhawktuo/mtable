import type { Field, RecordItem } from '../../api/types.js';
import type { WidgetSource, WidgetType } from '../../api/types-m2-dash.js';
import { computeWidgetData } from '../../shared/dashStats.js';

/** 测试用：直接喂记录算一个组件的数据（与 mock 服务端同一套逻辑） */
export function computeWidgetDataOfRows(type: WidgetType, source: WidgetSource, rows: RecordItem[], fields: Field[], nowMs = Date.now()) {
  return computeWidgetData({ type, source, rows, fields, timeZone: 'Asia/Shanghai', nowMs });
}
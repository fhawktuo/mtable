import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { ConfigProvider } from 'antd';
import { DashboardSnapshot, type SnapshotData } from './features/dashboard/DashboardSnapshot';
import { antdTheme } from './theme/antdTheme';
import './index.css';

const source = document.getElementById('report-data');
const root = document.getElementById('report-root');
if (source && root) {
  const { day, snapshot } = JSON.parse(source.textContent ?? '') as { day: string; snapshot: SnapshotData };
  const application = createRoot(root);
  flushSync(() => application.render(<ConfigProvider theme={antdTheme}><DashboardSnapshot day={day} snapshot={snapshot} /></ConfigProvider>));
}

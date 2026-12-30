import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { createBrowserRouter, RouterProvider } from 'react-router';
import { App as AntdApp, ConfigProvider } from 'antd';
import zhCN from 'antd/locale/zh_CN';
import dayjs from 'dayjs';
import 'dayjs/locale/zh-cn';
import { antdTheme } from './theme/antdTheme';
import { App } from './app/App';
import { DraftBoundary } from './app/DraftBoundary';
import { installGlobalDiag } from './shared/diag';
import './index.css';

dayjs.locale('zh-cn');
// 未捕获异常 / 未处理的 Promise 拒绝进前端诊断缓冲（账号设置 →「诊断」里能看、能复制）
installGlobalDiag();

const root = document.getElementById('root');
if (root) {
  // 使用数据路由拦截浏览器前进/后退。AntdApp 内的弹层也需要 Link 的路由上下文。
  const router = createBrowserRouter([{
    path: '*',
    element: <AntdApp className="h-full"><DraftBoundary><App /></DraftBoundary></AntdApp>,
  }]);
  createRoot(root).render(
    <StrictMode>
      <ConfigProvider locale={zhCN} theme={antdTheme}>
        <RouterProvider router={router} />
      </ConfigProvider>
    </StrictMode>,
  );
}

if (import.meta.env.PROD && 'serviceWorker' in navigator) {
  void navigator.serviceWorker.register('/sw.js').catch(() => undefined);
}

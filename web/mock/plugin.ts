import { registerPreviewRoutes } from './handlers-preview.js';
import { identity } from './permissions.js';
import { requestUser } from './handlers-auth.js';
import type { IncomingMessage, ServerResponse } from 'node:http';
import type { Plugin, ViteDevServer } from 'vite';
import { createDb } from './db.js';
import { registerRecordRoutes } from './handlers-records.js';
import { registerSchemaRoutes } from './handlers-schema.js';
import { registerViewRoutes } from './handlers-views.js';
import { registerDashboardRoutes } from './handlers-dash.js';
import { registerAutomationRoutes } from './handlers-automations.js';
import { registerWebhookRoutes } from './handlers-webhooks.js';
import { registerNotificationRoutes } from './handlers-notifications.js';
import { isPublicAuthPath, registerAuthRoutes, requireLogin } from './handlers-auth.js';
import { registerMemberRoutes } from './handlers-members.js';
import { registerCommentRoutes } from './handlers-comments.js';
import { registerJobRoutes } from './handlers-jobs.js';
import { registerLiveRoutes } from './live.js';
import { Router } from './router.js';
import { HttpError, readJsonBody, readMultipart, sendError } from './util.js';
import { registerImportRoutes } from './handlers-imports.js';
import { registerImportPlanRoutes } from './handlers-import-plans.js';
import { registerFileRoutes } from './handlers-files.js';
import { registerTrashRoutes } from './handlers-trash.js';
import { isMcpPath, registerMcpRoutes } from './handlers-mcp.js';
import { registerSettingRoutes } from './handlers-settings.js';
import { registerAuditRoutes } from './handlers-audit.js';
import { registerLlmCallRoutes } from './handlers-llm-calls.js';
import { registerShareRoutes } from './handlers-shares.js';
import { registerHookRoutes } from './handlers-hooks.js';

// 这些动作由前端直接 POST，不需要 Content-Type。带正文时仍走原有解析与校验。
const bodylessActions = new Set([
  '/transactions/:transactionId/undo', '/trash/:kind/:id/restore', '/auth/logout',
  '/invites/:id/rotate', '/views/:viewId/share/rotate', '/public-links/:id/rotate',
  '/settings/storage/jobs/:id/cancel', '/automations/:id/hook-endpoint/rotate',
]);

export function createMockRouter(db: ReturnType<typeof createDb>) {
  const router = new Router();
  registerSchemaRoutes(router, db);
  registerRecordRoutes(router, db);
  registerViewRoutes(router, db);
  registerShareRoutes(router, db);
  registerHookRoutes(router, db);
  registerDashboardRoutes(router, db);
  registerWebhookRoutes(router, db);
  registerAutomationRoutes(router, db);
  registerNotificationRoutes(router, db);
  registerAuthRoutes(router, db);
  registerMemberRoutes(router, db);
  registerCommentRoutes(router, db);
  registerJobRoutes(router, db);
  registerImportRoutes(router, db);
  registerImportPlanRoutes(router, db);
  registerFileRoutes(router, db);
  registerTrashRoutes(router, db);
  registerMcpRoutes(router, db);
  registerSettingRoutes(router, db);
  registerAuditRoutes(router, db);
  registerLlmCallRoutes(router, db);
  registerLiveRoutes(router, db);
  registerPreviewRoutes(router, db);
  return router;
}

/**
 * 内存 mock：实现合同全部端点（MT_MOCK=1 时由 vite.config 挂到 /api/v1）。
 * 只在 dev server 里存在，生产构建不包含。
 */
export function mockApiPlugin(): Plugin {
  return {
    name: 'mtable-mock-api',
    apply: 'serve',
    configureServer(server: ViteDevServer) {
      const db = createDb();
      const router = createMockRouter(db);

      server.middlewares.use('/api/v1', async (req: IncomingMessage, res: ServerResponse) => {
        const started = Date.now();
        try {
          const url = new URL(req.url ?? '/', 'http://mtable.mock');
          const path = url.pathname.replace(/\/+$/, '') || '/';
          const method = (req.method ?? 'GET').toUpperCase();
          const resolved = router.resolve(method, path);
          if ('status' in resolved) {
            if (resolved.status === 405) res.setHeader('Allow', allowedMethods(router, path));
            throw new HttpError(resolved.status, resolved.status === 405 ? 'METHOD_NOT_ALLOWED' : 'RESOURCE_NOT_FOUND', `没有这个接口：${method} ${path}`);
          }
          // 和真后端一样：不是公开接口就得登录（mock 默认带着 owner 身份）
          // /mcp 自己认 key（合同 API-M6 §1.2），不走登录门
          if (!isPublicAuthPath(path) && !isMcpPath(path)) requireLogin(req, db);
          // DELETE /presence 要带请求体（说自己在哪个格子不编辑了）
          // 导入上传是 multipart，其余都收 JSON
          const isMultipart = String(req.headers['content-type'] ?? '').toLowerCase().includes('multipart/form-data');
          const emptyAction = method === 'POST' && bodylessActions.has(resolved.route.pattern)
            && !req.headers['transfer-encoding'] && Number(req.headers['content-length'] ?? 0) === 0;
          const skipBody = method === 'GET' || (method === 'DELETE' && path !== '/presence') || emptyAction;
          const body = skipBody ? undefined : isMultipart ? await readMultipart(req) : await readJsonBody(req);
          await identity.run(isPublicAuthPath(path) ? '' : requestUser(req, db).id, () => resolved.route.handler(req, res, resolved.params, url.searchParams, body));
          server.config.logger.info(`  [mock] ${method} ${path} → ${res.statusCode} (${Date.now() - started}ms)`, { timestamp: true });
        } catch (err) {
          sendError(res, err);
          server.config.logger.info(`  [mock] ${req.method} ${req.url} → ${res.statusCode} ${err instanceof HttpError ? err.code : String(err)}`, { timestamp: true });
        }
      });

      server.config.logger.info('  [mock] /api/v1 已启用内存 mock（预置 Base「家庭经营」）', { timestamp: true });
    },
  };
}

function allowedMethods(router: Router, path: string): string {
  return router.routesWithOptions(path).join(', ');
}

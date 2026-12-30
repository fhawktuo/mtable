import type { IncomingMessage, ServerResponse } from 'node:http';

export type Params = Record<string, string>;
export type Handler = (req: IncomingMessage, res: ServerResponse, params: Params, query: URLSearchParams, body: unknown) => Promise<void>;

export interface Route {
  method: string;
  pattern: string;
  handler: Handler;
}

/** 把 /bases/:baseId/tables 编译成匹配器 */
export function matchPath(pattern: string, path: string): Params | null {
  const pp = pattern.split('/').filter(Boolean);
  const xp = path.split('/').filter(Boolean);
  if (pp.length !== xp.length) return null;
  const params: Params = {};
  for (let i = 0; i < pp.length; i += 1) {
    const p = pp[i]!;
    const x = decodeURIComponent(xp[i]!);
    if (p.startsWith(':')) params[p.slice(1)] = x;
    else if (p !== x) return null;
  }
  return params;
}

export class Router {
  private routes: Route[] = [];


  add(method: string, pattern: string, handler: Handler): this {
    this.routes.push({ method, pattern, handler });
    return this;
  }

  get(pattern: string, handler: Handler): this { return this.add('GET', pattern, handler); }
  post(pattern: string, handler: Handler): this { return this.add('POST', pattern, handler); }
  patch(pattern: string, handler: Handler): this { return this.add('PATCH', pattern, handler); }
  put(pattern: string, handler: Handler): this { return this.add('PUT', pattern, handler); }
  delete(pattern: string, handler: Handler): this { return this.add('DELETE', pattern, handler); }

  /** 路径存在时列出允许的方法（405 用） */
  routesWithOptions(path: string): string[] {
    return this.routes.filter((r) => matchPath(r.pattern, path)).map((r) => r.method);
  }

  /** 返回匹配到的路由；路径存在但方法不对时 method 为 null */
  resolve(method: string, path: string): { route: Route; params: Params } | { status: 404 | 405 } {
    let pathExists = false;
    for (const route of this.routes) {
      const params = matchPath(route.pattern, path);
      if (params) {
        if (route.method === method) return { route, params };
        pathExists = true;
      }
    }
    return pathExists ? { status: 405 } : { status: 404 };
  }
}

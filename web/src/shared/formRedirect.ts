/**
 * X2 跳转地址规则（合同 API-M2 §2.6.1）——搭建器预检、成功页与 mock 共用一份。
 * 允许名单只在服务端查（general.formRedirectHosts），这里不管。
 */

export const MAX_REDIRECT_URL_CHARS = 2048;

/** 与服务端 normalize_redirect_url 同规则：去首尾空白后判形状；返回问题文案或 null。 */
export function redirectUrlProblem(raw: string): string | null {
  const url = raw.trim();
  if (!url) return null;
  if ([...url].length > MAX_REDIRECT_URL_CHARS) return '跳转地址最多 2048 个字符';
  if (/\s|\\/u.test(url) || [...url].some((ch) => ch.charCodeAt(0) < 0x20)) return '跳转地址不能包含空白、控制字符或反斜杠';
  if (url.startsWith('/')) {
    return url.startsWith('//') ? '不能用 //host 这种协议相对地址；请写 /path 或 https://host/path' : null;
  }
  if (/^https:\/\//i.test(url)) {
    if (url.length <= 8) return '跳转地址缺少域名';
    try {
      const u = new URL(url);
      if (!u.host) return '跳转地址缺少域名';
      if (u.username || u.password) return '跳转地址不能带用户名或密码';
      return null;
    } catch {
      return '跳转地址不是合法的完整地址';
    }
  }
  return '跳转地址只能是站内路径（以 / 开头）或 https:// 开头的完整地址';
}

/** 页面上只信站内路径或 https：其余（//host、/\\host、javascript:、data:、含空白等）一律不跳 */
export function safeRedirectTarget(url: string | null | undefined): string | null {
  if (!url || /\s|\\/u.test(url)) return null;
  if (url.startsWith('/')) return url.startsWith('//') ? null : url;
  if (/^https:\/\/[^/\s]+/i.test(url)) return url;
  return null;
}

/** 成功页上展示的目标：站内显示「本站」，否则显示域名 */
export function redirectHostOf(url: string): string {
  if (url.startsWith('/')) return '本站';
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

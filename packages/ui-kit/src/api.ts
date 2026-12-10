/**
 * /v1 API 客户端（Bearer 能力分级不变；token 仅存浏览器 localStorage）。
 * 所有请求同源于守护进程（/ui 由 cogmem 本体挂载），跨机部署时改 base。
 */

const K_BASE = "cogmem.base";
const K_TOKEN = "cogmem.token";
const K_WS = "cogmem.ws";

export function getBase(): string {
  return localStorage.getItem(K_BASE) || location.origin;
}
export function getToken(): string {
  return localStorage.getItem(K_TOKEN) || "";
}
export function getWs(): string {
  return localStorage.getItem(K_WS) || "default";
}
export function saveCfg(base: string, token: string, ws: string) {
  localStorage.setItem(K_BASE, base.trim().replace(/\/$/, ""));
  localStorage.setItem(K_TOKEN, token.trim());
  localStorage.setItem(K_WS, ws.trim() || "default");
}

/** 清除手动覆盖，回到自动连接：base 回落 location.origin（桌面壳每次
   启动经初始化脚本重种 token），ws 回落 default。 */
export function clearCfg() {
  localStorage.removeItem(K_BASE);
  localStorage.removeItem(K_TOKEN);
  localStorage.removeItem(K_WS);
}

export class ApiError extends Error {
  status: number;
  body: unknown;
  constructor(status: number, message: string, body: unknown) {
    super(message);
    this.status = status;
    this.body = body;
  }
}

async function request(
  method: string,
  path: string,
  body?: unknown,
): Promise<any> {
  const headers: Record<string, string> = {};
  const token = getToken();
  if (token) headers["authorization"] = `Bearer ${token}`;
  if (body !== undefined) headers["content-type"] = "application/json";
  const resp = await fetch(getBase() + path, {
    method,
    headers,
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const text = await resp.text();
  let parsed: unknown = null;
  try {
    parsed = text ? JSON.parse(text) : null;
  } catch {
    parsed = text;
  }
  if (!resp.ok) {
    const msg =
      (parsed as any)?.error ?? `HTTP ${resp.status}`;
    throw new ApiError(resp.status, String(msg), parsed);
  }
  return parsed;
}

export const api = {
  get: (path: string) => request("GET", path),
  post: (path: string, body?: unknown) => request("POST", path, body ?? {}),
  put: (path: string, body?: unknown) => request("PUT", path, body ?? {}),
  del: (path: string) => request("DELETE", path),
};

/** 导出下载（二进制/明文 JSON 都走这里；passphrase 走专用头）。 */
export async function downloadExport(
  plain: boolean,
  passphrase: string,
): Promise<void> {
  const headers: Record<string, string> = {
    authorization: `Bearer ${getToken()}`,
  };
  if (!plain && passphrase) headers["x-cogmem-passphrase"] = passphrase;
  const qs = plain ? "?plain=1" : "";
  const resp = await fetch(getBase() + `/v1/export${qs}`, { headers });
  if (!resp.ok) {
    throw new ApiError(resp.status, `导出失败 HTTP ${resp.status}`, null);
  }
  const blob = await resp.blob();
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = `cogmem-${getWs()}-okf${plain ? ".json" : ".bin"}`;
  a.click();
  URL.revokeObjectURL(url);
}

/** Markdown 开放可读导出下载（PRD P0「JSON/Markdown」；admin，无需口令）。 */
export async function downloadExportMarkdown(): Promise<void> {
  const resp = await fetch(getBase() + "/v1/export?format=markdown", {
    headers: { authorization: `Bearer ${getToken()}` },
  });
  if (!resp.ok) {
    throw new ApiError(resp.status, `Markdown 导出失败 HTTP ${resp.status}`, null);
  }
  const blob = await resp.blob();
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = `cogmem-${getWs()}-memories.md`;
  a.click();
  URL.revokeObjectURL(url);
}

export function uuid(): string {
  return crypto.randomUUID
    ? crypto.randomUUID()
    : `${Date.now()}-${Math.random().toString(36).slice(2)}`;
}
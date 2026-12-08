/**
 * 模块级视图缓存（FX2 原型对齐波）：App 的 renderView 按 view 切换时组件
 * 重挂载，无缓存则每次打开都要重新拉取。这里按 key 保存最近一次加载结果：
 * 重进视图先以缓存即时渲染（打开即见数据），各视图的写路径与「重新加载」
 * 负责刷新缓存保持新鲜。key 约定 `${view}:${workspace_id}`。
 */
interface CacheEntry {
  /** 写入缓存的时刻（epoch ms），用于在界面上证明「即时打开」。 */
  at: number;
  data: unknown;
}

const store = new Map<string, CacheEntry>();

export const viewCache = {
  get<T>(key: string): { at: number; data: T } | null {
    const e = store.get(key);
    return e ? { at: e.at, data: e.data as T } : null;
  },
  set(key: string, data: unknown): void {
    store.set(key, { at: Date.now(), data });
  },
  remove(key: string): void {
    store.delete(key);
  },
  removePrefix(prefix: string): void {
    for (const k of [...store.keys()]) {
      if (k.startsWith(prefix)) store.delete(k);
    }
  },
};
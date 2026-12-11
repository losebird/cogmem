import { useEffect, useRef, useState } from "react";
import { api, getWs } from "./api";
import ChatView from "./components/ChatView";
import ContextChips from "./components/ContextChips";
import DistillQueue from "./components/DistillQueue";
import GraphView from "./components/GraphView";
import MemoriesView from "./components/MemoriesView";
import ImpasseCard from "./components/ImpasseCard";
import ActionAdvicesBanner from "./components/ActionAdvicesBanner";
import DigestReviewPanel from "./components/DigestReviewPanel";
import ExtendedMindWorkspace from "./components/ExtendedMindWorkspace";
import SkillWorldPanel from "./components/SkillWorldPanel";
import ThreadsView from "./components/ThreadsView";
// P9 追加导入
import { OnboardingWizard } from "./components/OnboardingWizard";
import RedlineView from "./components/RedlineView";
import SettingsView from "./components/SettingsView";
import WikiView from "./components/WikiView";
import MaterialsView from "./components/MaterialsView";
import IdentityView from "./components/IdentityView";
import { I18nProvider, useI18n } from "./i18n";
import { useShellPrefs, type ShellPrefs } from "./prefs";
import { ALL_ENTRIES, type ViewId } from "./shell/nav";
import { CommandPalette, type PaletteItem } from "./shell/CommandPalette";
import { Home } from "./shell/Home";
import { Sidebar } from "./shell/Sidebar";
import { TopBar } from "./shell/TopBar";

/** 六大既有模块（SPEC §5.1）保留为路由目标，不做替换。 */
const MODULE_VIEWS: ViewId[] = [
  "context",
  "skills",
  "workspace",
  "digest",
  "advice",
  "impasse",
];

function Shell({
  prefs,
  patch,
}: {
  prefs: ShellPrefs;
  patch: (p: Partial<ShellPrefs>) => void;
}) {
  const { t, lang } = useI18n();
  const [view, setView] = useState<ViewId>("home");
  // ── P7 对话助手追加块（并发合并：新状态只加在本块内） ──
  // 首页提问条带入的待问问题；记忆引用 chip 深链到检查器
  const [chatSeed, setChatSeed] = useState<string | null>(null);
  const [memInspector, setMemInspector] = useState<string | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const toastTimer = useRef<number>(0);
  const [health, setHealth] = useState({ ok: false, detail: "" });
  const [offline, setOffline] = useState(false);
  // P9 追加：首启向导门（fresh profile 且未完成 onboarding → 向导优先）
  const [onb, setOnb] = useState<{ fresh: boolean; completed: boolean } | null>(null);

  useEffect(() => {
    let live = true;
    api
      .get("/v1/onboarding/status")
      .then((s) => live && setOnb(s))
      .catch(() => live && setOnb(null)); // 401（未配令牌）等：不挡壳
    return () => {
      live = false;
    };
  }, []);

  // 健康轮询（5s 周期）：TopBar 指示器活体；连续 2 次失败 → 断连横幅
  // （浏览器侧无桌面壳 watcher：daemon 重启/端口变化时如实可见、恢复自隐）
  useEffect(() => {
    let live = true;
    let streak = 0;
    const poll = () => {
      if (!live) return;
      api
        .get("/v1/health")
        .then((h) => {
          if (!live) return;
          streak = 0;
          setOffline(false);
          setHealth({ ok: true, detail: String(h.version) });
        })
        .catch((e) => {
          if (!live) return;
          streak += 1;
          if (streak >= 2) setOffline(true);
          setHealth({ ok: false, detail: String(e.message ?? e) });
        });
    };
    poll();
    const id = window.setInterval(poll, 5000);
    return () => {
      live = false;
      window.clearInterval(id);
    };
  }, []);

  // ── FX wave 追加块（并发合并：新逻辑只加在本块内） ──
  // 连接自动且静默：健康检查确定失败后才弹出手动覆盖面板
  // （初始 { ok:false, detail:"" } 是「尚未检查」，不触发）；
  // 周期轮询下只在 ok→失败 转换时弹（wasOk 门），失败持续期间不反复弹
  const wasOk = useRef(true);
  useEffect(() => {
    if (!health.ok && health.detail && wasOk.current) setSettingsOpen(true);
    wasOk.current = health.ok;
  }, [health]);

  useEffect(() => {
    document.title = t("app.title");
  }, [lang, t]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setPaletteOpen((o) => !o);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const showToast = (msg: string) => {
    setToast(msg);
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 2500);
  };

  const go = (v: ViewId) => {
    setView(v);
    setPaletteOpen(false);
  };

  const rebuild = () => {
    api
      .post("/v1/rebuild")
      .then(() => showToast(t("toast.rebuild.ok")))
      .catch(() => showToast(t("toast.rebuild.fail")));
  };

  const mute = () => {
    const id = window.prompt(t("action.mute.prompt"));
    if (!id) return;
    api
      .post(`/v1/memories/${encodeURIComponent(id)}/mute`, {
        workspace_id: getWs(),
        mute: true,
      })
      .then(() => showToast(t("toast.mute.ok")))
      .catch(() => showToast(t("toast.mute.fail")));
  };

  // Ctrl+K 远端记忆检索：命中片段直接跳记忆页（三轮真机反馈：
  // 原先 palette 只匹配页面/命令，搜记忆内容永远搜不到）
  const searchMemories = async (
    q: string,
    deep: boolean,
  ): Promise<{ items: PaletteItem[]; degraded: boolean }> => {
    const out: PaletteItem[] = [];
    let degraded = false;
    try {
      const d = await api.get(
        `/v1/search?q=${encodeURIComponent(q)}&mode=${deep ? "deep" : "fast"}`,
      );
      degraded = Boolean(d?.degraded);
      out.push(
        ...(d?.hits ?? [])
          .slice(0, 8)
          .map((h: { ref_id: string; snippet: string; via_entity?: string }) => ({
            id: `mem:${h.ref_id}`,
            label: h.snippet.replace(/\s*\[".*\]$/, "").slice(0, 90),
            icon: "memory" as const,
            group: "memories" as const,
            // 实体辅助召回归因（检索波字段）：徽标如实标注命中来源实体
            badge: h.via_entity
              ? t("palette.via_entity", { name: h.via_entity })
              : undefined,
            // 精确定位：跳记忆页并直接打开该条检查器
            run: () => {
              setMemInspector(h.ref_id);
              go("memories");
            },
          })),
      );
    } catch {
      /* 记忆搜索失败不阻塞实体组 */
    }
    try {
      // 实体组源 = inspect 的 doc_entities.top（锚定度 top5）；旧代码对
      // inspect 的计数字段 .filter 必抛错被吞（实体组从未渲染）——一并修正
      const o = await api.get(
        `/v1/ontology/inspect?workspace_id=${encodeURIComponent(getWs())}`,
      );
      const needle = q.toLowerCase();
      out.push(
        ...((o?.doc_entities?.top ?? []) as any[])
          .filter((e: any) =>
            String(e.name ?? "").toLowerCase().includes(needle),
          )
          .slice(0, 5)
          .map((e: any) => ({
            id: `ent:${e.id}`,
            label: `${e.name ?? e.id} · ${t("palette.entities")}`,
            icon: "graph" as const,
            group: "entities" as const,
            run: () => go("graph"),
          })),
      );
    } catch {
      /* 本体不可达时仅记忆组 */
    }
    return { items: out, degraded };
  };

  const items: PaletteItem[] = [
    {
      id: "home",
      label: t("nav.home"),
      icon: "home",
      group: "pages",
      run: () => go("home"),
    },
    ...ALL_ENTRIES.map((e) => ({
      id: e.id,
      label: t(e.labelKey),
      icon: e.icon,
      group: "pages" as const,
      run: () => go(e.id),
    })),
    {
      id: "act-theme",
      label: t("action.theme"),
      icon: prefs.theme === "dark" ? "sun" : "moon",
      group: "actions",
      run: () => patch({ theme: prefs.theme === "dark" ? "light" : "dark" }),
    },
    {
      id: "act-density",
      label: t("action.density"),
      icon: "settings",
      group: "actions",
      run: () =>
        patch({
          density: prefs.density === "compact" ? "comfortable" : "compact",
        }),
    },
    {
      id: "act-rail",
      label: t("action.rail"),
      icon: "rail",
      group: "actions",
      run: () => patch({ rail: !prefs.rail }),
    },
    {
      id: "act-lang",
      label: t("action.lang"),
      icon: "globe",
      group: "actions",
      run: () => patch({ lang: lang === "zh" ? "en" : "zh" }),
    },
    {
      id: "act-settings",
      label: t("action.settings"),
      icon: "settings",
      group: "actions",
      run: () => setSettingsOpen(true),
    },
    {
      id: "act-rebuild",
      label: t("action.rebuild"),
      icon: "rebuild",
      group: "actions",
      run: rebuild,
    },
    { id: "act-mute", label: t("action.mute"), icon: "mute", group: "actions", run: mute },
  ];

  const renderView = () => {
    switch (view) {
      case "home":
        return (
          <Home
            onNavigate={go}
            onOpenSearch={() => setPaletteOpen(true)}
            onAsk={(q) => {
              setChatSeed(q);
              go("chat");
            }}
          />
        );
      case "memories":
        return <MemoriesView initialInspector={memInspector} />;
      case "chat":
        // ── P7 对话助手追加块（并发合并：新 case 只加在本块内） ──
        return (
          <ChatView
            seedQuestion={chatSeed}
            onSeedConsumed={() => setChatSeed(null)}
            onOpenMemory={(id) => {
              setMemInspector(id);
              go("memories");
            }}
          />
        );
      case "context":
        return <ContextChips />;
      case "skills":
        // ── FX2 追加块：技能页联动批量审阅（并发合并：只加在本块内） ──
        return <SkillWorldPanel onNavigate={go} />;
      case "workspace":
        return <ExtendedMindWorkspace />;
      case "digest":
        return <DigestReviewPanel />;
      case "advice":
        // ── FX2 四视图重做追加块（并发合并：新逻辑只加在本块内） ──
        // 预检 breakdown → 一键跳到「中断卡片」裁决
        return <ActionAdvicesBanner onOpenImpasse={() => go("impasse")} />;
      case "impasse":
        return <ImpasseCard />;
      case "threads":
        return <ThreadsView />;
      case "distill":
        return <DistillQueue />;
      case "graph":
        return <GraphView />;
      // P9 追加路由
      case "settings":
        return <SettingsView />;
      case "redline":
        return <RedlineView />;
      case "wiki":
        return <WikiView />;
      case "materials":
        return <MaterialsView />;
      case "identity":
        return <IdentityView />;
    }
  };

  // P9 追加：首启向导优先（fresh 且未完成）；无令牌/401 时 onb=null 不挡壳
  if (onb && !onb.completed) {
    return (
      <OnboardingWizard
        onDone={() => setOnb({ fresh: onb.fresh, completed: true })}
      />
    );
  }

  return (
    <div className="flex h-screen overflow-hidden bg-[var(--bg)] text-[var(--fg)]">
      <Sidebar
        view={view}
        rail={prefs.rail}
        onNavigate={go}
        onOpenPalette={() => setPaletteOpen(true)}
      />
      <div className="flex min-w-0 flex-1 flex-col">
        <TopBar
          rail={prefs.rail}
          prefs={prefs}
          patch={patch}
          health={health}
          settingsOpen={settingsOpen}
          setSettingsOpen={setSettingsOpen}
          onToggleRail={() => patch({ rail: !prefs.rail })}
          onOpenPalette={() => setPaletteOpen(true)}
        />
        {offline && (
          <div className="border-b border-[var(--danger-fg)] px-6 py-2 text-xs text-[var(--danger-fg)]">
            {t("banner.offline")}
          </div>
        )}
        <main className="flex-1 overflow-auto">
          <div className={MODULE_VIEWS.includes(view) ? "p-6" : "h-full"}>
            {renderView()}
          </div>
        </main>
      </div>

      <CommandPalette
        open={paletteOpen}
        items={items}
        onClose={() => setPaletteOpen(false)}
        remote={searchMemories}
      />

      {toast && (
        <div className="fixed bottom-4 left-1/2 z-50 -translate-x-1/2 rounded-md border border-[var(--border)] bg-[var(--panel)] px-4 py-2 text-sm shadow-lg">
          {toast}
        </div>
      )}
    </div>
  );
}

export default function App() {
  const [prefs, patch] = useShellPrefs();
  return (
    <I18nProvider lang={prefs.lang}>
      <Shell prefs={prefs} patch={patch} />
    </I18nProvider>
  );
}
import { useEffect, useState } from "react";
import * as Tabs from "@radix-ui/react-tabs";
import { api, getBase, getToken, getWs, saveCfg } from "./api";
import ContextChips from "./components/ContextChips";
import ImpasseCard from "./components/ImpasseCard";
import ActionAdvicesBanner from "./components/ActionAdvicesBanner";
import DigestReviewPanel from "./components/DigestReviewPanel";
import ExtendedMindWorkspace from "./components/ExtendedMindWorkspace";
import SkillWorldPanel from "./components/SkillWorldPanel";

/**
 * CogMem 控制台（SPEC §5.1 六大模块）：
 * ContextChips / ImpasseCard / ActionAdvicesBanner /
 * DigestReviewPanel / ExtendedMindWorkspace / SkillAndWorld+CognitiveSettings。
 */
export default function App() {
  const [base, setBase] = useState(getBase());
  const [token, setToken] = useState(getToken());
  const [ws, setWs] = useState(getWs());
  const [health, setHealth] = useState<string>("○ 未连接");

  useEffect(() => {
    api
      .get("/v1/health")
      .then((h) => setHealth(`● 已连接 v${h.version}`))
      .catch((e) => setHealth(`○ ${e.message ?? e}`));
  }, [base, token]);

  const save = () => {
    saveCfg(base, token, ws);
    location.reload();
  };

  const inputCls =
    "bg-[#1a212b] border border-[#2c3641] rounded-md px-2 py-1 text-sm";

  return (
    <div className="min-h-screen">
      <header className="flex flex-wrap items-center gap-2 border-b border-[#232a33] px-5 py-3">
        <h1 className="mr-3 text-base font-semibold">CogMem 控制台</h1>
        <input
          className={inputCls}
          size={26}
          placeholder="http://127.0.0.1:PORT"
          value={base}
          onChange={(e) => setBase(e.target.value)}
        />
        <input
          className={inputCls}
          size={34}
          type="password"
          placeholder="Bearer Token"
          value={token}
          onChange={(e) => setToken(e.target.value)}
        />
        <input
          className={inputCls}
          size={12}
          placeholder="workspace_id"
          value={ws}
          onChange={(e) => setWs(e.target.value)}
        />
        <button
          className="rounded-md bg-[#24466e] px-3 py-1 text-sm hover:bg-[#2d5788]"
          onClick={save}
        >
          保存
        </button>
        <span className="text-xs text-[#7c8794]">{health}</span>
      </header>

      <Tabs.Root defaultValue="chips" className="px-5 py-4">
        <Tabs.List className="mb-4 flex flex-wrap gap-1 border-b border-[#232a33]">
          {[
            ["chips", "上下文胶囊"],
            ["impasse", "中断卡片"],
            ["advice", "行动建议"],
            ["digest", "批量审阅"],
            ["mind", "工作区"],
            ["world", "技能与设置"],
          ].map(([value, label]) => (
            <Tabs.Trigger
              key={value}
              value={value}
              className="rounded-t-md px-3 py-1.5 text-sm text-[#8b96a5] data-[state=active]:border-b-2 data-[state=active]:border-[#5b8dd9] data-[state=active]:text-[#d7dee8]"
            >
              {label}
            </Tabs.Trigger>
          ))}
        </Tabs.List>

        <Tabs.Content value="chips">
          <ContextChips />
        </Tabs.Content>
        <Tabs.Content value="impasse">
          <ImpasseCard />
        </Tabs.Content>
        <Tabs.Content value="advice">
          <ActionAdvicesBanner />
        </Tabs.Content>
        <Tabs.Content value="digest">
          <DigestReviewPanel />
        </Tabs.Content>
        <Tabs.Content value="mind">
          <ExtendedMindWorkspace />
        </Tabs.Content>
        <Tabs.Content value="world">
          <SkillWorldPanel />
        </Tabs.Content>
      </Tabs.Root>
    </div>
  );
}
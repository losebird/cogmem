import { useCallback, useEffect, useRef, useState, type ReactElement } from "react";
import { api, downloadExport, getBase, getToken, getWs } from "../api";
import { useI18n } from "../i18n";
import { Btn, Card, NotificationStrip, PageHeader, SectionHeader, TabRow } from "../shell/ui";
import { ParserServicePanel } from "./ParserServicePanel";
import { ProviderPanel } from "./ProviderPanel";

/** P9 设置页：服务商 / 实验室 / 诊断 三 tab。诊断只读聚合 + 复用既有恢复端点。 */
export default function SettingsView(): ReactElement {
  const { t } = useI18n();
  const [tab, setTab] = useState("provider");

  return (
    <section className="mx-auto flex max-w-3xl flex-col gap-5 p-6">
      <PageHeader title={t("nav.settings")} subtitle={t("settings.provider.desc")} />
      <TabRow
        label="settings"
        active={tab}
        onChange={setTab}
        items={[
          { id: "provider", label: t("settings.tab.provider") },
          { id: "labs", label: t("settings.tab.labs") },
          { id: "diagnostics", label: t("settings.tab.diagnostics") },
          { id: "security", label: t("settings.tab.security") },
        ]}
      />
      {tab === "provider" && (
        <>
          <Card><ProviderPanel /></Card>
          <Card><ParserServicePanel /></Card>
        </>
      )}
      {tab === "labs" && <LabsPanel />}
      {tab === "diagnostics" && <DiagnosticsPanel />}
      {tab === "security" && <SecurityPanel />}
    </section>
  );
}

function LabsPanel(): ReactElement {
  const { t } = useI18n();
  const [labs, setLabs] = useState<any[] | null>(null);
  const [note, setNote] = useState("");

  const load = useCallback(() => {
    api
      .get("/v1/labs")
      .then((r) => setLabs(r.labs ?? []))
      .catch((e) => setNote(String(e.message ?? e)));
  }, []);
  useEffect(load, [load]);

  const toggle = async (id: string, on: boolean) => {
    try {
      const r = await api.put("/v1/labs", { flags: { [id]: on } });
      setLabs(r.labs ?? []);
      setNote(t("labs.saved"));
    } catch (e: any) {
      setNote(String(e.message ?? e));
    }
  };

  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm text-[var(--muted)]">{t("labs.desc")}</p>
      {(labs ?? []).map((l) => (
        <Card key={l.id} className="flex items-center gap-3">
          <div className="min-w-0 flex-1">
            <div className="text-sm font-medium">{t(`labs.${l.id}` as any)}</div>
            <div className="text-xs text-[var(--muted)]">{t(`labs.${l.id}.desc` as any)}</div>
          </div>
          <button
            role="switch"
            aria-checked={l.enabled}
            onClick={() => toggle(l.id, !l.enabled)}
            className={
              "relative h-5 w-9 shrink-0 rounded-full transition-colors " +
              (l.enabled ? "bg-[var(--accent)]" : "bg-[var(--border)]")
            }
          >
            <span
              className={
                "absolute top-0.5 h-4 w-4 rounded-full bg-white transition-all " +
                (l.enabled ? "left-[18px]" : "left-0.5")
              }
            />
          </button>
          <span className="w-12 shrink-0 text-xs text-[var(--muted)]">
            {l.enabled ? t("labs.on") : t("labs.off")}
          </span>
        </Card>
      ))}
      {note && <p className="text-sm text-[var(--muted)]">{note}</p>}
    </div>
  );
}

function DiagnosticsPanel(): ReactElement {
  const { t } = useI18n();
  const [diag, setDiag] = useState<any>(null);
  const [note, setNote] = useState("");
  const [restoreFile, setRestoreFile] = useState<string>("");
  // 隐私级联擦除（波七）：preview → 影响计数 → commit 两步防误触
  const [redactStream, setRedactStream] = useState("");
  const [redactPrev, setRedactPrev] = useState<any>(null);
  const [redactBusy, setRedactBusy] = useState(false);
  const [passphrase, setPassphrase] = useState("");
  const restoreInputRef = useRef<HTMLInputElement>(null);

  const load = useCallback(() => {
    api
      .get("/v1/diagnostics")
      .then(setDiag)
      .catch((e) => setNote(String(e.message ?? e)));
  }, []);
  useEffect(load, [load]);

  const rebuild = async () => {
    try {
      await api.post("/v1/rebuild");
      setNote(t("toast.rebuild.ok"));
      load();
    } catch (e: any) {
      setNote(t("toast.rebuild.fail"));
    }
  };

  const restore = async () => {
    setNote("");
    try {
      const file = restoreInputRef.current?.files?.[0];
      if (!file) return;
      const buf = await file.arrayBuffer();
      const resp = await fetch(getBase() + "/v1/restore", {
        method: "POST",
        headers: {
          authorization: `Bearer ${getToken()}`,
          "x-cogmem-passphrase": passphrase,
        },
        body: buf,
      });
      if (!resp.ok) {
        const j = await resp.json().catch(() => ({}));
        setNote(String((j as any).error ?? `HTTP ${resp.status}`));
        return;
      }
      setNote(t("diagnostics.restore"));
      load();
    } catch (e: any) {
      setNote(String(e.message ?? e));
    }
  };

  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm text-[var(--muted)]">{t("diagnostics.desc")}</p>
      {diag && (
        <Card className="flex flex-col gap-4">
          <div className="grid grid-cols-2 gap-x-6 gap-y-2 text-sm sm:grid-cols-3">
            <Row k={t("diagnostics.db")} v={formatBytes(diag.db_bytes)} />
            <Row k={t("diagnostics.semantic")} v={String(diag.counts.semantic_units)} />
            <Row k={t("diagnostics.semantic_active")} v={String(diag.counts.semantic_active)} />
            <Row k={t("diagnostics.traces")} v={String(diag.counts.event_traces)} />
            <Row k={t("diagnostics.skills")} v={String(diag.counts.procedural_skills)} />
            <Row k={t("diagnostics.threads")} v={String(diag.counts.threads)} />
            <Row
              k={t("diagnostics.policies")}
              v={`${diag.counts.policies_active}/${diag.counts.policies_superseded}`}
            />
            <Row k={t("diagnostics.distill")} v={String(diag.counts.distill_queue)} />
            <Row
              k={t("diagnostics.credentials")}
              v={diag.credentials_configured ? t("diagnostics.yes") : t("diagnostics.no")}
            />
            <Row
              k={t("diagnostics.onboarding")}
              v={diag.onboarding_completed ? t("diagnostics.yes") : t("diagnostics.no")}
            />
          </div>
          <div className="text-sm">
            <span className="font-medium">{t("diagnostics.fts")}：</span>
            {t("diagnostics.fts.rows", {
              a: diag.search_index.rows,
              b: diag.search_index.expected,
            })}
            {" · "}
            {diag.search_index.consistent ? t("diagnostics.fts.ok") : t("diagnostics.fts.bad")}
          </div>
          {diag.projection && (
            <div className="text-xs text-[var(--muted)]">
              {t("diagnostics.projection")}:{" "}
              <code className="break-all">{JSON.stringify(diag.projection)}</code>
            </div>
          )}
        </Card>
      )}
      <Card className="flex flex-col gap-2">
        <SectionHeader title={t("settings.redact.title")} />
        <p className="text-xs text-[var(--muted)]">{t("settings.redact.hint")}</p>
        <div className="flex gap-2">
          <input
            value={redactStream}
            onChange={(e) => setRedactStream(e.target.value)}
            placeholder="stream_id…"
            className="flex-1 rounded-md border border-[var(--border)] bg-transparent px-3 py-1.5 text-xs outline-none focus:border-[var(--accent)]"
          />
          <Btn
            disabled={redactStream.trim().length === 0 || redactBusy}
            onClick={() => {
              setRedactBusy(true);
              api
                .post("/v1/redact/preview", {
                  workspace_id: getWs(),
                  stream_id: redactStream.trim(),
                })
                .then((pv: any) => setRedactPrev(pv))
                .catch((e: any) => setNote(String(e.message ?? e)))
                .finally(() => setRedactBusy(false));
            }}
          >
            {t("settings.redact.preview")}
          </Btn>
        </div>
        {redactPrev && (
          <div className="flex flex-wrap items-center gap-2 text-xs">
            <span className="text-[var(--muted)]">
              {t("settings.redact.impact", {
                e: redactPrev.events ?? 0,
                d: redactPrev.derived_semantic_units ?? 0,
                c: redactPrev.derived_crystals ?? 0,
              })}
            </span>
            <Btn
              variant="danger"
              disabled={redactBusy}
              onClick={() => {
                setRedactBusy(true);
                api
                  .post("/v1/redact/commit", {
                    workspace_id: getWs(),
                    stream_id: redactStream.trim(),
                  })
                  .then(() => {
                    setNote(t("settings.redact.done"));
                    setRedactPrev(null);
                  })
                  .catch((e: any) => setNote(String(e.message ?? e)))
                  .finally(() => setRedactBusy(false));
              }}
            >
              {t("settings.redact.commit")}
            </Btn>
          </div>
        )}
      </Card>
      <div className="flex flex-wrap items-center gap-2">
        <Btn onClick={rebuild}>{t("diagnostics.rebuild")}</Btn>
        <Btn onClick={() => downloadExport(true, "").catch((e) => setNote(String(e.message ?? e)))}>
          {t("diagnostics.export")}
        </Btn>
      </div>
      <Card className="flex flex-col gap-2">
        <SectionHeader title={t("diagnostics.restore")} />
        <div className="flex flex-wrap items-center gap-2">
          <input
            ref={restoreInputRef}
            type="file"
            accept=".bin,.json"
            className="text-xs"
            onChange={(e) => setRestoreFile(e.target.files?.[0]?.name ?? "")}
          />
          <input
            type="password"
            placeholder="passphrase"
            className="w-40 rounded-md border border-[var(--border)] bg-[var(--hover)] px-2 py-1 text-sm"
            value={passphrase}
            onChange={(e) => setPassphrase(e.target.value)}
          />
          <Btn onClick={restore} disabled={!restoreFile}>
            OKF
          </Btn>
        </div>
      </Card>
      {note && <NotificationStrip>{note}</NotificationStrip>}
    </div>
  );
}

function Row({ k, v }: { k: string; v: string }): ReactElement {
  return (
    <div className="flex flex-col">
      <span className="text-xs text-[var(--muted)]">{k}</span>
      <span className="tabular-nums">{v}</span>
    </div>
  );
}

function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KiB`;
  return `${(n / 1024 / 1024).toFixed(1)} MiB`;
}
const SCOPE_KEYS: Record<string, "settings.scope.read_only" | "settings.scope.agent_standard" | "settings.scope.admin"> = {
  read_only: "settings.scope.read_only",
  agent_standard: "settings.scope.agent_standard",
  admin: "settings.scope.admin",
};

/** 安全 tab：多接入令牌台账（颁发/列表/吊销）；明文仅颁发时一次性展示。 */
function SecurityPanel(): ReactElement {
  const { t } = useI18n();
  const [rows, setRows] = useState<any[] | null>(null);
  const [label, setLabel] = useState("");
  const [scope, setScope] = useState("read_only");
  const [once, setOnce] = useState("");
  const [note, setNote] = useState("");

  const load = useCallback(() => {
    api
      .get(`/v1/auth/tokens?workspace_id=${encodeURIComponent(getWs())}`)
      .then((v: any) => setRows(Array.isArray(v?.items) ? v.items : []))
      .catch((e: any) => {
        setRows([]);
        setNote(String(e.message ?? e));
      });
  }, []);
  useEffect(load, [load]);

  const issue = () => {
    api
      .post("/v1/auth/tokens", {
        workspace_id: getWs(),
        scope,
        label: label.trim(),
      })
      .then((v: any) => {
        setOnce(String(v.token ?? ""));
        setLabel("");
        load();
      })
      .catch((e: any) => setNote(String(e.message ?? e)));
  };

  const revoke = (id: string) => {
    api
      .del(`/v1/auth/tokens/${encodeURIComponent(id)}?workspace_id=${encodeURIComponent(getWs())}`)
      .then(load)
      .catch((e: any) => setNote(String(e.message ?? e)));
  };

  return (
    <div className="flex flex-col gap-4">
      <Card className="flex flex-col gap-2">
        <SectionHeader title={t("settings.security.title")} />
        <p className="text-xs text-[var(--muted)]">{t("settings.security.hint")}</p>
        {once && (
          <div className="rounded-md border border-[var(--warn-border)] bg-[var(--warn-bg)] px-3 py-2 text-xs">
            {t("settings.security.once")}
            <code className="mt-1 block break-all font-mono">{once}</code>
          </div>
        )}
        <div className="flex flex-wrap items-center gap-2">
          <input
            value={label}
            onChange={(e) => setLabel(e.target.value)}
            placeholder={t("settings.security.label.ph")}
            className="flex-1 rounded-md border border-[var(--border)] bg-transparent px-3 py-1.5 text-xs outline-none focus:border-[var(--accent)]"
          />
          <select
            value={scope}
            onChange={(e) => setScope(e.target.value)}
            className="rounded-md border border-[var(--border)] bg-transparent px-2 py-1.5 text-xs"
          >
            {(["read_only", "agent_standard", "admin"] as const).map((sc) => (
              <option key={sc} value={sc}>
                {t(SCOPE_KEYS[sc])}
              </option>
            ))}
          </select>
          <Btn variant="primary" onClick={issue}>
            {t("settings.security.issue")}
          </Btn>
        </div>
        {note && <p className="text-xs text-[var(--danger-fg)]">{note}</p>}
      </Card>
      <Card>
        <SectionHeader title={t("settings.security.list")} />
        {rows === null ? (
          <p className="text-xs text-[var(--muted)]">…</p>
        ) : rows.length === 0 ? (
          <p className="text-xs text-[var(--muted)]">{t("settings.security.none")}</p>
        ) : (
          <table className="w-full text-left text-xs">
            <thead className="text-[var(--muted)]">
              <tr>
                <th className="py-1 font-medium">{t("settings.security.col.label")}</th>
                <th className="py-1 font-medium">{t("settings.security.col.scope")}</th>
                <th className="py-1 font-medium">{t("settings.security.col.created")}</th>
                <th className="py-1 font-medium">{t("settings.security.col.state")}</th>
                <th className="py-1"></th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--border)]">
              {rows.map((r: any) => (
                <tr key={r.id}>
                  <td className="py-1.5 [overflow-wrap:anywhere]">{r.label || r.id}</td>
                  <td className="py-1.5">{t(SCOPE_KEYS[r.scope] ?? "settings.scope.read_only")}</td>
                  <td className="py-1.5 font-mono text-[var(--muted)]">
                    {(r.created_at ?? "").slice(0, 19).replace("T", " ")}
                  </td>
                  <td className="py-1.5">
                    {r.revoked_at ? t("settings.security.revoked") : t("settings.security.active")}
                  </td>
                  <td className="py-1.5 text-right">
                    {!r.revoked_at && (
                      <Btn onClick={() => revoke(r.id)}>{t("settings.security.revoke")}</Btn>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </Card>
    </div>
  );
}

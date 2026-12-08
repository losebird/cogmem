import { useEffect, useState, type ReactElement } from "react";
import { api } from "../api";
import { useI18n } from "../i18n";
import { Btn } from "../shell/ui";
import { ProviderPanel } from "./ProviderPanel";

const STEPS = ["welcome", "provider", "labs", "done"] as const;

/** P9 首启向导（fresh profile → wizard → main UI）。
   结构对齐参考截图（左品牌面板 + 右步骤内容），文案与实现全部自写。
   服务商与实验室均为可选步：跳过后零 LLM 模式全功能可用。 */
export function OnboardingWizard({ onDone }: { onDone: () => void }): ReactElement {
  const { t } = useI18n();
  const [step, setStep] = useState(0);
  const [labs, setLabs] = useState<any[]>([]);

  useEffect(() => {
    let live = true;
    api
      .get("/v1/labs")
      .then((r) => live && setLabs(r.labs ?? []))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, []);

  const finish = async () => {
    try {
      await api.post("/v1/onboarding/complete");
    } catch {
      /* 令牌缺失等：本地放行，下次再引导 */
    }
    onDone();
  };

  const toggle = async (id: string, on: boolean) => {
    try {
      const r = await api.put("/v1/labs", { flags: { [id]: on } });
      setLabs(r.labs ?? []);
    } catch {
      /* 只读令牌等：静默，如实不假装生效 */
    }
  };

  const stepTitle = t(`onboarding.step.${STEPS[step]}` as any);

  return (
    <div className="flex h-screen overflow-hidden bg-[var(--bg)] text-[var(--fg)]">
      {/* 左：品牌面板 */}
      <aside className="hidden w-[38%] flex-col justify-between border-r border-[var(--border)] bg-[var(--panel)] p-10 lg:flex">
        <div>
          <div className="font-display text-3xl font-semibold leading-snug">
            {t("onboarding.title")}
          </div>
          <p className="mt-4 text-sm text-[var(--muted)]">{t("onboarding.tagline")}</p>
        </div>
        <div className="flex flex-col gap-2 text-xs text-[var(--muted)]">
          <p>{t("onboarding.welcome.b1")}</p>
          <p>{t("onboarding.welcome.b2")}</p>
          <p>{t("onboarding.welcome.b3")}</p>
        </div>
      </aside>

      {/* 右：步骤内容 */}
      <main className="flex min-w-0 flex-1 flex-col p-8">
        <div className="flex items-center gap-2">
          {STEPS.map((s, i) => (
            <span
              key={s}
              className={
                "rounded-full px-3 py-1 text-xs " +
                (i === step
                  ? "bg-[var(--accent-soft)] text-[var(--accent-fg)]"
                  : "text-[var(--muted)]")
              }
            >
              {t(`onboarding.step.${s}` as any)}
            </span>
          ))}
        </div>

        <div className="mx-auto flex w-full max-w-2xl flex-1 flex-col gap-5 py-8">
          <h2 className="font-display text-2xl font-semibold">{stepTitle}</h2>

          {step === 0 && (
            <div className="flex flex-col gap-3 text-sm text-[var(--muted)]">
              <p>{t("onboarding.tagline")}</p>
              <p>{t("onboarding.welcome.b1")}</p>
              <p>{t("onboarding.welcome.b2")}</p>
              <p>{t("onboarding.welcome.b3")}</p>
            </div>
          )}

          {step === 1 && (
            <div className="flex flex-col gap-4">
              <ProviderPanel />
              <div>
                <Btn onClick={() => setStep(2)}>{t("onboarding.provider.skip")}</Btn>
              </div>
            </div>
          )}

          {step === 2 && (
            <div className="flex flex-col gap-3">
              <p className="text-sm text-[var(--muted)]">{t("onboarding.labs.hint")}</p>
              {labs.map((l) => (
                <div
                  key={l.id}
                  className="flex items-center gap-3 rounded-xl border border-[var(--border)] bg-[var(--panel)] p-3"
                >
                  <div className="min-w-0 flex-1">
                    <div className="text-sm font-medium">{t(`labs.${l.id}` as any)}</div>
                    <div className="text-xs text-[var(--muted)]">{t(`labs.${l.id}.desc` as any)}</div>
                  </div>
                  <button
                    role="switch"
                    aria-checked={l.enabled}
                    onClick={() => toggle(l.id, !l.enabled)}
                    className={
                      "relative h-5 w-9 shrink-0 rounded-full " +
                      (l.enabled ? "bg-[var(--accent)]" : "bg-[var(--border)]")
                    }
                  >
                    <span
                      className={
                        "absolute top-0.5 h-4 w-4 rounded-full bg-white " +
                        (l.enabled ? "left-[18px]" : "left-0.5")
                      }
                    />
                  </button>
                </div>
              ))}
            </div>
          )}

          {step === 3 && (
            <div className="flex flex-col gap-3 text-sm text-[var(--muted)]">
              <p className="text-base font-medium text-[var(--fg)]">{t("onboarding.done.title")}</p>
              <p>{t("onboarding.done.body")}</p>
            </div>
          )}
        </div>

        <div className="flex items-center gap-2">
          {step > 0 && <Btn onClick={() => setStep(step - 1)}>{t("onboarding.back")}</Btn>}
          <button
            className="ml-auto text-xs text-[var(--muted)] underline-offset-2 hover:underline"
            onClick={finish}
          >
            {t("onboarding.skip.all")}
          </button>
          {step < STEPS.length - 1 ? (
            <Btn variant="primary" onClick={() => setStep(step + 1)}>
              {t("onboarding.next")}
            </Btn>
          ) : (
            <Btn variant="primary" onClick={finish}>
              {t("onboarding.finish")}
            </Btn>
          )}
        </div>
      </main>
    </div>
  );
}
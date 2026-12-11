import type { ReactElement, ReactNode } from "react";
import { Icon, type IconName } from "./icons";

/** 内容区设计原语（P1b）：卡片 / 分区头 / tab 行 / 按钮 / 通知条 / 统计磁贴。
   首页与存量模块共用，后续 PR 的内容页沿用同一语言。 */

/** 在途原语：边框旋转环（Tailwind animate-spin，零依赖）。 */
export function Spinner({ className = "" }: { className?: string }): ReactElement {
  return (
    <span
      aria-hidden
      className={
        "inline-block h-3.5 w-3.5 shrink-0 animate-spin rounded-full border-2 border-[var(--muted)] border-t-transparent " +
        className
      }
    />
  );
}

export function Card({
  children,
  className = "",
}: {
  children: ReactNode;
  className?: string;
}): ReactElement {
  return (
    <div
      className={
        "rounded-xl border border-[var(--border)] bg-[var(--panel)] p-4 " + className
      }
    >
      {children}
    </div>
  );
}

export function SectionHeader({
  title,
  hint,
  action,
}: {
  title: string;
  hint?: string;
  action?: ReactNode;
}): ReactElement {
  return (
    <div className="mb-3 flex flex-wrap items-center gap-2">
      <h2 className="text-sm font-semibold">{title}</h2>
      {hint && <span className="text-xs text-[var(--muted)]">{hint}</span>}
      {action && <div className="ml-auto flex items-center gap-2">{action}</div>}
    </div>
  );
}

export function TabRow({
  items,
  active,
  onChange,
  label,
}: {
  items: { id: string; label: string }[];
  active: string;
  onChange: (id: string) => void;
  label: string;
}): ReactElement {
  return (
    <div
      role="tablist"
      aria-label={label}
      className="inline-flex items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--hover)] p-0.5"
    >
      {items.map((t) => (
        <button
          key={t.id}
          role="tab"
          aria-selected={active === t.id}
          className={
            "rounded-md px-3 py-1 text-sm " +
            (active === t.id
              ? "bg-[var(--panel)] font-medium text-[var(--fg)] shadow-sm"
              : "text-[var(--muted)] hover:text-[var(--fg)]")
          }
          onClick={() => onChange(t.id)}
        >
          {t.label}
        </button>
      ))}
    </div>
  );
}

export type BtnVariant = "primary" | "secondary" | "danger" | "success" | "warn";

export function Btn({
  variant = "secondary",
  onClick,
  disabled,
  title,
  children,
}: {
  variant?: BtnVariant;
  onClick?: () => void;
  disabled?: boolean;
  title?: string;
  children: ReactNode;
}): ReactElement {
  const cls: Record<BtnVariant, string> = {
    primary:
      "bg-[var(--accent)] text-white hover:opacity-90 disabled:hover:opacity-50",
    secondary:
      "border border-[var(--border)] bg-[var(--panel)] text-[var(--fg)]/85 hover:border-[var(--accent)] hover:text-[var(--fg)]",
    danger:
      "border border-[var(--danger-border)] bg-[var(--danger-bg)] text-[var(--danger-fg)] hover:opacity-90",
    success:
      "border border-[var(--success-border)] bg-[var(--success-bg)] text-[var(--success-fg)] hover:opacity-90",
    warn: "border border-[var(--warn-border)] bg-[var(--warn-bg)] text-[var(--warn-fg)] hover:opacity-90",
  };
  return (
    <button
      className={
        "rounded-md px-3 py-1 text-sm disabled:opacity-50 " + cls[variant]
      }
      onClick={onClick}
      disabled={disabled}
      title={title}
    >
      {children}
    </button>
  );
}

export function NotificationStrip({
  icon = "bell",
  tone = "neutral",
  children,
  action,
}: {
  icon?: IconName;
  tone?: "neutral" | "warn" | "danger";
  children: ReactNode;
  action?: ReactNode;
}): ReactElement {
  const toneCls =
    tone === "warn"
      ? "border-[var(--warn-border)] bg-[var(--warn-bg)] text-[var(--warn-fg)]"
      : tone === "danger"
        ? "border-[var(--danger-border)] bg-[var(--danger-bg)] text-[var(--danger-fg)]"
        : "border-[var(--border)] bg-[var(--panel)] text-[var(--fg)]/85";
  return (
    <div
      className={
        "flex items-center gap-2.5 rounded-xl border px-4 py-2.5 text-sm " + toneCls
      }
    >
      <span className="shrink-0 text-[var(--muted)]">
        <Icon name={icon} size={16} />
      </span>
      <div className="min-w-0 flex-1">{children}</div>
      {action}
    </div>
  );
}

export function StatTile({
  value,
  label,
}: {
  value: number;
  label: string;
}): ReactElement {
  return (
    <div className="flex flex-col items-start gap-1">
      <span className="text-3xl font-semibold tabular-nums">{value}</span>
      <span className="text-xs text-[var(--muted)]">{label}</span>
    </div>
  );
}

/** 模块/页面统一头：衬线标题 + 可选副标题。 */
export function PageHeader({
  title,
  subtitle,
}: {
  title: string;
  subtitle?: string;
}): ReactElement {
  return (
    <div className="mb-5">
      <h1 className="font-display text-2xl font-semibold tracking-wide">{title}</h1>
      {subtitle && (
        <p className="mt-1 text-sm text-[var(--muted)]">{subtitle}</p>
      )}
    </div>
  );
}
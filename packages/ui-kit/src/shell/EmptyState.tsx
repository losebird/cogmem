import type { ReactElement } from "react";
import { Icon, type IconName } from "./icons";

export function EmptyState({
  icon,
  title,
  desc,
  action,
}: {
  icon: IconName;
  title: string;
  desc: string;
  action?: ReactElement;
}): ReactElement {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center">
      <div className="flex h-14 w-14 items-center justify-center rounded-2xl border border-[var(--border)] bg-[var(--panel)] text-[var(--muted)]">
        <Icon name={icon} size={26} />
      </div>
      <h2 className="text-lg font-semibold text-[var(--fg)]">{title}</h2>
      <p className="max-w-md text-sm text-[var(--muted)]">{desc}</p>
      {action}
    </div>
  );
}
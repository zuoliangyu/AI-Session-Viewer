import { useTranslation } from "react-i18next";
import { Shield, ShieldCheck, ShieldOff } from "lucide-react";
import { useChatStore } from "../../stores/chatStore";
import { PERMISSION_MODES } from "../../services/permissionMode";
import type { ChatSource, PermissionMode } from "../../types/chat";

const ICONS = { ask: Shield, acceptEdits: ShieldCheck, full: ShieldOff };

/** How much the turns of one source may do without asking. */
export function PermissionModeSelect({ source, disabled, showDescription }: {
  source: ChatSource;
  disabled?: boolean;
  /** Explain the mode below; otherwise only as a tooltip. */
  showDescription?: boolean;
}) {
  const { t } = useTranslation();
  const mode = useChatStore((state) => state.permissionModes[source]);
  const setPermissionMode = useChatStore((state) => state.setPermissionMode);
  const labels: Record<PermissionMode, string> = {
    ask: t("每次询问"), acceptEdits: t("自动接受编辑"), full: t("跳过权限"),
  };
  const descriptions: Record<PermissionMode, string> = {
    ask: t("编辑文件和执行命令前先询问你"),
    acceptEdits: t("自动接受项目内的文件编辑，其他操作仍会询问"),
    full: t("警告：CLI 将自动执行所有工具操作而不请求确认"),
  };
  const Icon = ICONS[mode];
  const full = mode === "full";
  return (
    <div className="min-w-0">
      <label
        title={descriptions[mode]}
        className={`inline-flex max-w-full items-center gap-1 rounded border px-2 py-1 text-xs ${
          full ? "border-warning/50 bg-warning/10 text-warning" : "border-border bg-muted text-muted-foreground"
        } ${disabled ? "opacity-50" : ""}`}
      >
        <Icon className="h-3 w-3 shrink-0" />
        <select
          aria-label={t("权限模式")}
          value={mode}
          disabled={disabled}
          onChange={(event) => setPermissionMode(source, event.target.value as PermissionMode)}
          className="min-w-0 cursor-pointer bg-transparent focus:outline-none focus-visible:ring-1 focus-visible:ring-primary disabled:cursor-not-allowed"
        >
          {PERMISSION_MODES.map((value) => (
            <option key={value} value={value} className="bg-card text-foreground">{labels[value]}</option>
          ))}
        </select>
      </label>
      {showDescription && (
        <p className={`mt-1 text-xs ${full ? "text-warning" : "text-muted-foreground"}`}>{descriptions[mode]}</p>
      )}
    </div>
  );
}

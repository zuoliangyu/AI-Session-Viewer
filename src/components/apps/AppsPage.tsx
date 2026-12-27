import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2, RefreshCcw } from "lucide-react";
import { api } from "../../services/api";
import type { SourceLocation } from "../../types";
import { errorText } from "../../utils/errors";
import { SOURCE_APP_NAMES, sourceSupportsInlineChat } from "../../utils/sources";
import { PageHeader } from "../common/PageHeader";
import {
  HIDDEN_SOURCES_CHANGED,
  SOURCE_OPTIONS,
  VIEW_ONLY_SOURCES,
  readHiddenSources,
  writeHiddenSources,
  type SessionSource,
} from "../layout/sourceOptions";

/** Sources overview (like cc-switch's Apps page): where each source keeps its
 *  sessions on the selected machine, and whether it is shown in the sidebar. */
export function AppsPage() {
  const { t } = useTranslation();
  const [hidden, setHidden] = useState<SessionSource[]>(readHiddenSources);
  const [locations, setLocations] = useState<SourceLocation[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    const update = () => setHidden(readHiddenSources());
    window.addEventListener(HIDDEN_SOURCES_CHANGED, update);
    return () => window.removeEventListener(HIDDEN_SOURCES_CHANGED, update);
  }, []);

  useEffect(() => {
    let active = true;
    setError(null);
    api
      .getSourceLocations()
      .then((result) => { if (active) setLocations(result); })
      .catch((reason: unknown) => { if (active) setError(errorText(reason)); });
    return () => { active = false; };
  }, [attempt]);

  const locationOf = (id: SessionSource) => locations?.find((location) => location.source === id);
  const detected = SOURCE_OPTIONS.filter((option) => (locationOf(option.id)?.paths.length ?? 0) > 0);
  const missing = SOURCE_OPTIONS.filter((option) => locations && !locationOf(option.id)?.paths.length);
  const groups = locations
    ? [
        { key: "detected", title: t("已检测到 · {{count}}", { count: detected.length }), options: detected },
        { key: "missing", title: t("未检测到 · {{count}}", { count: missing.length }), options: missing },
      ].filter((group) => group.options.length > 0)
    : [{ key: "all", title: t("全部来源"), options: SOURCE_OPTIONS }];

  const setShown = (id: SessionSource, shown: boolean) => {
    writeHiddenSources(shown ? hidden.filter((item) => item !== id) : [...hidden, id]);
  };

  return (
    <div className="workspace-page">
      <PageHeader title={t("应用页")} description={t("选择侧栏显示哪些来源，并查看它们在当前机器上的会话目录。隐藏不会删除会话数据。")} />
      {error && (
        <div className="mb-4 flex items-center justify-between gap-3 rounded-lg border border-destructive/30 bg-destructive/5 px-4 py-3 text-sm text-destructive">
          <span className="min-w-0 break-words">{t("读取数据目录失败：{{error}}", { error })}</span>
          <button type="button" className="toolbar-button shrink-0" onClick={() => setAttempt((value) => value + 1)}>
            <RefreshCcw className="h-3.5 w-3.5" />{t("重试")}
          </button>
        </div>
      )}
      <div className="space-y-6">
        {groups.map((group) => (
          <section key={group.key}>
            <div className="mb-2 flex items-center justify-between px-4 text-xs font-medium text-muted-foreground">
              <span>{group.title}</span>
              <span>{t("侧栏显示")}</span>
            </div>
            <div className="divide-y divide-border overflow-hidden rounded-xl border border-border bg-card">
              {group.options.map((option) => {
                const Icon = option.icon;
                const location = locationOf(option.id);
                const shown = !hidden.includes(option.id);
                const lastShown = shown && hidden.length === SOURCE_OPTIONS.length - 1;
                return (
                  <div key={option.id} className="flex items-center gap-4 px-4 py-3.5">
                    <Icon className={"h-7 w-7 shrink-0 " + option.iconClass} />
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <span className="font-medium text-foreground">{SOURCE_APP_NAMES[option.id]}</span>
                        {VIEW_ONLY_SOURCES.includes(option.id) && !sourceSupportsInlineChat(option.id) && (
                          <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] text-muted-foreground">{t("只读")}</span>
                        )}
                      </div>
                      <LocationLines location={location} loading={!locations && !error} />
                    </div>
                    <Toggle
                      checked={shown}
                      disabled={lastShown}
                      label={t("在侧栏显示 {{name}}", { name: SOURCE_APP_NAMES[option.id] })}
                      title={lastShown ? t("至少保留一个来源") : undefined}
                      onChange={(next) => setShown(option.id, next)}
                    />
                  </div>
                );
              })}
            </div>
          </section>
        ))}
      </div>
    </div>
  );
}

function LocationLines({ location, loading }: { location?: SourceLocation; loading: boolean }) {
  const { t } = useTranslation();
  if (loading) {
    return <Loader2 aria-label={t("加载中...")} className="mt-1 h-3.5 w-3.5 animate-spin text-muted-foreground" />;
  }
  if (!location) return null;
  if (location.paths.length > 0) {
    return (
      <div className="mt-0.5 space-y-0.5">
        {location.paths.map((path) => (
          <div key={path} className="truncate font-mono text-xs text-muted-foreground" title={path}>{path}</div>
        ))}
      </div>
    );
  }
  return (
    <div className="mt-0.5 truncate text-xs text-muted-foreground" title={location.defaultPath ?? undefined}>
      {location.defaultPath
        ? t("未找到 {{path}}", { path: location.defaultPath })
        : t("无法确定数据目录")}
    </div>
  );
}

function Toggle({ checked, disabled, label, title, onChange }: {
  checked: boolean;
  disabled: boolean;
  label: string;
  title?: string;
  onChange: (checked: boolean) => void;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      title={title}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors disabled:cursor-not-allowed disabled:opacity-50 ${
        checked ? "bg-primary" : "bg-muted-foreground/30"
      }`}
    >
      <span className={`inline-block h-4 w-4 rounded-full bg-background shadow transition-transform ${checked ? "translate-x-[18px]" : "translate-x-0.5"}`} />
    </button>
  );
}

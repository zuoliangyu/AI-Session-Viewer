import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { useEffect, useMemo, useState } from "react";
import { useAppStore } from "../../stores/appStore";
import { useProviderSyncStore } from "../../stores/providerSyncStore";
import {
  AlertCircle,
  AlertTriangle,
  Archive,
  CheckCircle2,
  Database,
  FileJson,
  FolderOpen,
  History,
  Loader2,
  RefreshCw,
  Repeat,
  RotateCcw,
  Wrench,
  Settings2,
  ShieldAlert,
  Trash2,
} from "lucide-react";
import type {
  BackupSummary,
  ProviderSyncStatus,
  RepairResult,
  RestoreResult,
  SessionFailure,
  SyncResult,
} from "../../types/providerSync";
import { EscapeToClose } from "../common/EscapeToClose";

export function ProviderSyncPage() {
  const { t } = useTranslation();
  const source = useAppStore((s) => s.source);
  const {
    status,
    loading,
    error,
    busy,
    lastResult,
    lastRestore,
    lastRepair,
    loadStatus,
    runSync,
    runSwitch,
    runRestore,
    runRepair,
    prune,
    clearError,
  } = useProviderSyncStore();

  const [switchProvider, setSwitchProvider] = useState("");
  const [customProvider, setCustomProvider] = useState("");
  const [keep, setKeep] = useState(5);
  const [restoreTarget, setRestoreTarget] = useState<BackupSummary | null>(null);
  const [restoreOpts, setRestoreOpts] = useState({
    includeConfig: true,
    includeDb: true,
    includeSessions: true,
    includeGlobalState: true,
  });
  const [confirmSync, setConfirmSync] = useState(false);

  useEffect(() => {
    if (source === "codex") {
      loadStatus();
    }
  }, [source, loadStatus]);

  const providerOptions = useMemo(() => {
    if (!status) return [] as string[];
    const all = new Set<string>(status.configuredProviders);
    status.rolloutStats.forEach((p) => p.provider && all.add(p.provider));
    status.sqliteStats.forEach((p) => p.provider && all.add(p.provider));
    all.add(status.currentProvider);
    return Array.from(all).filter(Boolean).sort();
  }, [status]);

  useEffect(() => {
    if (status && !switchProvider) {
      const others = providerOptions.filter((p) => p !== status.currentProvider);
      setSwitchProvider(others[0] ?? status.currentProvider);
    }
  }, [status, providerOptions, switchProvider]);

  if (source !== "codex") {
    return (
      <div className="flex h-full items-center justify-center p-8">
        <div className="max-w-md text-center space-y-3">
          <Settings2 className="w-10 h-10 text-muted-foreground mx-auto" />
          <h2 className="text-lg font-semibold">{t("仅 Codex 数据源可用")}</h2>
          <p className="text-sm text-muted-foreground">
            {t("Provider 同步工具只针对 Codex 的 rollout / SQLite / global state 做修复。请先在左上角切换到 Codex 数据源。")}</p>
        </div>
      </div>
    );
  }

  const totalMismatched =
    (status?.mismatchedRollouts ?? 0) +
    (status?.mismatchedArchived ?? 0) +
    (status?.mismatchedSqliteThreads ?? 0);

  const onSync = async () => {
    setConfirmSync(false);
    try {
      await runSync(null, keep);
    } catch {
      /* error already in store */
    }
  };

  const onSwitch = async () => {
    const target = (customProvider.trim() || switchProvider).trim();
    if (!target) return;
    if (status && target === status.currentProvider) {
      await onSync();
      return;
    }
    if (
      !window.confirm(
        t("将 config.toml 顶层 model_provider 改为 \"{{v0}}\"，并同步所有 rollout / SQLite 元数据。继续？", { v0: target }) +
          "\n\n" + t("请先完全退出 Codex（桌面端、终端会话和编辑器扩展），再继续。"),
      )
    ) {
      return;
    }
    try {
      await runSwitch(target, keep);
      setCustomProvider("");
    } catch {
      /* surfaced via store */
    }
  };

  const onRestore = async () => {
    if (!restoreTarget) return;
    try {
      await runRestore(restoreTarget.path, restoreOpts);
      setRestoreTarget(null);
    } catch {
      /* surfaced via store */
    }
  };

  return (
    <div className="workspace-page h-full overflow-y-auto">
      <div className="space-y-4">
        <header className="flex flex-wrap items-start justify-between gap-4">
          <div>
            <h1 className="text-xl font-semibold flex items-center gap-2">
              <Repeat className="w-5 h-5 text-success" />
              {t("Codex Provider 同步")}</h1>
            <p className="mt-1 text-sm text-muted-foreground">
              {t("切换 Codex 供应商后，历史 rollout 和 SQLite 元数据仍指向旧 provider，导致在 Codex Desktop /")}<code>/resume</code> {t("中看不见。 本工具把它们对齐到当前 config.toml 中的 model_provider，并备份原文件。")}</p>
          </div>
          <button
            onClick={() => loadStatus()}
            disabled={loading || busy}
            className="shrink-0 flex items-center gap-1.5 px-3 py-1.5 text-xs rounded-md border border-border bg-card hover:bg-accent/50 transition-colors disabled:opacity-50"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${loading ? "animate-spin" : ""}`} />
            {t("刷新状态")}</button>
        </header>

        {error && (
          <div className="rounded-md border border-destructive/40 bg-destructive/10 p-3 flex items-start gap-2">
            <AlertCircle className="w-4 h-4 text-destructive mt-0.5 shrink-0" />
            <div className="flex-1 text-sm text-destructive break-all">
              {error}
            </div>
            <button
              onClick={clearError}
              className="text-xs text-destructive hover:text-destructive shrink-0"
            >
              {t("关闭")}</button>
          </div>
        )}

        {loading && !status ? (
          <div className="flex items-center justify-center py-16 text-muted-foreground">
            <Loader2 className="w-5 h-5 animate-spin mr-2" />
            {t("正在扫描 ~/.codex ...")}</div>
        ) : status ? (
          <>
            <StatusOverview status={status} totalMismatched={totalMismatched} />

            <RepairSection
              status={status}
              busy={busy}
              lastRepair={lastRepair}
              onRepair={async (providers, template) => {
                try {
                  await runRepair(providers, template, keep);
                } catch {
                  /* surfaced via store */
                }
              }}
            />

            <section className="rounded-lg border border-border bg-card p-4 space-y-3">
              <h2 className="text-sm font-semibold flex items-center gap-1.5">
                <Repeat className="w-4 h-4" />
                {t("同步与切换")}</h2>
              <ExitCodexNotice />
              <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
                <div className="space-y-2">
                  <p className="text-xs text-muted-foreground">
                    {t("把所有不匹配当前 provider「")}<span className="font-mono text-foreground">
                      {status.currentProvider}
                    </span>
                    {t("」的 rollout / SQLite 记录改写过来。")}</p>
                  <div className="flex items-center gap-2">
                    <label className="text-xs text-muted-foreground">
                      {t("保留备份份数")}</label>
                    <input
                      type="number"
                      min={1}
                      max={50}
                      value={keep}
                      onChange={(e) => setKeep(Number(e.target.value) || 5)}
                      className="w-16 bg-muted border border-border rounded px-2 py-1 text-xs"
                    />
                  </div>
                  {!confirmSync ? (
                    <button
                      onClick={() => setConfirmSync(true)}
                      disabled={busy || totalMismatched === 0}
                      className="w-full px-3 py-2 text-sm rounded-md bg-primary text-primary-foreground hover:bg-primary/90 disabled:opacity-50 transition-colors"
                    >
                      {t("同步到")}{status.currentProvider}
                      {totalMismatched > 0 && (
                        <span className="ml-1 text-xs opacity-80">
                          ({totalMismatched} {t("处不匹配)")}</span>
                      )}
                    </button>
                  ) : (
                    <div className="flex gap-2">
                      <button
                        onClick={onSync}
                        disabled={busy}
                        className="flex-1 px-3 py-2 text-sm rounded-md bg-warning text-warning-foreground hover:bg-warning/90 transition-colors disabled:opacity-50"
                      >
                        {busy ? t("执行中...") : t("已退出 Codex，确认同步")}
                      </button>
                      <button
                        onClick={() => setConfirmSync(false)}
                        disabled={busy}
                        className="px-3 py-2 text-sm rounded-md border border-border hover:bg-accent transition-colors"
                      >
                        {t("取消")}</button>
                    </div>
                  )}
                </div>
                <div className="space-y-2">
                  <p className="text-xs text-muted-foreground">
                    {t("切换：改写 config.toml 中的 model_provider，并把历史元数据 一并对齐到目标 provider。")}</p>
                  <div className="flex flex-col gap-1.5">
                    <label className="text-xs text-muted-foreground">
                      {t("选择已配置的 provider")}</label>
                    <select
                      value={switchProvider}
                      onChange={(e) => setSwitchProvider(e.target.value)}
                      disabled={busy}
                      className="bg-muted border border-border rounded px-2 py-1.5 text-xs"
                    >
                      {providerOptions.map((p) => (
                        <option key={p} value={p}>
                          {p}
                          {p === status.currentProvider ? t("（当前）") : ""}
                        </option>
                      ))}
                    </select>
                    <input
                      type="text"
                      value={customProvider}
                      onChange={(e) => setCustomProvider(e.target.value)}
                      placeholder={t("或填入自定义 provider id")}
                      className="bg-muted border border-border rounded px-2 py-1.5 text-xs font-mono"
                    />
                  </div>
                  <button
                    onClick={onSwitch}
                    disabled={busy}
                    className="w-full px-3 py-2 text-sm rounded-md border border-primary text-primary hover:bg-primary/10 disabled:opacity-50 transition-colors"
                  >
                    {t("切换并同步")}</button>
                </div>
              </div>
              {busy && (
                <div className="flex items-center gap-2 text-xs text-muted-foreground">
                  <Loader2 className="w-3.5 h-3.5 animate-spin" />
                  {t("正在写入备份、改写 rollout / SQLite ...")}</div>
              )}
              {lastResult && !busy && (
                <SyncResultSummary result={lastResult} />
              )}
              {lastRestore && !busy && <RestoreResultSummary result={lastRestore} />}
            </section>

            <BackupSection
              backups={status.backups}
              onSelect={(b) => {
                setRestoreTarget(b);
                setRestoreOpts({
                  includeConfig: true,
                  includeDb: true,
                  includeSessions: true,
                  includeGlobalState: true,
                });
              }}
              onPrune={() => {
                if (window.confirm(t("只保留最近 {{v0}} 份备份，确认删除更旧的？", { v0: keep }))) {
                  prune(keep);
                }
              }}
              busy={busy}
              keep={keep}
            />

            {status.encryptedWarnings.length > 0 && (
              <section className="rounded-lg border border-warning/40 bg-warning/10 p-4 text-sm">
                <h3 className="font-medium text-warning flex items-center gap-1.5 mb-1">
                  <ShieldAlert className="w-4 h-4" />
                  {t("加密内容警告")}</h3>
                <p className="text-xs text-muted-foreground mb-2">
                  {t("以下旧 provider 的会话包含")}<code>encrypted_content</code>{t("， 同步后会出现在列表里，但「继续对话」或 compact 可能仍会失败 （invalid_encrypted_content）。若需可靠续聊，请切回原 provider。")}</p>
                <ul className="text-xs space-y-0.5">
                  {status.encryptedWarnings.map((w) => (
                    <li key={w.provider} className="font-mono">
                      {w.provider}: {w.count} {t("条")}</li>
                  ))}
                </ul>
              </section>
            )}
          </>
        ) : null}
      </div>

      {restoreTarget && (
        <RestoreModal
          target={restoreTarget}
          options={restoreOpts}
          onOptionsChange={setRestoreOpts}
          onConfirm={onRestore}
          onCancel={() => setRestoreTarget(null)}
          busy={busy}
        />
      )}
    </div>
  );
}

function StatusOverview({
  status,
  totalMismatched,
}: {
  status: ProviderSyncStatus;
  totalMismatched: number;
}) {
  const { t } = useTranslation();
  return (
    <section className="grid grid-cols-1 md:grid-cols-2 gap-3">
      <div className="rounded-lg border border-border bg-card p-4 space-y-2">
        <div className="flex items-center gap-1.5 text-sm font-medium">
          <FileJson className="w-4 h-4 text-success" />
          config.toml
        </div>
        <div className="text-xs space-y-1 text-muted-foreground">
          <div>
            {t("当前 provider：")}<span className="ml-1 font-mono text-foreground">
              {status.currentProvider}
            </span>
            {status.currentProviderImplicit && (
              <span className="ml-1 text-warning">{t("(默认值，未显式设置)")}</span>
            )}
          </div>
          <div className="break-all">{t("路径：")}{status.configTomlPath}</div>
          <div>
            {t("已配置 [model_providers.*]：")}<span className="ml-1 font-mono text-foreground">
              {status.configuredProviders.join(", ") || t("无")}
            </span>
          </div>
        </div>
      </div>

      <div className="rounded-lg border border-border bg-card p-4 space-y-2">
        <div className="flex items-center gap-1.5 text-sm font-medium">
          <AlertTriangle
            className={`w-4 h-4 ${totalMismatched > 0 ? "text-warning" : "text-success"}`}
          />
          {t("不一致汇总")}</div>
        <div className="text-xs space-y-1 text-muted-foreground">
          <div>
            sessions/ rollout：
            <span className="ml-1 font-mono text-foreground">
              {status.mismatchedRollouts}
            </span>
          </div>
          <div>
            archived_sessions/ rollout：
            <span className="ml-1 font-mono text-foreground">
              {status.mismatchedArchived}
            </span>
          </div>
          <div>
            {t("state_5.sqlite 线程：")}<span className="ml-1 font-mono text-foreground">
              {status.mismatchedSqliteThreads}
            </span>
          </div>
          {(status.compressedRollouts ?? 0) > 0 && (
            <div>
              {t("压缩会话 {{v0}} 个，其中 {{v1}} 个属于其他 provider（同步时不改写）", {
                v0: status.compressedRollouts ?? 0,
                v1: status.mismatchedCompressed ?? 0,
              })}
            </div>
          )}
        </div>
      </div>

      <ProviderDistribution
        title={t("活跃会话分布")}
        icon={<FolderOpen className="w-4 h-4 text-info" />}
        entries={status.rolloutStats}
        current={status.currentProvider}
      />
      <ProviderDistribution
        title={t("归档会话分布")}
        icon={<Archive className="w-4 h-4 text-purple-500" />}
        entries={status.archivedStats}
        current={status.currentProvider}
      />

      <div className="rounded-lg border border-border bg-card p-4 space-y-2 md:col-span-2">
        <div className="flex items-center gap-1.5 text-sm font-medium">
          <Database className="w-4 h-4 text-orange-500" />
          state_5.sqlite threads
          {!status.sqliteExists && (
            <span className="text-xs text-warning ml-2">{t("(文件不存在，跳过)")}</span>
          )}
        </div>
        {status.sqliteExists ? (
          <div className="text-xs grid grid-cols-2 md:grid-cols-3 gap-1">
            {status.sqliteStats.length === 0 ? (
              <span className="text-muted-foreground">{t("无线程记录")}</span>
            ) : (
              status.sqliteStats.map((entry, i) => (
                <div
                  key={`${entry.provider}-${entry.archived}-${i}`}
                  className={`flex items-center justify-between px-2 py-1 rounded font-mono text-foreground border ${entry.provider === status.currentProvider ? "border-success/40 bg-success/10" : "border-border bg-muted/40"}`}
                >
                  <span className="truncate">
                    {entry.provider || t("(空)")}
                    {entry.archived && (
                      <span className="ml-1 text-purple-400 text-[10px]">{t("归档")}</span>
                    )}
                  </span>
                  <span className="ml-2 text-muted-foreground">{entry.count}</span>
                </div>
              ))
            )}
          </div>
        ) : null}
      </div>
    </section>
  );
}

function ProviderDistribution({
  title,
  icon,
  entries,
  current,
}: {
  title: string;
  icon: React.ReactNode;
  entries: { provider: string; count: number }[];
  current: string;
}) {
  const { t } = useTranslation();
  return (
    <div className="rounded-lg border border-border bg-card p-4 space-y-2">
      <div className="flex items-center gap-1.5 text-sm font-medium">
        {icon}
        {title}
      </div>
      {entries.length === 0 ? (
        <div className="text-xs text-muted-foreground">{t("未发现会话")}</div>
      ) : (
        <div className="space-y-1 text-xs">
          {entries.map((entry) => (
            <div
              key={entry.provider}
              className={`flex items-center justify-between px-2 py-1 rounded font-mono border ${entry.provider === current ? "border-success/40 bg-success/10 text-foreground" : "border-border bg-muted/40 text-muted-foreground"}`}
            >
              <span className="truncate">{entry.provider || t("(空)")}</span>
              <span className="ml-2">{entry.count}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

/** Preview of the block appended for one provider id (mirrors the backend). */
function compatPreview(id: string, template: string): string {
  const key = /^[A-Za-z0-9_-]+$/.test(id) ? id : JSON.stringify(id);
  if (template) {
    return `[model_providers.${key}]\n# ← [model_providers.${template}]`;
  }
  return [
    `[model_providers.${key}]`,
    `name = ${JSON.stringify(`OpenAI (legacy ${id} compatibility)`)}`,
    `wire_api = "responses"`,
    `requires_openai_auth = true`,
  ].join("\n");
}

function RepairSection({
  status,
  busy,
  lastRepair,
  onRepair,
}: {
  status: ProviderSyncStatus;
  busy: boolean;
  lastRepair: RepairResult | null;
  onRepair: (providers: string[], template: string | null) => Promise<void>;
}) {
  const { t } = useTranslation();
  const missing = status.missingProviders;
  const [selected, setSelected] = useState<Set<string>>(new Set());
  // "" = reuse the current OpenAI login; otherwise copy that provider's settings.
  const [template, setTemplate] = useState("");

  useEffect(() => {
    setSelected(new Set(status.missingProviders.map((m) => m.provider)));
  }, [status.missingProviders]);

  useEffect(() => {
    if (template && !status.configuredProviders.includes(template)) setTemplate("");
  }, [status.configuredProviders, template]);

  const chosen = missing.filter((m) => selected.has(m.provider)).map((m) => m.provider);

  const handleRepair = async () => {
    if (chosen.length === 0) return;
    const message = template
      ? t("将在 config.toml 末尾追加 {{v0}} 的定义，设置复制自「{{v1}}」。不会修改会话文件。继续？", {
          v0: chosen.join(", "),
          v1: template,
        })
      : t("将在 config.toml 末尾追加 {{v0}} 的兼容定义，沿用当前 OpenAI 登录与默认地址。不会修改会话文件。继续？", {
          v0: chosen.join(", "),
        });
    if (!window.confirm(message)) return;
    await onRepair(chosen, template || null);
  };

  return (
    <section className="rounded-lg border border-border bg-card p-4 space-y-3">
      <h2 className="text-sm font-semibold flex items-center gap-1.5">
        <Wrench className="w-4 h-4" />
        {t("修复旧会话")}
      </h2>
      <p className="text-xs text-muted-foreground">
        {t("在第三方登录和官方登录之间切换后，旧会话仍记录着原来的 provider。若 config.toml 中已没有它的定义，打开旧会话会提示「Model provider not found」。修复会为这些 provider 补回兼容定义，会话文件、SQLite 和登录信息保持不变。")}
      </p>

      {status.configError && (
        <div className="rounded-md border border-destructive/40 bg-destructive/10 p-2 text-xs text-destructive break-all">
          {status.configError}
        </div>
      )}

      {missing.length === 0 ? (
        <div className="flex items-center gap-1.5 text-xs text-success">
          <CheckCircle2 className="w-3.5 h-3.5" />
          {t("所有会话引用的 provider 都能解析，无需修复。")}
        </div>
      ) : (
        <>
          <div className="space-y-1.5">
            {missing.map((m) => (
              <label
                key={m.provider}
                className="flex items-center gap-3 px-3 py-2 rounded-md border border-warning/40 bg-warning/5 text-xs cursor-pointer"
              >
                <input
                  type="checkbox"
                  checked={selected.has(m.provider)}
                  disabled={busy}
                  onChange={(e) =>
                    setSelected((prev) => {
                      const next = new Set(prev);
                      if (e.target.checked) next.add(m.provider);
                      else next.delete(m.provider);
                      return next;
                    })
                  }
                />
                <span className="font-mono text-foreground">{m.provider}</span>
                {m.isCurrent && (
                  <span className="text-destructive">{t("当前 model_provider 也指向它")}</span>
                )}
                <span className="ml-auto text-muted-foreground">
                  {t("活跃 {{v0}} · 归档 {{v1}} · SQLite {{v2}}", {
                    v0: m.rollouts,
                    v1: m.archived,
                    v2: m.sqliteThreads,
                  })}
                </span>
              </label>
            ))}
          </div>

          <div className="flex flex-col gap-1.5">
            <label className="text-xs text-muted-foreground">{t("补回的定义使用")}</label>
            <select
              value={template}
              onChange={(e) => setTemplate(e.target.value)}
              disabled={busy}
              className="bg-muted border border-border rounded px-2 py-1.5 text-xs"
            >
              <option value="">{t("当前 OpenAI 登录（官方账号，推荐）")}</option>
              {status.configuredProviders
                .filter((p) => !chosen.includes(p))
                .map((p) => (
                  <option key={p} value={p}>
                    {t("复制已配置的「{{v0}}」（第三方网关）", { v0: p })}
                  </option>
                ))}
            </select>
          </div>

          {chosen.length > 0 && (
            <pre className="rounded-md border border-border bg-muted/40 px-3 py-2 text-[11px] font-mono whitespace-pre-wrap break-all text-muted-foreground">
              {chosen.map((id) => compatPreview(id, template)).join("\n\n")}
            </pre>
          )}

          <button
            onClick={() => void handleRepair()}
            disabled={busy || chosen.length === 0 || !!status.configError}
            className="w-full px-3 py-2 text-sm rounded-md bg-primary text-primary-foreground hover:bg-primary/90 disabled:opacity-50 transition-colors flex items-center justify-center gap-1.5"
          >
            <Wrench className="w-4 h-4" />
            {busy ? t("执行中...") : t("修复 {{v0}} 个 provider", { v0: chosen.length })}
          </button>
          <p className="text-[11px] text-muted-foreground">
            {t("如果更希望把旧会话直接归到当前 provider，可改用下方的「同步」。")}
          </p>
        </>
      )}

      {lastRepair && !busy && (
        <div className="rounded-md border border-success/40 bg-success/10 p-3 text-xs space-y-1">
          <div className="font-medium text-success">
            {t("已补充定义：{{v0}}", { v0: lastRepair.addedProviders.join(", ") })}
          </div>
          <div className="text-muted-foreground space-y-0.5">
            <div>
              {lastRepair.template
                ? t("设置复制自「{{v0}}」", { v0: lastRepair.template })
                : t("沿用当前 OpenAI 登录与默认地址")}
            </div>
            <div className="break-all">{t("备份目录：")}{lastRepair.backupDir}</div>
            <div>
              {t("请在 Codex 中关闭并重新打开旧会话；若仍显示旧错误，重启 Codex。需要回退时，在下方备份历史中恢复 config.toml。")}
            </div>
          </div>
        </div>
      )}
    </section>
  );
}

function ExitCodexNotice() {
  const { t } = useTranslation();
  return (
    <p className="flex items-start gap-1.5 text-xs text-warning">
      <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
      <span>{t("请先完全退出 Codex（桌面端、终端会话和编辑器扩展），再继续。")}</span>
    </p>
  );
}

function FailureList({ summary, failures }: { summary: string; failures: SessionFailure[] }) {
  return (
    <details>
      <summary className="cursor-pointer text-warning">{summary}</summary>
      <ul className="mt-1 list-disc list-inside">
        {failures.map((failure) => (
          <li key={failure.path} className="break-all">
            <span className="font-mono">{failure.path}</span>
            {failure.reason && <span className="text-muted-foreground"> — {failure.reason}</span>}
          </li>
        ))}
      </ul>
    </details>
  );
}

function RestoreResultSummary({ result }: { result: RestoreResult }) {
  const { t } = useTranslation();
  const failures = result.failedSessions ?? [];
  return (
    <div className="text-xs text-muted-foreground rounded-md border border-border bg-muted/40 px-3 py-2 space-y-0.5">
      <div>
        {t("恢复完成：还原{{v0}} 个配置文件，{{v1}} 个 rollout 首行。", { v0: result.restoredFiles, v1: result.restoredSessions })}</div>
      {result.safetyBackupDir && (
        <div className="break-all">
          {t("恢复前的状态已自动备份到：")}{result.safetyBackupDir}
        </div>
      )}
      {failures.length > 0 && (
        <FailureList summary={t("{{v0}} 个会话未能恢复", { v0: failures.length })} failures={failures} />
      )}
    </div>
  );
}

function SyncResultSummary({ result }: { result: SyncResult }) {
  const { t } = useTranslation();
  const failures = result.failedRollouts ?? [];
  const compressed = result.skippedCompressed ?? [];
  return (
    <div className="rounded-md border border-success/40 bg-success/10 p-3 text-xs space-y-1">
      <div className="font-medium text-success">
        {t("已同步到")}{result.targetProvider}
      </div>
      <div className="text-muted-foreground space-y-0.5">
        <div>{t("rollout 改写：")}{result.updatedRollouts}</div>
        <div>{t("SQLite 线程改写：")}{result.updatedSqliteRows}</div>
        <div>
          global state：{result.globalStateError
            ? <span className="text-warning break-all">{t("未更新：{{v0}}", { v0: result.globalStateError })}</span>
            : result.globalStateUpdated ? t("已规范化路径") : t("无需改动")}
        </div>
        <div>config.toml：{result.configUpdated ? t("已写入新 provider") : t("未改动")}</div>
        <div className="break-all">{t("备份目录：")}{result.backupDir}</div>
        {failures.length > 0 && (
          <FailureList summary={t("{{v0}} 个会话未能改写", { v0: failures.length })} failures={failures} />
        )}
        {compressed.length > 0 && (
          <FailureList
            summary={t("跳过 {{v0}} 个压缩会话：不支持改写 .jsonl.zst 文件，仍属于原 provider", { v0: compressed.length })}
            failures={compressed.map((path) => ({ path, reason: "" }))}
          />
        )}
      </div>
    </div>
  );
}

function BackupSection({
  backups,
  onSelect,
  onPrune,
  busy,
  keep,
}: {
  backups: BackupSummary[];
  onSelect: (b: BackupSummary) => void;
  onPrune: () => void;
  busy: boolean;
  keep: number;
}) {
  const { t } = useTranslation();
  return (
    <section className="rounded-lg border border-border bg-card p-4 space-y-3">
      <div className="flex items-center justify-between">
        <h2 className="text-sm font-semibold flex items-center gap-1.5">
          <History className="w-4 h-4" />
          {t("备份历史")}</h2>
        <button
          onClick={onPrune}
          disabled={busy || backups.length <= keep}
          className="flex items-center gap-1 px-2 py-1 text-xs rounded border border-border bg-muted hover:bg-accent/50 transition-colors disabled:opacity-50"
          title={t("只保留最近 {{v0}} 份", { v0: keep })}
        >
          <Trash2 className="w-3 h-3" />
          {t("清理旧备份")}</button>
      </div>
      {backups.length === 0 ? (
        <div className="text-xs text-muted-foreground py-4 text-center">
          {t("还没有备份。执行同步后会自动写入到 ~/.codex/backups_state/provider-sync/")}</div>
      ) : (
        <div className="space-y-1.5">
          {backups.map((b) => (
            <div
              key={b.path}
              className="flex items-center gap-3 px-3 py-2 rounded-md border border-border bg-muted/30 hover:bg-muted/60 transition-colors"
            >
              <div className="flex-1 min-w-0 text-xs">
                <div className="font-mono text-foreground truncate">{b.name}</div>
                <div className="text-muted-foreground">
                  {b.kind === "repair"
                    ? t("修复：补充 provider 定义 {{v0}}", { v0: b.targetProvider })
                    : b.kind === "restore"
                    ? t("恢复前自动备份（当时的 provider：{{v0}}）", { v0: b.targetProvider })
                    : <>→ {b.targetProvider} {t("· 改写{{v0}} 个 rollout", { v0: b.changedSessionCount })}</>}
                </div>
                <div className="text-muted-foreground/70 text-[10px] break-all">
                  {b.path}
                </div>
              </div>
              <button
                onClick={() => onSelect(b)}
                disabled={busy}
                className="shrink-0 flex items-center gap-1 px-2 py-1 text-xs rounded border border-border hover:bg-accent transition-colors disabled:opacity-50"
              >
                <RotateCcw className="w-3 h-3" />
                {t("恢复")}</button>
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

function RestoreModal({
  target,
  options,
  onOptionsChange,
  onConfirm,
  onCancel,
  busy,
}: {
  target: BackupSummary;
  options: {
    includeConfig: boolean;
    includeDb: boolean;
    includeSessions: boolean;
    includeGlobalState: boolean;
  };
  onOptionsChange: (
    next: {
      includeConfig: boolean;
      includeDb: boolean;
      includeSessions: boolean;
      includeGlobalState: boolean;
    },
  ) => void;
  onConfirm: () => void;
  onCancel: () => void;
  busy: boolean;
}) {
  const { t } = useTranslation();
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4"
      onClick={onCancel}
      role="dialog"
      aria-modal="true"
    >
      <EscapeToClose onClose={onCancel} />
      <div
        className="bg-card border border-border rounded-lg shadow-lg w-full max-w-md p-4 space-y-3"
        onClick={(e) => e.stopPropagation()}
      >
        <h3 className="text-sm font-semibold flex items-center gap-1.5">
          <RotateCcw className="w-4 h-4" />
          {t("恢复备份")}</h3>
        <div className="text-xs text-muted-foreground space-y-1">
          <div>
            {t("备份：")}<span className="font-mono text-foreground">{target.name}</span>
          </div>
          <div>
            {t("原目标：")}<span className="font-mono text-foreground">{target.targetProvider}</span>
          </div>
        </div>
        <div className="space-y-1.5 pt-2 border-t border-border">
          <Checkbox
            checked={options.includeConfig}
            onChange={(v) => onOptionsChange({ ...options, includeConfig: v })}
            label="config.toml"
          />
          <Checkbox
            checked={options.includeDb}
            onChange={(v) => onOptionsChange({ ...options, includeDb: v })}
            label="state_5.sqlite"
          />
          <Checkbox
            checked={options.includeSessions}
            onChange={(v) => onOptionsChange({ ...options, includeSessions: v })}
            label={t("rollout 文件首行 (session_meta)")}
          />
          <Checkbox
            checked={options.includeGlobalState}
            onChange={(v) =>
              onOptionsChange({ ...options, includeGlobalState: v })
            }
            label=".codex-global-state.json"
          />
        </div>
        <ExitCodexNotice />
        <p className="text-xs text-muted-foreground">
          {t("恢复前会先自动备份当前状态，完成后显示备份位置。")}</p>
        <div className="flex justify-end gap-2 pt-2">
          <button
            onClick={onCancel}
            disabled={busy}
            className="px-3 py-1.5 text-xs rounded border border-border hover:bg-accent transition-colors"
          >
            {t("取消")}</button>
          <button
            onClick={onConfirm}
            disabled={busy}
            className="px-3 py-1.5 text-xs rounded bg-primary text-primary-foreground hover:bg-primary/90 disabled:opacity-50 transition-colors"
          >
            {busy ? t("恢复中...") : t("确认恢复")}
          </button>
        </div>
      </div>
    </div>
  );
}

function Checkbox({
  checked,
  onChange,
  label,
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
  label: string;
}) {
  useTranslation();
  return (
    <label className="flex items-center gap-2 text-xs cursor-pointer">
      <input
        type="checkbox"
        checked={checked}
        onChange={(e) => onChange(e.target.checked)}
        className="rounded border-border"
      />
      <span className="text-foreground">{label}</span>
    </label>
  );
}

import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { useEffect, useState } from "react";
import {
  Check,
  Loader2,
  Pencil,
  Plus,
  Server,
  Settings2,
  Trash2,
  Wifi,
  WifiOff,
  X,
} from "lucide-react";
import {
  activeNodeChanged,
  getActiveNodeId,
  getViewerNodes,
  LOCAL_NODE_ID,
  NODES_KEY,
  probeViewerNode,
  removeViewerNode,
  saveViewerNode,
  setActiveNodeId,
  type NodeStatus,
  type ViewerNode,
} from "../../services/nodeConfig";
import { EscapeToClose } from "../common/EscapeToClose";

declare const __IS_TAURI__: boolean;

const EMPTY_FORM = { name: "", baseUrl: "", token: "" };

export function NodeSelector() {
  const { t } = useTranslation();
  const [nodes, setNodes] = useState(getViewerNodes);
  const [activeId, setActiveId] = useState(getActiveNodeId);
  const [statuses, setStatuses] = useState<Record<string, NodeStatus>>({});
  const [open, setOpen] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [form, setForm] = useState(EMPTY_FORM);
  const [error, setError] = useState<string | null>(null);

  const activeStatus = activeId === LOCAL_NODE_ID ? "online" : statuses[activeId];

  const probe = async (node: ViewerNode) => {
    setStatuses((current) => ({ ...current, [node.id]: "checking" }));
    const status = await probeViewerNode(node);
    setStatuses((current) => ({ ...current, [node.id]: status }));
  };

  useEffect(() => {
    const refresh = () => {
      const next = getViewerNodes();
      if (activeNodeChanged(next)) {
        window.history.replaceState(null, "", "/projects");
        window.location.reload();
        return;
      }
      setNodes(next);
    };
    const onStorage = (event: StorageEvent) => {
      if (event.key === null || event.key === NODES_KEY) refresh();
    };
    window.addEventListener("asv-node-config-changed", refresh);
    window.addEventListener("storage", onStorage);
    return () => {
      window.removeEventListener("asv-node-config-changed", refresh);
      window.removeEventListener("storage", onStorage);
    };
  }, []);

  useEffect(() => {
    const active = nodes.find((node) => node.id === activeId);
    if (!active) return;
    void probe(active);
    const timer = window.setInterval(() => void probe(active), 30_000);
    return () => window.clearInterval(timer);
  }, [activeId, nodes]);

  useEffect(() => {
    if (!open) return;
    for (const node of nodes) void probe(node);
  }, [open]);

  const switchNode = (id: string) => {
    if (id === activeId) return;
    setActiveNodeId(id);
    setActiveId(id);
    window.history.replaceState(null, "", "/projects");
    window.location.reload();
  };

  const startEdit = (node?: ViewerNode) => {
    setEditingId(node?.id ?? null);
    setForm(
      node
        ? { name: node.name, baseUrl: node.baseUrl, token: node.token }
        : EMPTY_FORM,
    );
    setError(null);
  };

  const save = () => {
    try {
      const node = saveViewerNode({ id: editingId ?? undefined, ...form });
      const next = getViewerNodes();
      setNodes(next);
      setEditingId(null);
      setForm(EMPTY_FORM);
      setError(null);
      void probe(node);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  };

  const remove = (node: ViewerNode) => {
    if (!window.confirm(t("确定删除机器“{{v0}}”吗？", { v0: node.name }))) return;
    removeViewerNode(node.id);
  };

  const statusText =
    activeStatus === "online"
      ? t("机器在线")
      : activeStatus === "unauthorized"
        ? t("访问令牌无效")
        : activeStatus === "checking"
          ? t("正在检查连接")
          : activeStatus
            ? t("机器离线")
            : t("尚未检查连接");
  const statusDot =
    activeStatus === "online"
      ? "bg-green-500"
      : activeStatus === "checking"
        ? "bg-yellow-500"
        : activeStatus
          ? "bg-red-500"
          : "bg-muted-foreground";
  const choices = [{ id: LOCAL_NODE_ID, name: __IS_TAURI__ ? t("本机") : t("当前服务器") }, ...nodes];
  const activeName = choices.find((node) => node.id === activeId)?.name ?? "";
  const label = t("当前机器：{{name}}（{{status}}）", { name: activeName, status: statusText });

  // Sidebar rail: a server icon with a status dot; the menu lists the
  // machines (click to switch) and opens machine management.
  return (
    <>
      <div className="relative">
        <button
          type="button"
          aria-label={label}
          title={label}
          aria-haspopup="menu"
          aria-expanded={menuOpen}
          onClick={() => setMenuOpen((value) => !value)}
          className="group flex w-[64px] shrink-0 flex-col items-center gap-0.5 rounded-lg py-1"
        >
          <span
            className={`relative flex h-8 w-8 items-center justify-center rounded-lg transition-colors ${
              menuOpen ? "bg-accent text-foreground" : "text-muted-foreground group-hover:bg-accent/60 group-hover:text-foreground"
            }`}
          >
            <Server className="h-[18px] w-[18px]" />
            <span className={`absolute bottom-1 right-1 h-2 w-2 rounded-full ring-2 ring-secondary ${statusDot}`} />
          </span>
          <span className="w-full truncate px-0.5 text-center text-[10px] leading-3 text-muted-foreground group-hover:text-foreground">
            {activeName}
          </span>
        </button>
        {menuOpen && (
          <>
            <EscapeToClose onClose={() => setMenuOpen(false)} />
            <div className="fixed inset-0 z-[60]" onClick={() => setMenuOpen(false)} />
            <div role="menu" aria-label={t("当前机器")} className="absolute bottom-0 left-full z-[61] ml-2 w-60 rounded-lg border border-border bg-card p-1 shadow-lg">
              <div className="px-2.5 py-1.5 text-[11px] font-medium text-muted-foreground">{t("当前机器")}</div>
              {choices.map((node) => (
                <button
                  key={node.id}
                  type="button"
                  role="menuitemradio"
                  aria-checked={node.id === activeId}
                  onClick={() => { setMenuOpen(false); switchNode(node.id); }}
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-sm hover:bg-accent/60"
                >
                  <Check className={`h-3.5 w-3.5 shrink-0 ${node.id === activeId ? "" : "invisible"}`} />
                  <span className="min-w-0 flex-1 truncate">{node.name}</span>
                  {node.id === activeId && <span className={`h-2 w-2 shrink-0 rounded-full ${statusDot}`} title={statusText} />}
                </button>
              ))}
              <div className="my-1 h-px bg-border" />
              <button
                type="button"
                role="menuitem"
                onClick={() => { setMenuOpen(false); setOpen(true); }}
                className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-sm text-muted-foreground hover:bg-accent/60 hover:text-foreground"
              >
                <Settings2 className="h-3.5 w-3.5 shrink-0" />{t("管理机器")}
              </button>
            </div>
          </>
        )}
      </div>

      {open && (
        <div
          className="fixed inset-0 z-[70] flex items-center justify-center bg-black/50 p-4"
          onClick={() => setOpen(false)}
          role="dialog"
          aria-modal="true"
        >
          <EscapeToClose onClose={() => setOpen(false)} />
          <div
            className="w-[36rem] max-w-full max-h-[85vh] overflow-auto rounded-lg border border-border bg-card shadow-lg"
            onClick={(event) => event.stopPropagation()}
          >
            <div className="flex items-center justify-between border-b border-border p-4">
              <div className="flex items-center gap-2">
                <Server className="h-4 w-4 text-muted-foreground" />
                <h2 className="text-sm font-semibold">{t("机器管理")}</h2>
              </div>
              <button
                onClick={() => setOpen(false)}
                className="p-1 rounded text-muted-foreground hover:bg-accent hover:text-foreground"
                title={t("关闭")}
              >
                <X className="h-4 w-4" />
              </button>
            </div>

            <div className="divide-y divide-border">
              {nodes.map((node) => {
                const status = statuses[node.id];
                return (
                  <div key={node.id} className="flex items-center gap-3 px-4 py-3">
                    {status === "checking" ? (
                      <Loader2 className="h-4 w-4 animate-spin text-muted-foreground" />
                    ) : status === "online" ? (
                      <Wifi className="h-4 w-4 text-success" />
                    ) : status ? (
                      <WifiOff className="h-4 w-4 text-destructive" />
                    ) : (
                      <Server className="h-4 w-4 text-muted-foreground" />
                    )}
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-sm font-medium">{node.name}</div>
                      <div className="truncate text-xs text-muted-foreground">
                        {node.baseUrl}
                      </div>
                    </div>
                    <button
                      onClick={() => void probe(node)}
                      className="p-1.5 rounded text-muted-foreground hover:bg-accent hover:text-foreground"
                      title={t("测试连接")}
                    >
                      <Wifi className="h-3.5 w-3.5" />
                    </button>
                    <button
                      onClick={() => startEdit(node)}
                      className="p-1.5 rounded text-muted-foreground hover:bg-accent hover:text-foreground"
                      title={t("编辑机器")}
                    >
                      <Pencil className="h-3.5 w-3.5" />
                    </button>
                    <button
                      onClick={() => remove(node)}
                      className="p-1.5 rounded text-muted-foreground hover:bg-accent hover:text-destructive"
                      title={t("删除机器")}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                );
              })}
            </div>

            <div className="space-y-3 border-t border-border p-4">
              <div className="flex items-center justify-between">
                <h3 className="text-sm font-medium">
                  {editingId ? t("编辑机器") : t("添加机器")}
                </h3>
                {editingId && (
                  <button
                    onClick={() => startEdit()}
                    className="flex items-center gap-1 text-xs text-muted-foreground hover:text-foreground"
                  >
                    <Plus className="h-3.5 w-3.5" />
                    {t("添加机器")}</button>
                )}
              </div>
              <input
                value={form.name}
                onChange={(event) => setForm({ ...form, name: event.target.value })}
                placeholder={t("机器名称")}
                className="w-full rounded border border-border bg-background px-3 py-2 text-sm"
              />
              <input
                value={form.baseUrl}
                onChange={(event) => setForm({ ...form, baseUrl: event.target.value })}
                placeholder="https://viewer.example.com"
                inputMode="url"
                className="w-full rounded border border-border bg-background px-3 py-2 text-sm font-mono"
              />
              <input
                type="password"
                autoComplete="off"
                value={form.token}
                onChange={(event) => setForm({ ...form, token: event.target.value })}
                placeholder={t("Bearer Token（可选）")}
                className="w-full rounded border border-border bg-background px-3 py-2 text-sm"
              />
              {error && <p className="text-xs text-destructive">{error}</p>}
              <div className="flex justify-end">
                <button
                  onClick={save}
                  className="flex items-center gap-1.5 rounded bg-primary px-3 py-2 text-sm text-primary-foreground hover:opacity-90"
                >
                  <Check className="h-3.5 w-3.5" />
                  {t("保存")}</button>
              </div>
            </div>
          </div>
        </div>
      )}
    </>
  );
}

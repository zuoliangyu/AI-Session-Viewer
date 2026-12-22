import { useEffect, useId, useMemo, useRef, useState, type ComponentType, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";
import { FolderClock, FolderOpen, Keyboard, MessageSquare, Receipt, Search, Settings, SquarePen, TextSearch } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { useAppStore } from "../../stores/appStore";
import { useChatStore } from "../../stores/chatStore";
import { buildSessionMessageUrl } from "../../services/messageNavigation";
import { rankMatches, type Matchable } from "../../services/quickSwitch";
import { readRecentSessions } from "../../services/recentSessions";
import { collapseDirectBuckets, DIRECT_GROUP_ID } from "../../utils/directChat";
import { isSessionSource, sourceSupportsInlineChat, SOURCE_APP_NAMES } from "../../utils/sources";
import { getSettingsSections } from "../settings/sections";
import { ModalDialog } from "../ui/ModalDialog";
import { getSourceLinks, getToolLinks } from "./navigationLinks";
import { SOURCE_OPTIONS, getSourceLabel, readHiddenSources, sourceSupportsStats } from "./sourceOptions";

interface Entry extends Matchable {
  id: string;
  /** What the entry is, shown on the right. */
  kind: string;
  icon: ComponentType<{ className?: string }>;
  run: () => void;
}

const MAX_RESULTS = 40;
/** Entries of each kind offered before anything is typed. */
const MAX_RECENT = 6;
const MAX_PROJECTS = 8;

/** Jump to a page, source, project, recent session or settings section. */
export function QuickSwitcher({ onClose, onShowShortcuts }: { onClose: () => void; onShowShortcuts: () => void }) {
  const { t, i18n } = useTranslation();
  const navigate = useNavigate();
  const { source, projects } = useAppStore(
    useShallow((state) => ({ source: state.source, projects: state.projects })),
  );
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const listRef = useRef<HTMLUListElement>(null);
  const listId = useId();

  const { recent, pages, projectEntries } = useMemo(() => {
    const { setSource } = useAppStore.getState();
    const hidden = readHiddenSources();
    const goToSource = (next: string) => {
      if (isSessionSource(next) && next !== useAppStore.getState().source) setSource(next);
    };

    const recent: Entry[] = readRecentSessions()
      .filter((session) => isSessionSource(session.source) && !hidden.includes(session.source))
      .map((session) => ({
        id: `session:${session.source}:${session.filePath}`,
        label: session.title,
        detail: getSourceLabel(session.source),
        kind: t("最近会话"),
        icon: MessageSquare,
        run: () => {
          goToSource(session.source);
          navigate(buildSessionMessageUrl(session.projectId, session.filePath));
        },
      }));

    const page = (path: string, label: string, icon: Entry["icon"], kind = t("页面")): Entry => ({
      id: `page:${path}`, label, keywords: path, kind, icon, run: () => navigate(path),
    });
    const pages: Entry[] = [
      ...(sourceSupportsInlineChat(source) ? [{
        ...page("/chat", t("新建对话"), SquarePen),
        run: () => { useChatStore.getState().clearChat(); navigate("/chat"); },
      }] : []),
      ...getSourceLinks(source).map((link) => page(link.path, link.label, link.icon)),
      ...(sourceSupportsStats(source) ? [page("/stats/requests", t("逐请求账单"), Receipt)] : []),
      ...getToolLinks().map((link) => page(link.path, link.label, link.icon)),
      ...SOURCE_OPTIONS.filter((option) => option.id !== source && !hidden.includes(option.id)).map((option) => ({
        id: `source:${option.id}`,
        label: SOURCE_APP_NAMES[option.id],
        keywords: option.id,
        kind: t("来源"),
        icon: option.icon,
        run: () => { goToSource(option.id); navigate("/projects"); },
      })),
      page("/settings", t("设置"), Settings),
      ...getSettingsSections().map((section) => page(`/settings?section=${section.id}`, section.label, section.icon, t("设置"))),
      { id: "shortcuts", label: t("快捷键一览"), keywords: "keyboard shortcuts", kind: t("帮助"), icon: Keyboard, run: onShowShortcuts },
    ];

    const projectEntries: Entry[] = collapseDirectBuckets(projects)
      .slice()
      .sort((a, b) => (b.lastModified ?? "").localeCompare(a.lastModified ?? ""))
      .map((project) => ({
        id: `project:${project.id}`,
        label: project.alias ?? project.shortName,
        keywords: project.alias ? project.shortName : undefined,
        detail: project.displayPath,
        kind: t("项目"),
        icon: project.isVirtual ? FolderClock : FolderOpen,
        run: () => navigate(project.id === DIRECT_GROUP_ID ? "/direct-chat" : `/projects/${encodeURIComponent(project.id)}`),
      }));
    return { recent, pages, projectEntries };
    // `i18n.resolvedLanguage`: the labels above are translated here.
  }, [source, projects, navigate, onShowShortcuts, t, i18n.resolvedLanguage]);

  const results = useMemo(() => {
    const text = query.trim();
    const matches = text
      ? rankMatches([...recent, ...pages, ...projectEntries], text, MAX_RESULTS)
      : [...recent.slice(0, MAX_RECENT), ...pages, ...projectEntries.slice(0, MAX_PROJECTS)];
    const searchAll: Entry = {
      id: "search",
      label: t("在全部会话中搜索…"),
      detail: text ? `${getSourceLabel(source)} · ${text}` : getSourceLabel(source),
      kind: t("搜索"),
      icon: TextSearch,
      run: () => {
        if (!text) { navigate("/search"); return; }
        void useAppStore.getState().search(text);
        // A new id makes an already open search page pick up the query.
        navigate("/search", { state: { searchId: Date.now() } });
      },
    };
    return [...matches, searchAll];
  }, [query, recent, pages, projectEntries, source, navigate, t]);

  const selected = Math.min(active, results.length - 1);
  useEffect(() => {
    listRef.current?.children[selected]?.scrollIntoView({ block: "nearest" });
  }, [selected, results]);

  const run = (entry: Entry) => {
    onClose();
    entry.run();
  };

  const handleKeyDown = (event: KeyboardEvent) => {
    if (event.key === "ArrowDown") setActive((selected + 1) % results.length);
    else if (event.key === "ArrowUp") setActive((selected - 1 + results.length) % results.length);
    else if (event.key === "PageDown") setActive(Math.min(selected + 8, results.length - 1));
    else if (event.key === "PageUp") setActive(Math.max(selected - 8, 0));
    // Only from the input: Enter on the footer button belongs to that button.
    else if (event.key === "Enter" && event.target instanceof HTMLInputElement) run(results[selected]);
    else return;
    event.preventDefault();
  };

  return (
    <ModalDialog label={t("快速跳转")} onClose={onClose} onKeyDown={handleKeyDown} className="mx-auto mb-auto mt-[12vh] w-[min(36rem,calc(100vw-2rem))]">
      <div className="flex max-h-[70vh] flex-col">
        <div className="flex items-center gap-2 border-b border-border px-4 py-3">
          <Search className="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden />
          <input
            autoFocus
            role="combobox"
            aria-expanded
            aria-controls={listId}
            aria-activedescendant={`${listId}-${selected}`}
            aria-label={t("跳转到页面、来源、项目、最近会话或设置")}
            placeholder={t("跳转到页面、来源、项目、最近会话或设置")}
            autoComplete="off"
            spellCheck={false}
            value={query}
            onChange={(event) => { setQuery(event.target.value); setActive(0); }}
            className="min-w-0 flex-1 bg-transparent text-sm outline-none placeholder:text-muted-foreground"
          />
        </div>
        <ul ref={listRef} id={listId} role="listbox" aria-label={t("快速跳转")} className="min-h-0 flex-1 overflow-y-auto p-1.5">
          {results.map((entry, index) => {
            const Icon = entry.icon;
            return (
              <li
                key={entry.id}
                id={`${listId}-${index}`}
                role="option"
                aria-selected={index === selected}
                onMouseMove={() => { if (index !== selected) setActive(index); }}
                // Keeps focus in the input; the click runs the entry.
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => run(entry)}
                className={`flex cursor-pointer items-center gap-2.5 rounded-md px-2.5 py-2 text-sm ${index === selected ? "bg-accent text-foreground" : "text-foreground/90"} ${entry.id === "search" && index > 0 ? "border-t border-border" : ""}`}
              >
                <Icon className="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden />
                <span className="min-w-0 max-w-[60%] shrink-0 truncate">{entry.label}</span>
                <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">{entry.detail}</span>
                <span className="shrink-0 text-[11px] text-muted-foreground">{entry.kind}</span>
              </li>
            );
          })}
        </ul>
        <div className="flex items-center justify-between gap-3 border-t border-border px-4 py-2 text-[11px] text-muted-foreground">
          <span>{t("↑↓ 选择 · Enter 打开 · Esc 关闭")}</span>
          <button type="button" className="underline hover:text-foreground" onClick={() => { onClose(); onShowShortcuts(); }}>{t("快捷键一览")}</button>
        </div>
      </div>
    </ModalDialog>
  );
}

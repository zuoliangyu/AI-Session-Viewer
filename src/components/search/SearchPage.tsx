import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { Fragment, useState, useCallback, useRef, useEffect, useMemo } from "react";
import { useNavigate } from "react-router-dom";
import { useAppStore } from "../../stores/appStore";
import {
  Search,
  Loader2,
  MessageSquare,
  MessagesSquare,
  Tag,
  Copy,
  Check,
  Filter,
} from "lucide-react";
import { formatDateOnly } from "../../utils/dateTime";
import { useShallow } from "zustand/react/shallow";
import { api } from "../../services/api";
import { buildSessionMessageUrl } from "../../services/messageNavigation";
import { EmptyState, ErrorState } from "../common/StateViews";
import { TagLoadError } from "../common/TagLoadError";
import { getAssistantName } from "../../utils/sources";
import { useKeyedCopyFeedback } from "../../hooks/useCopyFeedback";
import { parseSearchTerms, splitMatches } from "../../services/searchQuery";
import { copyTextToClipboard } from "../message/utils";

/** Shown while the search index is being built in the background. */
function IndexBuildingHint() {
  const { t } = useTranslation();
  const [progress, setProgress] = useState<{ indexed: number; total: number } | null>(null);

  useEffect(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const check = async () => {
      try {
        const status = await api.getSearchIndexStatus();
        if (!active) return;
        setProgress(status.building ? { indexed: status.indexedSessions, total: status.totalSessions } : null);
        if (status.building) timer = setTimeout(() => void check(), 5000);
      } catch {
        // Searching works without the index, so its status is not worth an error.
        if (active) setProgress(null);
      }
    };
    void check();
    return () => {
      active = false;
      if (timer) clearTimeout(timer);
    };
  }, []);

  if (!progress) return null;
  return (
    <p role="status" className="mb-3 text-xs text-muted-foreground">
      {t("正在建立搜索索引（{{indexed}} / {{total}}），完成前搜索会慢一些，结果不受影响", progress)}
    </p>
  );
}

type SearchMode = "messages" | "sessions";
type SearchScope = "all" | "content" | "session" | "tags";

const sameTags = (left: string[], right: string[]) =>
  left.length === right.length && left.every((tag) => right.includes(tag));

/** Props that make a result card a link for mouse and keyboard. Keys pressed
 *  on the buttons inside the card are left to those buttons. */
function openOnKeyboard(open: () => void) {
  return {
    role: "link",
    tabIndex: 0,
    onClick: open,
    onKeyDown: (event: React.KeyboardEvent) => {
      if (event.target !== event.currentTarget || (event.key !== "Enter" && event.key !== " ")) return;
      event.preventDefault();
      open();
    },
  };
}

const SEARCH_SCOPE_OPTIONS: Array<{ key: SearchScope; label: string }> = [
  { key: "all", get label() { return t("所有"); } },
  { key: "content", get label() { return t("消息内容"); } },
  { key: "session", get label() { return t("会话名称"); } },
  { key: "tags", get label() { return t("标签"); } },
];

export function SearchPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const {
    source,
    searchQuery,
    searchError,
    searchResults,
    searchTruncated,
    searchLoading,
    search,
    searchScope,
    setSearchScope,
    crossProjectTags,
    globalTagFilter,
    loadCrossProjectTags,
    setGlobalTagFilter,
    timeZone,
  } = useAppStore(
    useShallow((state) => ({
      source: state.source,
      searchQuery: state.searchQuery,
      searchError: state.searchError,
      searchResults: state.searchResults,
      searchTruncated: state.searchTruncated,
      searchLoading: state.searchLoading,
      search: state.search,
      searchScope: state.searchScope,
      setSearchScope: state.setSearchScope,
      crossProjectTags: state.crossProjectTags,
      globalTagFilter: state.globalTagFilter,
      loadCrossProjectTags: state.loadCrossProjectTags,
      setGlobalTagFilter: state.setGlobalTagFilter,
      timeZone: state.timeZone,
    })),
  );
  const [query, setQuery] = useState(searchQuery);
  const searchPending = query !== searchQuery || searchLoading;
  const [searchMode, setSearchMode] = useState<SearchMode>("messages");
  const debounceRef = useRef<ReturnType<typeof setTimeout>>(null);
  const { copiedKey: copiedFilePath, markCopied: markFilePathCopied } = useKeyedCopyFeedback<string>(2000);
  const [copyError, setCopyError] = useState(false);

  const handleCopySessionName = async (e: React.MouseEvent, filePath: string, name: string) => {
    e.preventDefault();
    e.stopPropagation();
    const copied = await copyTextToClipboard(name);
    setCopyError(!copied);
    if (copied) markFilePathCopied(filePath);
  };

  useEffect(() => {
    void loadCrossProjectTags();
  }, [source, loadCrossProjectTags]);

  useEffect(() => {
    setQuery(useAppStore.getState().searchQuery);
    return () => {
      if (debounceRef.current) clearTimeout(debounceRef.current);
    };
  }, [source]);

  // The tag filter is applied by the backend, and the projects page can
  // change it too: search again whenever the results used another filter.
  useEffect(() => {
    const state = useAppStore.getState();
    if (state.searchQuery.trim() && !sameTags(state.searchTags, globalTagFilter)) {
      void state.search(state.searchQuery);
    }
  }, [globalTagFilter]);

  const handleSearch = useCallback(
    (value: string) => {
      setQuery(value);
      if (debounceRef.current) clearTimeout(debounceRef.current);
      if (!value.trim()) {
        void search(value);
        return;
      }
      debounceRef.current = setTimeout(() => {
        search(value);
      }, 300);
    },
    [search]
  );

  const terms = useMemo(() => parseSearchTerms(searchQuery), [searchQuery]);
  const highlightMatch = (text: string) => splitMatches(text, terms).map((part, i) => (
    part.match
      ? <mark key={i} className="bg-warning/30 text-foreground rounded px-0.5">{part.text}</mark>
      : <Fragment key={i}>{part.text}</Fragment>
  ));

  const buildSessionLink = (
    projectId: string,
    filePath: string,
    matchedMessageId?: string | null,
  ) => {
    return buildSessionMessageUrl(projectId, filePath, matchedMessageId, {
      matchedOnly: true,
      searchQuery: searchQuery.trim(),
    });
  };

  const handleResultClick = (result: (typeof searchResults)[0]) => {
    navigate(buildSessionLink(result.projectId, result.filePath, result.matchedMessageId));
  };

  const getRoleLabel = (role: string) => {
    if (role === "user") return t("用户");
    if (role === "tool") return "Tool";
    if (role === "system") return t("系统提示");
    if (role === "session") return t("会话名");
    if (role === "tag") return t("标签");
    return getAssistantName(source);
  };

  const allGlobalTags = useMemo(() => {
    const tagSet = new Set<string>(globalTagFilter); // a selected tag may be gone; it must stay removable
    for (const tags of Object.values(crossProjectTags)) {
      for (const tag of tags) {
        tagSet.add(tag);
      }
    }
    return Array.from(tagSet).sort();
  }, [crossProjectTags, globalTagFilter]);

  const toggleGlobalTag = useCallback((tag: string) => {
    if (globalTagFilter.includes(tag)) {
      setGlobalTagFilter(globalTagFilter.filter((t) => t !== tag));
    } else {
      setGlobalTagFilter([...globalTagFilter, tag]);
    }
  }, [globalTagFilter, setGlobalTagFilter]);

  const groupedSessions = useMemo(() => {
    if (searchMode !== "sessions") return [];
    const groups = new Map<string, {
      projectId: string;
      projectName: string;
      alias: string | null;
      firstPrompt: string | null;
      threadName: string | null;
      tags: string[] | null;
      filePath: string;
      matchCount: number;
      latestTimestamp: string;
      matchedTexts: string[];
      totalMessageCount: number;
      firstMatchedMessageId: string | null;
    }>();

    for (const r of searchResults) {
      const existing = groups.get(r.filePath);
      if (existing) {
        existing.matchCount++;
        if (r.timestamp && r.timestamp > existing.latestTimestamp) {
          existing.latestTimestamp = r.timestamp;
        }
        if (existing.matchedTexts.length < 3) {
          existing.matchedTexts.push(r.matchedText);
        }
        if (!existing.firstMatchedMessageId && r.matchedMessageId) {
          existing.firstMatchedMessageId = r.matchedMessageId;
        }
      } else {
        groups.set(r.filePath, {
          projectId: r.projectId,
          projectName: r.projectName,
          alias: r.alias,
          firstPrompt: r.firstPrompt,
          threadName: r.threadName,
          tags: r.tags,
          filePath: r.filePath,
          matchCount: 1,
          latestTimestamp: r.timestamp || "",
          matchedTexts: [r.matchedText],
          totalMessageCount: r.totalMessageCount,
          firstMatchedMessageId: r.matchedMessageId,
        });
      }
    }

    // Keep the backend's order: newest session first.
    return Array.from(groups.values());
  }, [searchResults, searchMode]);

  return (
    <div className="workspace-page">
      <div className="mb-5"><h1 className="workspace-page-title">{t("搜索会话")}</h1><p className="workspace-page-description">{t("查找消息、会话名称和标签")}</p></div>

      <div className="relative mb-4">
        <Search className="absolute left-3 top-1/2 -translate-y-1/2 w-4 h-4 text-muted-foreground" />
        <input
          type="search"
          aria-label={t("搜索会话")}
          value={query}
          onChange={(e) => handleSearch(e.target.value)}
          placeholder={t("搜索会话，多个词需同时出现，用双引号搜索整句")}
          className="w-full pl-10 pr-4 py-2.5 bg-card border border-border rounded-lg text-sm focus:outline-none focus:ring-2 focus:ring-ring placeholder:text-muted-foreground"
          autoFocus
        />
        {searchPending && (
          <Loader2 className="absolute right-3 top-1/2 -translate-y-1/2 w-4 h-4 animate-spin text-muted-foreground" />
        )}
      </div>

      <div className="flex flex-wrap items-center gap-2 mb-4">
        <div className="flex items-center gap-1 rounded-lg bg-muted p-0.5">
          <button
            onClick={() => setSearchMode("messages")}
            className={`flex items-center gap-1.5 px-3 py-1.5 text-xs font-medium rounded-md transition-colors ${
              searchMode === "messages"
                ? "bg-background text-foreground shadow-sm"
                : "text-muted-foreground hover:text-foreground"
            }`}
          >
            <MessageSquare className="w-3.5 h-3.5" />
            {t("消息")}</button>
          <button
            onClick={() => setSearchMode("sessions")}
            className={`flex items-center gap-1.5 px-3 py-1.5 text-xs font-medium rounded-md transition-colors ${
              searchMode === "sessions"
                ? "bg-background text-foreground shadow-sm"
                : "text-muted-foreground hover:text-foreground"
            }`}
          >
            <MessagesSquare className="w-3.5 h-3.5" />
            {t("会话")}</button>
        </div>

        <div className="flex flex-wrap items-center gap-1 rounded-md border border-border bg-card p-1">
          <span className="inline-flex items-center gap-1 px-2 text-xs text-muted-foreground">
            <Filter className="w-3.5 h-3.5" />
            {t("匹配范围")}</span>
          {SEARCH_SCOPE_OPTIONS.map((option) => (
            <button
              key={option.key}
              onClick={() => {
                if (debounceRef.current) clearTimeout(debounceRef.current);
                setSearchScope(option.key, query);
              }}
              className={`px-3 py-1 text-xs rounded-md transition-colors ${
                searchScope === option.key
                  ? "bg-primary text-primary-foreground"
                  : "text-muted-foreground hover:text-foreground hover:bg-accent"
              }`}
            >
              {option.label}
            </button>
          ))}
        </div>
      </div>

      <IndexBuildingHint />
      <TagLoadError />
      {allGlobalTags.length > 0 && (
        <details className="workspace-filter"><summary>{t("标签筛选")}{globalTagFilter.length > 0 ? t(" · 已选 ") + globalTagFilter.length : ""}</summary>
        <div className="flex flex-wrap items-center gap-2">
          <Tag className="w-3.5 h-3.5 text-muted-foreground shrink-0" />
          {allGlobalTags.map((tag) => (
            <button
              key={tag}
              onClick={() => toggleGlobalTag(tag)}
              className={`px-2.5 py-1 text-xs rounded-full border transition-colors ${
                globalTagFilter.includes(tag)
                  ? "bg-primary text-primary-foreground border-primary"
                  : "bg-muted/50 text-muted-foreground border-border hover:border-primary/50"
              }`}
            >
              {tag}
            </button>
          ))}
          {globalTagFilter.length > 0 && (
            <button
              onClick={() => setGlobalTagFilter([])}
              className="px-2 py-1 text-xs text-muted-foreground hover:text-foreground transition-colors"
            >
              {t("清除筛选")}</button>
          )}
        </div></details>
      )}

      {copyError && (
        <p role="alert" className="mb-3 text-xs text-destructive">{t("复制失败，请手动选择文本复制")}</p>
      )}

      {searchPending ? null : searchError !== null ? (
        <ErrorState title={t("搜索失败")} message={searchError} onRetry={() => void search(query)} />
      ) : searchResults.length > 0 ? (
        <>
        {searchTruncated && (
          <p role="status" className="mb-3 rounded-md border border-warning/40 bg-warning/5 px-3 py-2 text-xs text-warning">
            {t("结果已截断：只显示最近会话中的前 {{n}} 条，可增加关键词或用标签缩小范围", { n: searchResults.length })}
          </p>
        )}
        {searchMode === "messages" ? (
          <div className="space-y-3">
            <p className="text-sm text-muted-foreground">
              {t("找到{{v0}} 条结果", { v0: searchResults.length })}
            </p>
            {searchResults.map((result, i) => {
              const sessionTitle = result.alias || result.threadName || result.firstPrompt || t("（无标题）");
              return (
                <div
                  key={`${result.filePath}-${result.role}-${result.matchedMessageId || i}`}
                  {...openOnKeyboard(() => handleResultClick(result))}
                  className="bg-card border border-border rounded-lg p-3 hover:border-primary/50 hover:bg-accent/30 transition-all cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <div className="flex items-center gap-2 mb-2 flex-wrap">
                    <span className="text-xs px-2 py-0.5 bg-muted rounded font-medium">
                      {result.projectName}
                    </span>
                    <span className="text-xs text-muted-foreground">
                      {getRoleLabel(result.role)}
                    </span>
                    <span className="text-xs px-2 py-0.5 bg-primary/15 text-primary rounded font-medium">
                      {t("共{{v0}} 条消息", { v0: result.totalMessageCount })}</span>
                    {result.timestamp && (
                      <span className="text-xs text-muted-foreground ml-auto">
                        {formatDateOnly(result.timestamp, timeZone)}
                      </span>
                    )}
                  </div>

                  <div className="flex items-center gap-2 mb-2">
                    <MessageSquare className="w-3.5 h-3.5 text-muted-foreground shrink-0" />
                    <span className="text-sm text-foreground truncate flex-1">
                      {sessionTitle}
                    </span>
                    <button
                      onClick={(e) => handleCopySessionName(e, result.filePath, sessionTitle)}
                      className="shrink-0 inline-flex items-center gap-1 rounded-md border border-border px-2 py-1 text-xs text-muted-foreground hover:text-foreground hover:bg-accent transition-colors"
                      title={t("复制会话名")}
                    >
                      {copiedFilePath === result.filePath ? (
                        <>
                          <Check className="w-3 h-3 text-success" />
                          {t("已复制")}</>
                      ) : (
                        <>
                          <Copy className="w-3 h-3" />
                          {t("复制会话名")}</>
                      )}
                    </button>
                  </div>

                  {result.tags && result.tags.length > 0 && (
                    <div className="flex items-center gap-1.5 mb-2 flex-wrap">
                      {result.tags.map((tag) => (
                        <button
                          key={tag}
                          onClick={(e) => {
                            e.preventDefault();
                            e.stopPropagation();
                            toggleGlobalTag(tag);
                          }}
                          className={`inline-block px-2 py-0.5 text-xs rounded-full transition-colors ${
                            globalTagFilter.includes(tag)
                              ? "bg-primary text-primary-foreground"
                              : "bg-primary/15 text-primary hover:bg-primary/25"
                          }`}
                        >
                          {tag}
                        </button>
                      ))}
                    </div>
                  )}

                  <p className="text-sm font-mono whitespace-pre-wrap break-all">
                    {highlightMatch(result.matchedText)}
                  </p>
                </div>
              );
            })}
          </div>
        ) : (
          <div className="space-y-3">
            <p className="text-sm text-muted-foreground">
              {t("找到{{v0}} 个会话（共{{v1}} 条匹配）", { v0: groupedSessions.length, v1: searchResults.length })}
            </p>
            {groupedSessions.map((session) => {
              const title = session.alias || session.threadName || session.firstPrompt || t("（无标题）");
              return (
                <div
                  key={session.filePath}
                  {...openOnKeyboard(() => {
                    navigate(
                      buildSessionLink(
                        session.projectId,
                        session.filePath,
                        session.firstMatchedMessageId
                      )
                    );
                  })}
                  className="bg-card border border-border rounded-lg p-3 hover:border-primary/50 hover:bg-accent/30 transition-all cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <div className="flex items-center gap-2 mb-2 flex-wrap">
                    <span className="text-xs px-2 py-0.5 bg-muted rounded font-medium">
                      {session.projectName}
                    </span>
                    <span className="text-xs px-2 py-0.5 bg-primary/15 text-primary rounded font-medium">
                      {session.matchCount} {t("条匹配")}</span>
                    <span className="text-xs px-2 py-0.5 bg-muted text-muted-foreground rounded font-medium">
                      {t("共{{v0}} 条消息", { v0: session.totalMessageCount })}</span>
                    {session.latestTimestamp && (
                      <span className="text-xs text-muted-foreground ml-auto">
                        {formatDateOnly(session.latestTimestamp, timeZone)}
                      </span>
                    )}
                  </div>

                  <div className="flex items-center gap-2 mb-2">
                    <MessagesSquare className="w-3.5 h-3.5 text-muted-foreground shrink-0" />
                    <span className="text-sm text-foreground truncate flex-1">
                      {title}
                    </span>
                    <button
                      onClick={(e) => handleCopySessionName(e, session.filePath, title)}
                      className="shrink-0 inline-flex items-center gap-1 rounded-md border border-border px-2 py-1 text-xs text-muted-foreground hover:text-foreground hover:bg-accent transition-colors"
                      title={t("复制会话名")}
                    >
                      {copiedFilePath === session.filePath ? (
                        <>
                          <Check className="w-3 h-3 text-success" />
                          {t("已复制")}</>
                      ) : (
                        <>
                          <Copy className="w-3 h-3" />
                          {t("复制会话名")}</>
                      )}
                    </button>
                  </div>

                  {session.tags && session.tags.length > 0 && (
                    <div className="flex items-center gap-1.5 mb-2 flex-wrap">
                      {session.tags.map((tag) => (
                        <button
                          key={tag}
                          onClick={(e) => {
                            e.preventDefault();
                            e.stopPropagation();
                            toggleGlobalTag(tag);
                          }}
                          className={`inline-block px-2 py-0.5 text-xs rounded-full transition-colors ${
                            globalTagFilter.includes(tag)
                              ? "bg-primary text-primary-foreground"
                              : "bg-primary/15 text-primary hover:bg-primary/25"
                          }`}
                        >
                          {tag}
                        </button>
                      ))}
                    </div>
                  )}

                  <div className="space-y-1">
                    {session.matchedTexts.map((text, i) => (
                      <p key={i} className="text-xs font-mono text-muted-foreground whitespace-pre-wrap break-all line-clamp-1">
                        {highlightMatch(text)}
                      </p>
                    ))}
                    {session.matchCount > 3 && (
                      <p className="text-xs text-muted-foreground/70">
                        {t("还有{{v0}} 条匹配...", { v0: session.matchCount - 3 })}</p>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
        </>
      ) : query.trim() ? (
        <EmptyState
          title={
            globalTagFilter.length > 0
              ? t("没有匹配标签筛选条件的搜索结果")
              : t("未找到匹配的结果")
          }
        />
      ) : !query ? (
        <EmptyState icon={<Search className="h-8 w-8" />} title={t("输入关键词搜索所有会话内容")} />
      ) : null}
    </div>
  );
}

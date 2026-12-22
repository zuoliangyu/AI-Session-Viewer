import {
  ArrowLeftRight,
  BarChart3,
  FolderOpen,
  FolderX,
  LayoutGrid,
  Repeat,
  Search,
  Sparkles,
  Star,
  Trash2,
  type LucideIcon,
} from "lucide-react";
import { t } from "../../i18n/index.js";
import { sourceSupportsDelete, sourceSupportsStats, type SessionSource } from "./sourceOptions";

export interface NavigationLink {
  path: string;
  label: string;
  icon: LucideIcon;
}

/** Pages of one source, for the sidebar and the quick switcher. */
export function getSourceLinks(source: SessionSource): NavigationLink[] {
  return [
    { path: "/projects", label: t("所有项目"), icon: FolderOpen },
    { path: "/search", label: t("搜索会话"), icon: Search },
    { path: "/bookmarks", label: t("收藏"), icon: Star },
    ...(sourceSupportsStats(source) ? [{ path: "/stats", label: t("使用统计"), icon: BarChart3 }] : []),
    { path: "/skills", label: "Skills", icon: Sparkles },
    ...(sourceSupportsDelete(source) ? [{ path: "/cleanup", label: t("无效项管理"), icon: FolderX }] : []),
    ...(source === "codex" ? [{ path: "/provider-sync", label: t("Provider 同步"), icon: Repeat }] : []),
  ];
}

/** Pages that don't depend on the source. */
export function getToolLinks(): NavigationLink[] {
  return [
    { path: "/recyclebin", label: t("回收站"), icon: Trash2 },
    { path: "/transfer", label: t("会话迁移"), icon: ArrowLeftRight },
    { path: "/apps", label: t("应用页"), icon: LayoutGrid },
  ];
}

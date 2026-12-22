import { BookOpen, CircleDollarSign, Info, MessageSquare, ReceiptText, RefreshCcw, Search, SlidersHorizontal, type LucideIcon } from "lucide-react";
import { t } from "../../i18n/index.js";

export type SettingsSection = "general" | "chat" | "search" | "pricing" | "usage" | "update" | "guide" | "about";

/** Sections of the settings page, linked as `/settings?section=<id>`. */
export function getSettingsSections(): { id: SettingsSection; label: string; icon: LucideIcon }[] {
  return [
    { id: "general", label: t("显示设置"), icon: SlidersHorizontal },
    { id: "chat", label: t("对话设置"), icon: MessageSquare },
    { id: "search", label: t("搜索索引"), icon: Search },
    { id: "pricing", label: t("模型价格"), icon: CircleDollarSign },
    { id: "usage", label: t("用量记录"), icon: ReceiptText },
    ...(__IS_TAURI__ ? [{ id: "update" as const, label: t("更新检查"), icon: RefreshCcw }] : []),
    { id: "guide", label: t("使用说明"), icon: BookOpen },
    { id: "about", label: t("关于作者"), icon: Info },
  ];
}

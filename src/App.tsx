import { t } from "./i18n/index.js";
import { useTranslation } from "react-i18next";
import { Suspense, lazy, type ReactNode } from "react";
import { Navigate, Route, Routes } from "react-router-dom";
import { AppLayout } from "./components/layout/AppLayout";
import { AuthGate } from "./components/auth/AuthGate";

const ProjectsPage = lazy(async () => {
  const module = await import("./components/project/ProjectsPage");
  return { default: module.ProjectsPage };
});
const DirectChatDatesPage = lazy(async () => {
  const module = await import("./components/project/DirectChatDatesPage");
  return { default: module.DirectChatDatesPage };
});
const SessionsPage = lazy(async () => {
  const module = await import("./components/session/SessionsPage");
  return { default: module.SessionsPage };
});
const MessagesPage = lazy(async () => {
  const module = await import("./components/message/MessagesPage");
  return { default: module.MessagesPage };
});
const SearchPage = lazy(async () => {
  const module = await import("./components/search/SearchPage");
  return { default: module.SearchPage };
});
const StatsPage = lazy(async () => {
  const module = await import("./components/stats/StatsPage");
  return { default: module.StatsPage };
});
const RequestLogPage = lazy(async () => {
  const module = await import("./components/stats/RequestLogPage");
  return { default: module.RequestLogPage };
});
const ChatPage = lazy(async () => {
  const module = await import("./components/chat/ChatPage");
  return { default: module.ChatPage };
});
const BookmarksPage = lazy(async () => {
  const module = await import("./components/bookmark/BookmarksPage");
  return { default: module.BookmarksPage };
});
const RecyclebinPage = lazy(async () => {
  const module = await import("./components/recyclebin/RecyclebinPage");
  return { default: module.RecyclebinPage };
});
const InvalidItemsPage = lazy(async () => {
  const module = await import("./components/cleanup");
  return { default: module.InvalidItemsPage };
});
const ProviderSyncPage = lazy(async () => {
  const module = await import("./components/provider-sync/ProviderSyncPage");
  return { default: module.ProviderSyncPage };
});
const TransferPage = lazy(async () => {
  const module = await import("./components/transfer/TransferPage");
  return { default: module.TransferPage };
});
const SettingsPage = lazy(async () => {
  const module = await import("./components/settings/SettingsPage");
  return { default: module.SettingsPage };
});
const AppsPage = lazy(async () => {
  const module = await import("./components/apps/AppsPage");
  return { default: module.AppsPage };
});
const SkillsPage = lazy(async () => {
  const module = await import("./components/skills/SkillsPage");
  return { default: module.SkillsPage };
});

function RouteFallback() {
  const { t } = useTranslation();
  return (
    <div className="flex h-full items-center justify-center text-sm text-muted-foreground">
      {t("页面加载中...")}</div>
  );
}

function LazyRoute({ children }: { children: ReactNode }) {
  useTranslation();
  return <Suspense fallback={<RouteFallback />}>{children}</Suspense>;
}

function App() {
  useTranslation();
  return (
    <>
      <AuthGate />
      <Routes>
        <Route element={<AppLayout />}>
        <Route path="/" element={<Navigate to="/projects" replace />} />
        <Route
          path="/projects"
          element={
            <LazyRoute>
              <ProjectsPage />
            </LazyRoute>
          }
        />
        <Route
          path="/direct-chat"
          element={
            <LazyRoute>
              <DirectChatDatesPage />
            </LazyRoute>
          }
        />
        <Route
          path="/projects/:projectId"
          element={
            <LazyRoute>
              <SessionsPage />
            </LazyRoute>
          }
        />
        <Route
          path="/projects/:projectId/session/*"
          element={
            <LazyRoute>
              <MessagesPage />
            </LazyRoute>
          }
        />
        <Route
          path="/search"
          element={
            <LazyRoute>
              <SearchPage />
            </LazyRoute>
          }
        />
        <Route
          path="/apps"
          element={
            <LazyRoute>
              <AppsPage />
            </LazyRoute>
          }
        />
        <Route
          path="/settings"
          element={
            <LazyRoute>
              <SettingsPage />
            </LazyRoute>
          }
        />
        <Route
          path="/stats"
          element={
            <LazyRoute>
              <StatsPage />
            </LazyRoute>
          }
        />
        <Route
          path="/stats/requests"
          element={
            <LazyRoute>
              <RequestLogPage />
            </LazyRoute>
          }
        />
        <Route
          path="/bookmarks"
          element={
            <LazyRoute>
              <BookmarksPage />
            </LazyRoute>
          }
        />
        <Route
          path="/cleanup"
          element={
            <LazyRoute>
              <InvalidItemsPage />
            </LazyRoute>
          }
        />
        <Route
          path="/recyclebin"
          element={
            <LazyRoute>
              <RecyclebinPage />
            </LazyRoute>
          }
        />
        <Route
          path="/provider-sync"
          element={
            <LazyRoute>
              <ProviderSyncPage />
            </LazyRoute>
          }
        />
        <Route
          path="/transfer"
          element={
            <LazyRoute>
              <TransferPage />
            </LazyRoute>
          }
        />
        <Route
          path="/skills"
          element={
            <LazyRoute>
              <SkillsPage />
            </LazyRoute>
          }
        />
        <Route
          path="/chat"
          element={
            <LazyRoute>
              <ChatPage />
            </LazyRoute>
          }
        />
        <Route
          path="/chat/:sessionId"
          element={
            <LazyRoute>
              <ChatPage />
            </LazyRoute>
          }
        />
        </Route>
      </Routes>
    </>
  );
}

export default App;

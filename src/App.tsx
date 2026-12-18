import { lazy, Suspense, useEffect, useState } from "react";
import { ErrorModal } from "./components/ErrorModal";
import { listen } from "@tauri-apps/api/event";
import { refreshProxyStatus } from "./api";
import { TopNav } from "./components/TopNav";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { beginCoreBusy } from "./coreBusy";
import { CoreDownloadToast } from "./components/CoreDownloadToast";
import { ImportIntentProvider, useImportIntent } from "./ImportIntentContext";
import { LocaleProvider, useI18n } from "./i18n";
import { ThemeProvider } from "./theme";
import { DashboardPage } from "./pages/DashboardPage";
import type { NavKey } from "./types";
import { UiModeProvider, useUiMode } from "./ui/UiModeContext";
import { SimpleShell } from "./ui/simple";
import { useViewportScale } from "./hooks/useViewportScale";
import { useGlobalShortcuts } from "./hooks/useGlobalShortcuts";
import "./App.css";

// Cmd/Ctrl+<digit> → tab, matching TopNav's on-screen order.
const PRO_SHORTCUT_MAP: Partial<Record<string, NavKey>> = {
  "1": "dashboard",
  "2": "nodes",
  "3": "config",
  "4": "traffic",
  "5": "logs",
};

// Secondary pages: code-split so low-memory WebView recreate only parses home first.
const ConfigPage = lazy(() =>
  import("./pages/ConfigPage").then((m) => ({ default: m.ConfigPage })),
);
const NodesPage = lazy(() =>
  import("./pages/NodesPage").then((m) => ({ default: m.NodesPage })),
);
const ChainPage = lazy(() =>
  import("./pages/ChainPage").then((m) => ({ default: m.ChainPage })),
);
const TrafficPage = lazy(() =>
  import("./pages/TrafficPage").then((m) => ({ default: m.TrafficPage })),
);
const LogsPage = lazy(() =>
  import("./pages/LogsPage").then((m) => ({ default: m.LogsPage })),
);
const SettingsPage = lazy(() =>
  import("./pages/SettingsPage").then((m) => ({ default: m.SettingsPage })),
);

function PageFallback() {
  return (
    <div className="page page-fallback" aria-busy="true">
      <div className="skel skel-line skel-w-40" />
      <div className="skel skel-block" />
      <div className="skel skel-line skel-w-60" />
      <div className="skel skel-line skel-w-50" />
    </div>
  );
}

function ProShell() {
  const [nav, setNav] = useState<NavKey>("dashboard");
  const { token, prefill } = useImportIntent();

  // One-click subscribe → jump to profiles so ConfigPage can open the add form.
  useEffect(() => {
    if (token && prefill) setNav("config");
  }, [token, prefill]);

  useGlobalShortcuts(PRO_SHORTCUT_MAP, setNav, "settings");

  return (
    <div className="app-shell">
      <TopNav active={nav} onChange={setNav} />
      <main className="main">
        {/* key={nav} forces a remount on page switch → triggers the CSS
            page-enter fade/slide animation below. The settings host also
            gets a marker class so CSS can flex-fill .main (embedded-tab
            scroll behavior, see .settings-enter in App.css). */}
        <div
          className={`page-enter${nav === "settings" ? " settings-enter" : ""}`}
          key={nav}
        >
          {nav === "dashboard" && (
            <DashboardPage
              onGoProfiles={() => setNav("config")}
              onGoNodes={() => setNav("nodes")}
              onGoTraffic={() => setNav("traffic")}
              onGoSettings={() => setNav("settings")}
            />
          )}
          {nav !== "dashboard" && (
            <Suspense fallback={<PageFallback />}>
              {nav === "config" && <ConfigPage />}
              {nav === "chain" && <ChainPage />}
              {nav === "nodes" && <NodesPage />}
              {nav === "traffic" && <TrafficPage />}
              {nav === "logs" && <LogsPage />}
              {nav === "settings" && <SettingsPage />}
            </Suspense>
          )}
        </div>
      </main>
      <CoreDownloadToast />
    </div>
  );
}

function AppShell() {
  const { mode } = useUiMode();
  const { t } = useI18n();
  // A stall (no usable candidate) is told once, as a toast — the chain card
  // keeps the reason and retry time; a modal for it interrupted work without
  // offering an action.
  const [stalledToast, setStalledToast] = useState(false);
  const [applyError, setApplyError] = useState<string | null>(null);
  const [switched, setSwitched] = useState(false);
  useEffect(() => {
    let timer: number | undefined;
    const subscription = listen<boolean>("chain-failover", ({ payload }) => {
      window.clearTimeout(timer);
      setSwitched(payload);
      if (payload) timer = window.setTimeout(() => setSwitched(false), 4500);
      else {
        setStalledToast(true);
        timer = window.setTimeout(() => setStalledToast(false), 6000);
      }
    });
    return () => {
      window.clearTimeout(timer);
      void subscription.then(dispose => dispose());
    };
  }, [t]);

  // Maximize magnification: zoom the whole UI when the OS window exceeds
  // the design size (see hooks/useViewportScale.ts).
  useViewportScale(mode);

  // The watchdog announces core lifecycle edges (unexpected exit, auto
  // revival, restarts). Polling alone leaves pages stale while hidden or
  // while the runtime lock is busy — resync the shared snapshot the moment
  // the backend announces a change; subscribed pages re-render from it.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void listen("core-status-changed", () => {
      void refreshProxyStatus();
    }).then((dispose) => {
      unlisten = dispose;
    });
    return () => unlisten?.();
  }, []);

  // Background rule/config apply restarts the core outside invoke wrappers —
  // keep the navbar spinner in sync via the apply-status event.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let endBusy: (() => Promise<void>) | undefined;
    void listen<{
      status: "restarting" | "ready" | "error";
      error?: string | null;
    }>("config-apply-status", (event) => {
      const status = event.payload.status;
      void refreshProxyStatus();
      if (status === "restarting") {
        if (!endBusy) endBusy = beginCoreBusy();
      } else {
        void endBusy?.();
        endBusy = undefined;
        if (status === "error") {
          setApplyError(event.payload.error || t("config.applyFailed"));
        } else {
          setApplyError(null);
        }
      }
    }).then((dispose) => {
      unlisten = dispose;
    });
    return () => {
      void endBusy?.();
      unlisten?.();
    };
  }, [t]);

  // Paint immediately from localStorage mode (Rust already sized window on recreate).
  return (
    <>
      {switched && <div role="status" className="toast" style={{ animationDuration: "4.5s" }}>{t("chain.switched")}</div>}
      {stalledToast && <div role="status" className="toast" style={{ animationDuration: "6s" }}>{t("chain.exhaustedToast")}</div>}
      {applyError && (
        <ErrorModal
          message={applyError}
          onClose={() => setApplyError(null)}
        />
      )}
      {/* Crash net: any render exception below would otherwise blank the
         whole window; the boundary reports it to the app log and offers a
         remount. Providers sit above it — a crash inside those still blanks
         (they run before this boundary mounts), but page/shell crashes are
         the realistic class and are fully covered. */}
      <ErrorBoundary>
        {mode === "simple" ? <SimpleShell /> : <ProShell />}
      </ErrorBoundary>
    </>
  );
}

function App() {
  return (
    <ThemeProvider>
      <LocaleProvider>
        <UiModeProvider>
          <ImportIntentProvider>
            <AppShell />
          </ImportIntentProvider>
        </UiModeProvider>
      </LocaleProvider>
    </ThemeProvider>
  );
}

export default App;

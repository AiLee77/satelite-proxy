import { useEffect, useState } from "react";
import { GlassSeg } from "../components/GlassSeg";
import { TrafficStatsModal } from "../components/TrafficStatsModal";
import { useI18n } from "../i18n";
import { getProxyStatus, peekProxyStatus } from "../api";
import type { ProxyStatus } from "../types";
import { ConnectionsPage } from "./ConnectionsPage";
import { FailuresPage } from "./FailuresPage";
import { RequestsPage } from "./RequestsPage";

type TrafficTab = "live" | "history" | "failures";

export function TrafficPage() {
  const { t } = useI18n();
  const [tab, setTab] = useState<TrafficTab>("live");
  // Header ⋮: session traffic split dialog. The trigger sits after the tab
  // segment (same ⋮ pattern as the node/subscription cards), so the header
  // keeps its single row at the design width.
  const [statsOpen, setStatsOpen] = useState(false);
  const [statsModal, setStatsModal] = useState(false);
  const [coreType, setCoreType] = useState<string | null>(
    () => peekProxyStatus()?.core_type ?? null,
  );

  useEffect(() => {
    // Seed from the module snapshot for an instant first paint, then refresh.
    setCoreType(peekProxyStatus()?.core_type ?? null);
    let disposed = false;
    void getProxyStatus()
      .then((status: ProxyStatus) => {
        if (!disposed) setCoreType(status.core_type ?? "singbox");
      })
      .catch(() => {});
    return () => {
      disposed = true;
    };
  }, []);

  // Xray has no per-connection API: the three tabs degrade to their empty
  // states, and raw Xray output lives in 日志页 → 内核日志 (kind selector) —
  // hinted in the description below instead of a duplicated log view here.
  const xrayCore = coreType === "xray";

  const tabOptions = [
    { value: "live", label: t("traffic.tabLive") },
    { value: "history", label: t("traffic.tabHistory") },
    { value: "failures", label: t("traffic.tabFailures") },
  ];

  return (
    <div className="page traffic-page">
      <header className="page-header traffic-header">
        <div>
          <h1>{t("traffic.title")}</h1>
          <p className="page-desc">
            {xrayCore ? t("traffic.xrayHint") : t("traffic.desc")}
          </p>
        </div>
        <GlassSeg
          value={tab}
          ariaLabel={t("traffic.title")}
          onChange={(v) => setTab(v as TrafficTab)}
          options={tabOptions}
        />
        <div className="sub-menu" data-traffic-menu>
          <button
            type="button"
            className="sub-menu-trigger"
            aria-label={t("common.actions")}
            aria-haspopup="menu"
            aria-expanded={statsOpen}
            onClick={() => setStatsOpen((v) => !v)}
          >
            ⋮
          </button>
          {statsOpen && (
            <div className="sub-menu-pop" role="menu">
              <button
                type="button"
                role="menuitem"
                className="sub-menu-item"
                onClick={() => {
                  setStatsOpen(false);
                  setStatsModal(true);
                }}
              >
                {t("traffic.statsTitle")}
              </button>
            </div>
          )}
        </div>
      </header>

      {/* key remounts on tab switch → page-enter fade/slide. */}
      <div className="traffic-panel page-enter" role="tabpanel" key={tab}>
        {tab === "live" ? (
          <ConnectionsPage embedded />
        ) : tab === "history" ? (
          <RequestsPage embedded />
        ) : (
          <FailuresPage embedded />
        )}
      </div>
      {statsModal && <TrafficStatsModal onClose={() => setStatsModal(false)} />}
    </div>
  );
}

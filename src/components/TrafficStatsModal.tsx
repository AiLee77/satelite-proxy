import { useEffect, useState } from "react";
import { getTrafficBreakdown } from "../api";
import type { TrafficBreakdown, TrafficBucket } from "../types";
import { useI18n } from "../i18n";
import { useVisibleInterval } from "../hooks/useVisibleInterval";
import { GlassButton } from "./GlassButton";

const SOURCE_KEYS = {
  connections: "traffic.statsSource.connections",
  outbound: "traffic.statsSource.outbound",
  unavailable: "traffic.statsSource.unavailable",
} as const;

function fmtBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(2)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function Row({ label, bucket }: { label: string; bucket: TrafficBucket }) {
  return (
    <tr>
      <td>{label}</td>
      <td className="mono">{fmtBytes(bucket.uploadTotal)}</td>
      <td className="mono">{fmtBytes(bucket.downloadTotal)}</td>
      <td className="mono">{fmtBytes(bucket.uploadSpeed)}/s</td>
      <td className="mono">{fmtBytes(bucket.downloadSpeed)}/s</td>
    </tr>
  );
}

/** Session traffic split since the core started (Traffic page header ⋮).
 *  Same dialog chrome as the other dialogs; refreshed while open and visible. */
export function TrafficStatsModal({ onClose }: { onClose: () => void }) {
  const { t } = useI18n();
  const [data, setData] = useState<TrafficBreakdown | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    getTrafficBreakdown()
      .then((value) => {
        if (alive) setData(value);
      })
      .catch((e) => {
        if (alive) setError(String(e));
      });
    return () => {
      alive = false;
    };
  }, []);

  useVisibleInterval(
    () =>
      getTrafficBreakdown()
        .then(setData)
        .catch(() => undefined),
    1000,
    true,
  );

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal node-share-modal"
        role="dialog"
        aria-modal="true"
        aria-label={t("traffic.statsTitle")}
        onClick={(e) => e.stopPropagation()}
      >
        <header className="modal-header">
          <h2>{t("traffic.statsTitle")}</h2>
          <button type="button" className="icon-btn" onClick={onClose} aria-label={t("common.close")}>
            ×
          </button>
        </header>
        <div className="modal-body">
          {error ? (
            <p className="confirm-text">{error}</p>
          ) : !data ? (
            <p className="confirm-text" aria-busy="true">…</p>
          ) : (
            <>
              <p className="confirm-text">{t(SOURCE_KEYS[data.source as keyof typeof SOURCE_KEYS] ?? "traffic.statsSource.unavailable")}</p>
              <div className="card table-wrap traffic-stats-table">
                <table className="conn-table">
                  <thead>
                    <tr>
                      <th>{t("traffic.statsScope")}</th>
                      <th>{t("traffic.statsUp")}</th>
                      <th>{t("traffic.statsDown")}</th>
                      <th>{t("traffic.statsUpSpeed")}</th>
                      <th>{t("traffic.statsDownSpeed")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    <Row label={t("traffic.scopeProxy")} bucket={data.proxy} />
                    <Row label={t("traffic.scopeDirect")} bucket={data.direct} />
                    <Row label={t("traffic.statsUnclassified")} bucket={data.unclassified} />
                  </tbody>
                </table>
              </div>
              <p className="field-hint muted">{t("traffic.statsHint")}</p>
            </>
          )}
        </div>
        <footer className="modal-footer">
          <GlassButton variant="primary" onClick={onClose}>
            {t("common.close")}
          </GlassButton>
        </footer>
      </div>
    </div>
  );
}

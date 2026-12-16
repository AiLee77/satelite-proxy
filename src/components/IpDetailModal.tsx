import { useEffect, useState } from "react";
import { checkIpMetadata } from "../api";
import type { IpMetadata } from "../types";
import { useI18n } from "../i18n";
import { GlassButton } from "./GlassButton";

const TYPE_KEYS = {
  unknown: "dashboard.ipType.unknown",
  isp: "dashboard.ipType.isp",
  datacenter: "dashboard.ipType.datacenter",
  residential: "dashboard.ipType.residential",
  mobile: "dashboard.ipType.mobile",
  business: "dashboard.ipType.business",
} as const;
const QUALITY_KEYS = {
  unknown: "dashboard.ipQuality.unknown",
  good: "dashboard.ipQuality.good",
  normal: "dashboard.ipQuality.normal",
  risky: "dashboard.ipQuality.risky",
} as const;

/** Exit-IP details (Dashboard: click the exit IP value). Queried when the
 *  dialog opens only; the backend caches per address for a while. */
export function IpDetailModal({ ip, onClose }: { ip: string; onClose: () => void }) {
  const { t } = useI18n();
  const [data, setData] = useState<IpMetadata | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    setError(null);
    checkIpMetadata(ip)
      .then((value) => {
        if (alive) setData(value);
      })
      .catch((e) => {
        if (alive) setError(String(e));
      });
    return () => {
      alive = false;
    };
  }, [ip]);

  function flag(v: boolean | null | undefined): string {
    return v == null ? "—" : v ? t("dashboard.ipFlagYes") : t("dashboard.ipFlagNo");
  }

  const rows: [string, string][] = data
    ? [
        [t("dashboard.ipDetailAsn"), data.asn ?? "—"],
        [t("dashboard.ipDetailOrg"), data.organization ?? "—"],
        [t("dashboard.ipDetailIsp"), data.isp ?? "—"],
        [t("dashboard.ipDetailType"), t(TYPE_KEYS[data.networkType as keyof typeof TYPE_KEYS] ?? "dashboard.ipType.unknown")],
        [t("dashboard.ipDetailQuality"), t(QUALITY_KEYS[data.ipQuality as keyof typeof QUALITY_KEYS] ?? "dashboard.ipQuality.unknown")],
        [t("dashboard.ipDetailRisk"), data.riskScore == null ? "—" : String(data.riskScore)],
        [t("dashboard.ipDetailVpn"), flag(data.isVpn)],
        [t("dashboard.ipDetailProxy"), flag(data.isProxy)],
        [t("dashboard.ipDetailTor"), flag(data.isTor)],
        [t("dashboard.ipDetailAbuser"), flag(data.isAbuser)],
        [t("dashboard.ipDetailSource"), data.source + (data.riskSource ? " / " + data.riskSource : "")],
      ]
    : [];

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal node-share-modal"
        role="dialog"
        aria-modal="true"
        aria-label={t("dashboard.ipDetailTitle")}
        onClick={(e) => e.stopPropagation()}
      >
        <header className="modal-header">
          <h2>
            {t("dashboard.ipDetailTitle")} · {ip}
          </h2>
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
            <table className="conn-table ip-detail-table">
              <tbody>
                {rows.map(([k, v]) => (
                  <tr key={k}>
                    <td className="conn-th-node">{k}</td>
                    <td className="mono">{v}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          <p className="field-hint muted">{t("dashboard.ipDetailHint")}</p>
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

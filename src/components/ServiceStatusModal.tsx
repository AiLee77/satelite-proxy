import { useEffect, useState } from "react";
import { checkServiceStatus } from "../api";
import type { ServiceStatusBatch } from "../types";
import { useI18n } from "../i18n";
import { GlassButton } from "./GlassButton";

const KNOWN = ["google", "github", "youtube", "chatgpt", "telegram", "wikipedia", "cloudflare", "apple"];
const SERVICE_NAMES = {
  google: "services.name.google",
  github: "services.name.github",
  youtube: "services.name.youtube",
  chatgpt: "services.name.chatgpt",
  telegram: "services.name.telegram",
  wikipedia: "services.name.wikipedia",
  cloudflare: "services.name.cloudflare",
  apple: "services.name.apple",
} as const;

/** Reachability of well-known services, probed in one batch when the dialog
 *  opens (and on "retry"). No background polling. Goes through the running
 *  core, so the result reflects the user's rules and current exit. */
export function ServiceStatusModal({ onClose }: { onClose: () => void }) {
  const { t } = useI18n();
  const [batch, setBatch] = useState<ServiceStatusBatch | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [seq, setSeq] = useState(0);
  const [running, setRunning] = useState(false);

  useEffect(() => {
    let alive = true;
    setRunning(true);
    setError(null);
    checkServiceStatus([])
      .then((value) => {
        if (alive) setBatch(value);
      })
      .catch((e) => {
        if (alive) setError(String(e));
      })
      .finally(() => {
        if (alive) setRunning(false);
      });
    return () => {
      alive = false;
    };
  }, [seq]);

  function cell(r: { ok?: boolean | null; httpStatus?: number | null; error?: string | null }) {
    if (r.ok === true) return <span className="lat lat-good">{t("services.reachable")}</span>;
    if (r.ok === false)
      return (
        <span className="lat lat-none" title={r.error ?? undefined}>
          {t("services.http")} {r.httpStatus ?? ""}
        </span>
      );
    return (
      <span className="lat lat-timeout" title={r.error ?? undefined}>
        {t("services.unreachable")}
      </span>
    );
  }

  const rows = batch ? [...KNOWN.map((id) => batch.results.find((r) => r.id === id) ?? { id, ok: null, httpStatus: null, latencyMs: 0, error: null, viaProxy: batch.viaProxy }), ...batch.results.filter((r) => !KNOWN.includes(r.id))] : [];

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal node-share-modal"
        role="dialog"
        aria-modal="true"
        aria-label={t("services.title")}
        onClick={(e) => e.stopPropagation()}
      >
        <header className="modal-header">
          <h2>{t("services.title")}</h2>
          <button type="button" className="icon-btn" onClick={onClose} aria-label={t("common.close")}>
            ×
          </button>
        </header>
        <div className="modal-body">
          {error ? (
            <p className="confirm-text">{error}</p>
          ) : !batch ? (
            <p className="confirm-text" aria-busy="true">…</p>
          ) : (
            <>
              <p className="confirm-text">
                {batch.viaProxy ? t("services.viaCore") : t("services.direct")}
              </p>
              <div className="card table-wrap">
                <table className="conn-table">
                  <thead>
                    <tr>
                      <th>{t("services.service")}</th>
                      <th>{t("services.result")}</th>
                      <th className="conn-th-traffic">{t("services.latency")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {rows.map((r) => (
                      <tr key={r.id}>
                        <td>{KNOWN.includes(r.id) ? t(SERVICE_NAMES[r.id as keyof typeof SERVICE_NAMES]) : r.id}</td>
                        <td>{cell(r)}</td>
                        <td className="mono">{r.ok === null ? "—" : `${r.latencyMs} ms`}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
              <p className="field-hint muted">{t("services.hint")}</p>
            </>
          )}
        </div>
        <footer className="modal-footer">
          <GlassButton disabled={running} onClick={() => setSeq((n) => n + 1)}>
            {running ? t("services.checking") : t("services.retry")}
          </GlassButton>
          <GlassButton variant="primary" onClick={onClose}>
            {t("common.close")}
          </GlassButton>
        </footer>
      </div>
    </div>
  );
}

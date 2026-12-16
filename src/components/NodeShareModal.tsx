import { useEffect, useState } from "react";
import QRCode from "qrcode";
import { getNodeShareUri } from "../api";
import { useI18n } from "../i18n";
import { GlassButton } from "./GlassButton";

interface Props {
  nodeId: string;
  nodeName: string;
  onClose: () => void;
}

/**
 * Share one node as a portable link plus a QR code of it. Same structural
 * classes as the other dialogs (modal-backdrop / modal / GlassButton); the
 * QR image is drawn into a canvas sized for the dialog and adds no layout.
 */
export function NodeShareModal({ nodeId, nodeName, onClose }: Props) {
  const { t } = useI18n();
  const [uri, setUri] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    let alive = true;
    setError(null);
    getNodeShareUri(nodeId)
      .then((value) => {
        if (!alive) return;
        setUri(value);
      })
      .catch(() => {
        if (alive) setError(t("nodes.shareUnsupported"));
      });
    return () => {
      alive = false;
    };
  }, [nodeId, t]);

  useEffect(() => {
    if (!uri) return;
    let alive = true;
    const canvas = document.getElementById("node-share-qr") as HTMLCanvasElement | null;
    if (canvas) {
      // Canvas API form: errors arrive through the callback, not a promise.
      QRCode.toCanvas(canvas, uri, { margin: 1, width: 220, errorCorrectionLevel: "M" }, () => {
        if (!alive) return;
      });
    }
    return () => {
      alive = false;
    };
  }, [uri]);

  async function copy() {
    if (!uri) return;
    try {
      await navigator.clipboard.writeText(uri);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      // Clipboard unavailable: the link stays selectable as the fallback.
    }
  }

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal node-share-modal"
        role="dialog"
        aria-modal="true"
        aria-label={t("nodes.shareTitle")}
        onClick={(e) => e.stopPropagation()}
      >
        <header className="modal-header">
          <h2>
            {t("nodes.shareTitle")} · {nodeName}
          </h2>
          <button
            type="button"
            className="icon-btn"
            onClick={onClose}
            aria-label={t("common.close")}
          >
            ×
          </button>
        </header>
        <div className="modal-body">
          {error ? (
            <p className="confirm-text">{error}</p>
          ) : uri ? (
            <>
              <p className="confirm-text">{t("nodes.shareHint")}</p>
              <div className="node-share-qr">
                <canvas id="node-share-qr" width={220} height={220} />
              </div>
              <pre className="error-modal-text node-share-uri">{uri}</pre>
            </>
          ) : (
            <p className="confirm-text" aria-busy="true">
              …
            </p>
          )}
        </div>
        <footer className="modal-footer">
          {uri && (
            <GlassButton onClick={() => void copy()}>
              {copied ? t("nodes.shareCopied") : t("common.copy")}
            </GlassButton>
          )}
          <GlassButton variant="primary" onClick={onClose}>
            {t("common.close")}
          </GlassButton>
        </footer>
      </div>
    </div>
  );
}

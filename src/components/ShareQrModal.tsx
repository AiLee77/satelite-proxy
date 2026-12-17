import { useEffect, useRef, useState } from "react";
import QRCode from "qrcode";
import { useI18n } from "../i18n";
import { GlassButton } from "./GlassButton";

interface Props {
  /** Dialog title (both languages have it). */
  title: string;
  /** What is shared, shown after the title (node name / profile name). */
  heading: string;
  /** Resolves the text to encode; rejects when this item has no link form. */
  loadText: () => Promise<string>;
  /** Message when loadText rejects. */
  unsupportedText: string;
  /** Line above the QR image; defaults to the node-sharing warning. */
  hint?: string;
  onClose: () => void;
}

/**
 * A link plus a QR code of it, in the same structural classes as the other
 * dialogs (modal-backdrop / modal / GlassButton); the QR image is drawn into
 * a canvas sized for the dialog and adds no layout.
 */
export function ShareQrModal({ title, heading, loadText, unsupportedText, hint, onClose }: Props) {
  const { t } = useI18n();
  const [text, setText] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [tooLong, setTooLong] = useState(false);
  const [copied, setCopied] = useState(false);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    let alive = true;
    setError(null);
    loadText()
      .then((value) => {
        if (alive) setText(value);
      })
      .catch(() => {
        if (alive) setError(unsupportedText);
      });
    return () => {
      alive = false;
    };
    // loadText closes over the caller's props of this open only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!text || !canvasRef.current) return;
    let alive = true;
    // Canvas API form: errors arrive through the callback, not a promise.
    QRCode.toCanvas(
      canvasRef.current,
      text,
      { margin: 1, width: 220, errorCorrectionLevel: "M" },
      (err) => {
        if (alive && err) setTooLong(true);
      },
    );
    return () => {
      alive = false;
    };
  }, [text]);

  async function copy() {
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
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
        aria-label={title}
        onClick={(e) => e.stopPropagation()}
      >
        <header className="modal-header">
          <h2>
            {title} · {heading}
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
          ) : text ? (
            <>
              <p className="confirm-text">{hint ?? t("nodes.shareHint")}</p>
              <div className="node-share-qr">
                {tooLong ? <p className="confirm-text">{t("config.qrTooLong")}</p> : <canvas ref={canvasRef} width={220} height={220} />}
              </div>
              <pre className="error-modal-text node-share-uri">{text}</pre>
            </>
          ) : (
            <p className="confirm-text" aria-busy="true">
              …
            </p>
          )}
        </div>
        <footer className="modal-footer">
          {text && (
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

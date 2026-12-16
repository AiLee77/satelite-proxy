import { useEffect } from "react";
import { useI18n } from "../i18n";
import { GlassButton } from "./GlassButton";

interface Props {
  title: string;
  /** Plain-text explanation (no markup). */
  message: string;
  confirmLabel: string;
  cancelLabel?: string;
  /** Styling only: the destructive confirm uses the existing danger tone. */
  danger?: boolean;
  onConfirm: () => void;
  onClose: () => void;
}

/**
 * Confirmation dialog for actions that are hard to undo (deleting nodes,
 * restoring hidden nodes). Built from the same structural classes and
 * controls as ErrorModal (modal-backdrop / modal / GlassButton), so it looks
 * native to the original UI; it adds no styles of its own. Escape and the
 * veil close without acting.
 */
export function ConfirmModal({
  title,
  message,
  confirmLabel,
  cancelLabel,
  danger,
  onConfirm,
  onClose,
}: Props) {
  const { t } = useI18n();

  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if (e.key === "Escape") onClose();
    }
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onClose]);

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal"
        role="alertdialog"
        aria-modal="true"
        aria-label={title}
        onClick={(e) => e.stopPropagation()}
      >
        <header className="modal-header">
          <h2>{title}</h2>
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
          <p className="confirm-text">{message}</p>
        </div>
        <footer className="modal-footer">
          <GlassButton onClick={onClose}>{cancelLabel ?? t("common.cancel")}</GlassButton>
          <GlassButton
            variant={danger ? "danger" : "primary"}
            onClick={() => {
              onConfirm();
            }}
          >
            {confirmLabel}
          </GlassButton>
        </footer>
      </div>
    </div>
  );
}

import { useEffect, useState } from "react";
import { listDeletedNodes, restoreDeletedNodes } from "../api";
import type { ProxyNode } from "../types";
import { useI18n } from "../i18n";
import { GlassButton } from "./GlassButton";

interface Props {
  onClose: () => void;
  onRestored: () => void;
}

/**
 * Lists subscription nodes hidden by "Delete node" and lets the user bring
 * selected ones back. Restored nodes are no longer skipped when the
 * subscription refreshes. Uses the original dialog chrome and controls.
 */
export function RestoreDeletedNodesModal({ onClose, onRestored }: Props) {
  const { t } = useI18n();
  const [nodes, setNodes] = useState<ProxyNode[] | null>(null);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    listDeletedNodes()
      .then((list) => {
        if (alive) setNodes(list);
      })
      .catch(() => {
        if (alive) setNodes([]);
      });
    return () => {
      alive = false;
    };
  }, []);

  function toggle(id: string) {
    setPicked((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  async function restore() {
    if (picked.size === 0) return;
    setBusy(true);
    setError(null);
    try {
      await restoreDeletedNodes([...picked]);
      onRestored();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  }

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal"
        role="dialog"
        aria-modal="true"
        aria-label={t("nodes.restoreDeletedTitle")}
        onClick={(e) => e.stopPropagation()}
      >
        <header className="modal-header">
          <h2>{t("nodes.restoreDeletedTitle")}</h2>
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
          {nodes == null ? (
            <p className="confirm-text" aria-busy="true">
              …
            </p>
          ) : nodes.length === 0 ? (
            <p className="confirm-text">{t("nodes.restoreDeletedEmpty")}</p>
          ) : (
            <>
              <p className="confirm-text">{t("nodes.restoreDeletedPick")}</p>
              <div className="restore-deleted-list">
                {nodes.map((n) => (
                  <label key={n.id} className="restore-deleted-row">
                    <input
                      type="checkbox"
                      checked={picked.has(n.id)}
                      onChange={() => toggle(n.id)}
                    />
                    <span className="node-proto-feat">{n.protocol}</span>
                    <span className="restore-deleted-name">{n.name}</span>
                  </label>
                ))}
              </div>
            </>
          )}
        </div>
        <footer className="modal-footer">
          {error && <span className="restore-deleted-error">{error}</span>}
          <GlassButton onClick={onClose}>{t("common.cancel")}</GlassButton>
          <GlassButton
            variant="primary"
            disabled={busy || picked.size === 0}
            onClick={() => void restore()}
          >
            {t("common.confirm")}
          </GlassButton>
        </footer>
      </div>
    </div>
  );
}

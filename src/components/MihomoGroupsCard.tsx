import { useEffect, useState } from "react";
import { fetchMihomoGroupsIni, getMihomoGroups, saveMihomoGroups } from "../api";
import type { MihomoGroupsView, ResolvedMihomoGroup } from "../types";
import { useI18n } from "../i18n";
import { GlassButton } from "./GlassButton";
import { GlassSwitchControl } from "./GlassSwitchControl";

/**
 * 内核设置 → 自定义策略组 (bottom card): switch + INI editor + what the
 * groups resolve to. Only `custom_proxy_group` lines of the INI are used;
 * the app's own groups and all routing rules stay untouched. Nothing runs
 * in the background: groups are re-resolved when the view loads or is saved.
 */
export function MihomoGroupsCard({ disabled }: { disabled?: boolean }) {
  const { t } = useI18n();
  const [view, setView] = useState<MihomoGroupsView | null>(null);
  const [ini, setIni] = useState("");
  const [enabled, setEnabled] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [dirty, setDirty] = useState(false);
  const [fetchUrl, setFetchUrl] = useState("");

  useEffect(() => {
    let alive = true;
    getMihomoGroups()
      .then((value) => {
        if (!alive) return;
        setView(value);
        setIni(value.ini);
        setEnabled(value.enabled);
        setDirty(false);
      })
      .catch((e) => {
        if (alive) setError(String(e));
      });
    return () => {
      alive = false;
    };
  }, []);

  async function save() {
    setBusy(true);
    setError(null);
    try {
      const next = await saveMihomoGroups(enabled, ini);
      setView(next);
      setDirty(false);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function fetchIni() {
    if (!fetchUrl.trim()) return;
    setBusy(true);
    setError(null);
    try {
      // Fills the editor only; nothing is saved until "save".
      setIni(await fetchMihomoGroupsIni(fetchUrl.trim()));
      setDirty(true);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  const KIND_LABEL: Record<string, string> = {
    select: t("mihomoGroups.kindSelect"),
    "url-test": t("mihomoGroups.kindUrlTest"),
    fallback: t("mihomoGroups.kindFallback"),
    "load-balance": t("mihomoGroups.kindLoadBalance"),
  };

  function count(g: ResolvedMihomoGroup) {
    return t("mihomoGroups.memberCount", { n: g.proxies.length });
  }

  return (
    <details className="card sidecar-card core-groups">
      <summary className="sys-proxy-title">
        {t("mihomoGroups.title")} · {t(enabled ? "chain.on" : "chain.off")} · {t("mihomoGroups.summary", { n: view?.groups.length ?? 0 })}
        {dirty && " *"}
        {(error || view?.error) && " ⚠"}
      </summary>
      <div className="via-proxy-row">
        <div>
          <div className="sys-proxy-desc">{t("mihomoGroups.desc")}</div>
        </div>
        <GlassSwitchControl
          checked={enabled}
          title={t("mihomoGroups.enable")}
          disabled={disabled || busy || !view}
          onChange={(v) => {
            setEnabled(v);
            setDirty(true);
          }}
        />
      </div>
      <div className="sidecar-body">
        <label className="field">
          <span>{t("mihomoGroups.iniLabel")}</span>
          <textarea
            className="payload-textarea"
            spellCheck={false}
            rows={6}
            value={ini}
            disabled={disabled || busy || !view}
            onChange={(e) => {
              setIni(e.target.value);
              setDirty(true);
            }}
            placeholder={'[custom]\ncustom_proxy_group = Name`select`[]DIRECT`[]proxy`香港|HK'}
          />
        </label>
        <div className="multicore-row">
          <input
            className="search"
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
            placeholder="https://…"
            value={fetchUrl}
            disabled={disabled || busy}
            onChange={(e) => setFetchUrl(e.target.value)}
          />
          <GlassButton disabled={disabled || busy || !fetchUrl.trim()} onClick={() => void fetchIni()}>
            {t("mihomoGroups.fetch")}
          </GlassButton>
          <GlassButton
            variant="primary"
            disabled={disabled || busy || !view || !dirty}
            onClick={() => void save()}
          >
            {t("common.save")}
          </GlassButton>
        </div>
        {error && <span className="field-hint-warn" role="alert">{error}</span>}
        {view && view.error && <span className="field-hint-warn">{view.error}</span>}
        {view && !view.error && view.groups.length > 0 && (
          <div className="mihomo-groups-list">
            {view.groups.map((g) => (
              <div className="multicore-row" key={g.name}>
                <code>{g.name}</code>
                <span className="muted">
                  {KIND_LABEL[g.kind] ?? g.kind} · {count(g)}
                  {g.emptyPatterns.length > 0 ? ` · ${t("mihomoGroups.emptyPatterns", { n: g.emptyPatterns.length })}` : ""}
                </span>
              </div>
            ))}
          </div>
        )}
        <div className="field-hint muted">{t("mihomoGroups.hint")}</div>
      </div>
    </details>
  );
}

import { createContext, useContext } from "react";
import { useI18n } from "../i18n";

export const ChainRefs = createContext<Record<string, string[]>>({});

export function ChainRefBadge({ count, nodeId }: { count?: number; nodeId?: string }) {
  const { t } = useI18n();
  const refs = useContext(ChainRefs);
  const n = count ?? (nodeId && refs[nodeId]?.length);
  return n ? <span className="chain-ref chain-row-meta chain-card-usage" title={t("chain.usedByChains", { n })}>{t("chain.refs", { n })}</span> : null;
}

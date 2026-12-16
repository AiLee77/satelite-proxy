import type { ProxyChain, ProxyNode } from "./types";

/** A chain picked as the current "node" is stored as `chain:<chain id>`. */
export const CHAIN_PREFIX = "chain:";

export function isChainId(id: string | null | undefined): id is string {
  return typeof id === "string" && id.startsWith(CHAIN_PREFIX);
}

export function chainIdOf(id: string): string {
  return id.slice(CHAIN_PREFIX.length);
}

/**
 * Chains as virtual rows of the node list (only where they can actually be
 * used: sing-box main core on a generated config). Same row/card chrome as
 * real nodes; no favorites, no latency test, no drag sort, no node ⋮ menu.
 */
export function chainVirtualNodes(chains: ProxyChain[]): ProxyNode[] {
  return chains.filter(c => c.enabled !== false).map((c) => ({
    id: CHAIN_PREFIX + c.id,
    name: c.name,
    protocol: "chain",
    server: "",
    port: 0,
    subscription_id: undefined,
    subscription_name: undefined,
    tls: undefined,
    transport: undefined,
  })) as unknown as ProxyNode[];
}

import type { ChainHop, NodePool, ProxyChain, ProxyNode, ProxyStatus } from "./types";

export function exitScope(status: ProxyStatus | null) {
  return JSON.stringify([status?.mix_mode, [...(status?.enabled_subscription_ids ?? [])].sort()]);
}

/** Traffic counters change on every snapshot. Only routing changes invalidate an exit probe. */
export function exitKey(status: ProxyStatus | null) {
  return JSON.stringify([status?.running, status?.current_node_id, exitScope(status), status?.core_started_at,
    status?.runtime_source, status?.runtime_profile_id, status?.core_type, status?.outbound_mode,
    status?.mixed_port, !!status?.config_pending, !!status?.config_apply_failed]);
}

/** Whole-chain reading from the dashboard, chain page or diagnostics. */
export interface ChainSample {
  /** Chain definition + member sets the reading belongs to. */
  defKey: string;
  /** The concrete path (live members) it was measured on. */
  pathKey: string;
  exit: { ip: string; countryCode?: string | null } | null;
  ms: number | null;
  /** `ProxyStatus.core_started_at` of the core the reading came from. */
  session: number | null;
  at: number;
}

/** Client-side mirror of a keyword pool's include/exclude name filter —
 *  display-only; the backend re-evaluates at build time. */
export function poolKeywordMatch(name: string, include: string[], exclude: string[]): boolean {
  const n = name.toLowerCase();
  if (include.length && !include.some((k) => n.includes(k.toLowerCase()))) return false;
  return !exclude.some((k) => n.includes(k.toLowerCase()));
}

/** Member ids of a manual pool, sorted — identifies the set of paths a
 *  non-live chain can take. */
export function poolMemberIds(pool: Pick<NodePool, "mode">, nodes: readonly ProxyNode[]): string[] {
  const { mode } = pool;
  let ids: string[];
  if (mode.mode === "subscription") ids = nodes.filter(n => n.subscription_id === mode.subscription_id).map(n => n.id);
  else if (mode.mode === "explicit") {
    const wanted = new Set(mode.node_ids);
    ids = nodes.filter(n => wanted.has(n.id)).map(n => n.id);
  } else ids = nodes.filter(n => poolKeywordMatch(n.name, mode.include, mode.exclude)).map(n => n.id);
  return ids.sort();
}

/** Identity of a chain for exit samples.
 *  - `defKey`: the hops plus every pool's member set. Any edit, refresh or
 *    membership change yields a new key, so the old IP is dropped at once.
 *  - `pathKey`: the concrete path — fixed nodes, plus the member each pool
 *    actually uses right now (`members` = `[pool, node]` pairs of the live
 *    selection; a pool without a live member falls back to its member set,
 *    which is exact for manual pools). A failover changes it, so a reading
 *    never follows a member it was not measured on. */
export function chainSampleKeys(
  chain: Pick<ProxyChain, "id" | "hops">,
  members: readonly (readonly [string, string])[],
  nodes: readonly ProxyNode[],
  pools: readonly Pick<NodePool, "id" | "mode">[],
): { defKey: string; pathKey: string } {
  const set = (poolId: string) => {
    const pool = pools.find(p => p.id === poolId);
    return pool ? poolMemberIds(pool, nodes).join(",") : "";
  };
  const path = (hop: ChainHop) => hop.kind === "node"
    ? `n:${hop.node_id}`
    : `m:${members.find(([pool]) => pool === hop.pool_id)?.[1] ?? set(hop.pool_id)}`;
  const hops = chain.hops.map(hop => hop.kind === "node" ? `n:${hop.node_id}` : `p:${hop.pool_id}:${set(hop.pool_id)}`);
  return { defKey: hops.join("|"), pathKey: chain.hops.map(path).join("|") };
}

/** Last reading per chain id. One entry per chain: a chain has at most one
 *  meaningful "last measured" value, and the keys decide whether it still
 *  applies. Module-level — pages remount on navigation. */
const samples = new Map<string, ChainSample>();
const readers = new Set<() => void>();

/** Store (`value`) or drop (`null`) the home page's reading of `chainId`. */
export function rememberChainSample(chainId: string, value: Omit<ChainSample, "at"> | null) {
  const before = JSON.stringify(samples.get(chainId) ?? null);
  if (value) samples.set(chainId, { ...value, at: Date.now() });
  else samples.delete(chainId);
  if (before !== JSON.stringify(samples.get(chainId) ?? null)) for (const notify of readers) notify();
}

/** The last reading of a chain, if it was taken on this definition, with these
 *  members, while this core session was running. Manual pools pick a member
 *  again on every regeneration, so a reading of an earlier core is never
 *  reused. `pathKey` narrows it to one concrete path. */
export function readChainSample(
  chainId: string,
  defKey: string,
  session: number | null,
  pathKey?: string,
): ChainSample | null {
  const sample = samples.get(chainId);
  if (!sample || sample.defKey !== defKey || sample.session !== session) return null;
  if (pathKey !== undefined && sample.pathKey !== pathKey) return null;
  return sample;
}

export function onChainSample(reader: () => void): () => void {
  readers.add(reader);
  return () => { readers.delete(reader); };
}

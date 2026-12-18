import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ReactFlow,
  ReactFlowProvider,
  Background,
  Controls,
  Handle,
  MarkerType,
  Position,
  useEdgesState,
  useNodesInitialized,
  useNodesState,
  useReactFlow,
  addEdge,
  type Connection,
  type Edge,
  type Node as FlowNode,
  type NodeProps,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import {
  createChain,
  createPool, chainSelectionStatus, optimizeChain, nodeChainRefs,
  deleteChain,
  deletePool,
  useProxyChain,
  setChainEnabled,
  exportChainYaml,
  checkExitIp,
  measureChainLatency,
  onChainFailover,
  getProxyStatus, onProxySnapshot, peekProxyStatus,
  listSubscriptionNodes,
  diagnoseChain,
  listAllNodes,
  listChainUsage,
  listChains,
  listPools,
  listSubscriptions,
  updateChain,
  updatePool,
} from "../api";
import { useVisibleInterval } from "../hooks/useVisibleInterval";
import type { ChainSelectionStatus, ChainStall, PoolSelection } from "../types";
import { GlassButton } from "../components/GlassButton";
import { GlassSeg } from "../components/GlassSeg";
import { ConfirmModal } from "../components/ConfirmModal";
import { SolidSelect } from "../components/SolidSelect";
import { ErrorModal } from "../components/ErrorModal";
import { ChainRefs, ChainRefBadge } from "../components/ChainRefBadge";
import { useI18n } from "../i18n";
import { chainSampleKeys, exitKey, onChainSample, poolKeywordMatch, readChainSample, rememberChainSample } from "../chainLive";
import { latencyClass } from "../latencyTone";
import type {
  ChainDiagnosis,
  ChainHop,
  NodePool,
  PoolMode,
  ProxyChain,
  ProxyNode,
  SubscriptionView,
} from "../types";

/** Display label for one hop, resolved against the current node/pool lists
 *  (plain name — pool-ness is conveyed by the caller's glyph). */
function hopLabel(
  hop: ChainHop,
  nodeById: Map<string, ProxyNode>,
  poolById: Map<string, NodePool>,
): { text: string; stale: boolean } {
  if (hop.kind === "node") {
    const n = nodeById.get(hop.node_id);
    return n ? { text: n.name, stale: false } : { text: "—", stale: true };
  }
  const p = poolById.get(hop.pool_id);
  return p ? { text: p.name, stale: false } : { text: "—", stale: true };
}

/** Geodesic exit label: the public IP as the home page measured it
 *  through the chain, plus the IP's country code — "178.x.x.x · US". Empty
 *  when nothing was measured. */
const stripProtocol = /\s*(?:[|·｜-]\s*|[\[(（])(?:anytls|vless|vmess|trojan|ss|shadowsocks|hysteria2?|hy2|tuic|socks5?|http|wireguard)[\])）]?\s*$/i;

/** One line under a chain's name, as segments so each can be styled:
 *  `main` (exit IP, or the exit hop's name until an IP was measured) ·
 *  `region` (country code) · `msText` (whole-chain latency) · `state`
 *  (small, faded: "当前出口" while in use, "上次实测" or "未测" otherwise,
 *  or why the chain is stalled). `text` is the plain concatenation. */
type ExitLine = {
  main: string; mainIsIp: boolean; region: string | null;
  ms: number | null; msText: string | null;
  state: string | null; stalled: boolean; text: string; full: string;
};
type TFn = ReturnType<typeof useI18n>["t"];

/** Why the chain in use has no usable candidate and when it retries, e.g.
 *  "候选 3 条全部检测失败 · 约 12 分钟后重试". */
function stallText(stall: ChainStall, t: TFn): string {
  const minutes = stall.retry_at
    ? Math.max(1, Math.ceil((stall.retry_at - Date.now() / 1000) / 60))
    : null;
  const retry = minutes == null ? t("chain.stallRetryUnknown") : t("chain.stallRetryIn", { m: minutes });
  const cause = stall.cause === "failed"
    ? t("chain.stallFailed", { n: stall.total })
    : t("chain.stallCooling", { cooling: stall.cooling, total: stall.total });
  return `${cause} · ${retry}`;
}

/** Grey line under every chain's name: the chain's final exit as the
 *  internet sees it — "IP · country code · whole-chain latency", e.g.
 *  "178.x.x.x · US · 157 ms". The chain in use shows its live reading; a
 *  chain not in use shows the last one, marked as such, or "未测". No IP
 *  (yet) falls back to the exit hop's name; the latency slot falls back to
 *  the engine's own reading. `session` is the running core's start time: a
 *  reading of an earlier core is never reused. A stalled chain (no usable
 *  candidate) says so and when it retries in place of the state word. */
function chainExitLine(
  chain: ProxyChain,
  nodes: ProxyNode[],
  pools: NodePool[],
  nodeById: Map<string, ProxyNode>,
  live: ChainSelectionStatus | null,
  inUse: boolean,
  optimizing: boolean,
  session: number | null,
  t: TFn,
): ExitLine {
  const keys = chainSampleKeys(chain, live?.members ?? [], nodes, pools);
  const last = readChainSample(chain.id, keys.defKey, session, inUse ? keys.pathKey : undefined);
  const hopName = (hop: ChainHop) => hop.kind === "node"
    ? nodeById.get(hop.node_id)?.name.replace(stripProtocol, "") ?? "—"
    : pools.find(p => p.id === hop.pool_id)?.name ?? "—";
  const lastHop = chain.hops[chain.hops.length - 1];
  const liveExit = lastHop.kind === "pool" ? live?.members.find(([pool]) => pool === lastHop.pool_id)?.[1] : undefined;
  const liveName = liveExit ? nodeById.get(liveExit)?.name.replace(stripProtocol, "") ?? "" : "";
  const exitName = liveName || hopName(lastHop);
  const ip = last?.exit?.ip;
  const ms = last?.ms ?? live?.ms ?? null;
  const measuring = Boolean(live?.busy) || optimizing;
  const msText = measuring ? t("chain.optimizing") : ms == null ? null : `${ms} ms`;
  const region = ip ? last?.exit?.countryCode || null : null;
  const stall = inUse ? live?.stall ?? null : null;
  let main = ip || exitName;
  let state: string | null;
  if (stall) {
    state = stallText(stall, t);
  } else if (inUse) {
    state = !ip && ms == null && !measuring ? t("chain.untested") : t("chain.liveExit");
  } else {
    state = last ? t("chain.lastMeasured") : t("chain.untested");
    if (!last) main = "";
  }
  const text = [main, region, msText, state].filter(Boolean).join(" · ");
  const path = chain.hops.map(hopName).join(" → ");
  return {
    main, mainIsIp: Boolean(ip), region, ms, msText, state,
    stalled: Boolean(stall),
    text,
    full: ip ? `${text} · ${path}` : text,
  };
}

/** Whitespace-separated keyword list → trimmed non-empty tokens. */
function parseKeywords(raw: string): string[] {
  return raw
    .split(/\s+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

/** Vector glyph marking node pools (layers/stack = a reusable collection).
 *  Replaces the 📦 emoji: emoji fonts vary per platform and can't be themed;
 *  this renders identically everywhere and follows color via currentColor. */
function PoolGlyph({ size = 12 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M8 1.8 14 5 8 8.2 2 5Z" />
      <path d="m2 8.2 6 3.2 6-3.2" />
      <path d="m2 11.4 6 3.2 6-3.2" />
    </svg>
  );
}

const MAX_POOL_DOTS = 12;

/** Rich card payload for a flow node (network-console style): single nodes are
 *  compact entity cards (protocol + last-known latency), pools are bigger
 *  aggregate cards (member dot grid + count). Computed once when the hop is
 *  placed on the canvas; order badges are merged in live by the editor. */
function hopCardData(
  hop: ChainHop,
  nodeById: Map<string, ProxyNode>,
  poolById: Map<string, NodePool>,
): Record<string, unknown> {
  if (hop.kind === "node") {
    const n = nodeById.get(hop.node_id);
    return n
      ? {
          kind: "node",
          label: n.name,
          stale: false,
          protocol: n.protocol,
          latencyMs: n.latency_ms ?? null,
        }
      : { kind: "node", label: "—", stale: true };
  }
  const p = poolById.get(hop.pool_id);
  if (!p) return { kind: "pool", label: "—", stale: true };
  if (p.mode.mode === "explicit") {
    const ids = p.mode.node_ids;
    return {
      kind: "pool",
      label: p.name,
      stale: false,
      poolMode: "explicit" as const,
      memberCount: ids.length,
      dots: ids.slice(0, MAX_POOL_DOTS).map((id) => nodeById.has(id)),
      overflow: Math.max(0, ids.length - MAX_POOL_DOTS),
    };
  }
  if (p.mode.mode === "subscription") {
    const { subscription_id } = p.mode;
    const matched = Array.from(nodeById.values()).filter((node) => node.subscription_id === subscription_id);
    return {
      kind: "pool", label: p.name, stale: false, poolMode: "subscription" as const,
      memberCount: matched.length,
      dots: matched.slice(0, MAX_POOL_DOTS).map(() => true),
      overflow: Math.max(0, matched.length - MAX_POOL_DOTS),
    };
  }
  const { include, exclude } = p.mode;
  const matched = Array.from(nodeById.values()).filter((n) =>
    poolKeywordMatch(n.name, include, exclude),
  );
  return {
    kind: "pool",
    label: p.name,
    stale: false,
    poolMode: "keyword" as const,
    memberCount: matched.length,
    dots: matched.slice(0, MAX_POOL_DOTS).map(() => true),
    overflow: Math.max(0, matched.length - MAX_POOL_DOTS),
    include,
    exclude,
  };
}

/** Custom flow nodes, network-console style. Single nodes are compact entity
 *  cards (name · protocol · last-known latency); pools are one-size-bigger
 *  aggregate cards (member dot grid, count, mode subtitle). The 1px topline
 *  marks the chain role (green = entry/client side, blue = exit/internet
 *  side). Handles stay hidden until hover/connection drag (see App.css).
 *  `data.index`/`data.total` carry the live graph-derived order (null while
 *  the graph isn't a valid single path). */
function HopNode({ data }: NodeProps) {
  const { t } = useI18n();
  const label = data.label as string;
  const stale = data.stale as boolean;
  const index = (data.index as number | null | undefined) ?? null;
  const total = (data.total as number | null | undefined) ?? null;
  const kind = (data.kind as "node" | "pool" | undefined) ?? "node";
  const role =
    index == null || total == null || total < 2
      ? null
      : index === 1
        ? "entry"
        : index === total
          ? "exit"
          : null;

  let sub: React.ReactNode;
  if (stale) {
    sub = <span className="chain-hop-sub">{t("rules.nodeStale")}</span>;
  } else if (kind === "pool") {
    const poolMode = data.poolMode as "explicit" | "keyword" | "subscription" | undefined;
    const memberCount = (data.memberCount as number | undefined) ?? 0;
    const include = (data.include as string[] | undefined) ?? [];
    const exclude = (data.exclude as string[] | undefined) ?? [];
    const kws = [...include.map((k) => `+${k}`), ...exclude.map((k) => `−${k}`)].join(" ");
    const modeText =
      poolMode === "keyword"
        ? kws || t("chain.poolKeywordAll")
        : poolMode === "subscription"
          ? t("chain.poolModeSubscription")
          : t("chain.poolModeExplicit");
    sub = (
      <span className="chain-hop-sub">
        {modeText} · {memberCount} {t("chain.poolMembersSuffix")}
      </span>
    );
  } else {
    const protocol = data.protocol as string | undefined;
    const latencyMs = data.latencyMs as number | null | undefined;
    sub = (
      <span className="chain-hop-sub">
        {protocol ? protocol.toUpperCase() : ""}
        {latencyMs != null && latencyMs > 0 && (
          <span className="chain-hop-latency">{latencyMs} ms</span>
        )}
      </span>
    );
  }

  const dots = (data.dots as boolean[] | undefined) ?? [];
  const overflow = (data.overflow as number | undefined) ?? 0;

  return (
    <div
      className={`chain-hop-node ${kind === "pool" ? "pool-card" : "node-card"}${
        stale ? " stale" : ""
      }${role ? ` ${role}` : ""}`}
    >
      <Handle type="target" position={Position.Left} isConnectableStart={false} />
      <div className="chain-hop-head">
        {kind === "pool" && (
          <span className="chain-hop-glyph" aria-hidden="true">
            <PoolGlyph />
          </span>
        )}
        <span className="chain-hop-name" title={label}>
          {label}
        </span>
        {index != null && (
          <span
            className="chain-hop-badge"
            title={
              role === "entry"
                ? t("chain.entryHop")
                : role === "exit"
                  ? t("chain.exitHop")
                  : undefined
            }
          >
            {index}
          </span>
        )}
      </div>
      {kind === "pool" && !stale && dots.length > 0 && (
        <div className="chain-hop-members" aria-hidden="true">
          {dots.map((ok, i) => (
            <span key={i} className={`chain-hop-dot${ok ? "" : " miss"}`} />
          ))}
          {overflow > 0 && <span className="chain-hop-overflow">+{overflow}</span>}
        </div>
      )}
      {sub}
      <Handle type="source" position={Position.Right} isConnectableEnd={false} />
    </div>
  );
}

const nodeTypes = { hop: HopNode };

/** Walk the graph from whichever node has no incoming edge and return hops
 *  in order. Returns `null` if the graph isn't a single simple path (a
 *  branch, a cycle, an isolated node, or more than one component) — chains
 *  only support straight-line hops. */
function hopsFromGraph(
  flowNodes: FlowNode[],
  edges: Edge[],
): { id: string; hop: ChainHop }[] | null {
  if (flowNodes.length === 0) return [];
  const outgoing = new Map<string, string[]>();
  const incoming = new Map<string, number>();
  for (const n of flowNodes) {
    outgoing.set(n.id, []);
    incoming.set(n.id, 0);
  }
  for (const e of edges) {
    if (!outgoing.has(e.source) || !incoming.has(e.target)) continue;
    outgoing.get(e.source)!.push(e.target);
    incoming.set(e.target, (incoming.get(e.target) ?? 0) + 1);
  }
  // Every node must have out-degree <= 1 and in-degree <= 1 for a simple path.
  for (const n of flowNodes) {
    if ((outgoing.get(n.id)?.length ?? 0) > 1) return null;
    if ((incoming.get(n.id) ?? 0) > 1) return null;
  }
  const starts = flowNodes.filter((n) => (incoming.get(n.id) ?? 0) === 0);
  if (starts.length !== 1) return null; // no unique entry, or a cycle with no start
  const order: FlowNode[] = [];
  let cur: FlowNode | undefined = starts[0];
  const seen = new Set<string>();
  while (cur) {
    if (seen.has(cur.id)) return null; // cycle
    seen.add(cur.id);
    order.push(cur);
    const nextId: string | undefined = outgoing.get(cur.id)?.[0];
    cur = nextId ? flowNodes.find((n) => n.id === nextId) : undefined;
  }
  if (order.length !== flowNodes.length) return null; // disconnected node(s)
  return order.map((n) => ({
    id: n.id,
    hop: n.data.hop as ChainHop,
  }));
}

function hopFlowId(hop: ChainHop): string {
  return hop.kind === "node" ? `node:${hop.node_id}` : `pool:${hop.pool_id}`;
}

/** Lay hops out left-to-right at a fixed spacing (used both for loading an
 *  existing chain and for a freshly-dropped candidate). Spacing covers the
 *  widest card (pool, 240px) plus connection breathing room. */
function layoutHops(
  hops: ChainHop[],
  nodeById: Map<string, ProxyNode>,
  poolById: Map<string, NodePool>,
): FlowNode[] {
  return hops.map((hop, i) => ({
    id: hopFlowId(hop),
    type: "hop",
    position: { x: 40 + i * 320, y: 60 },
    data: { ...hopCardData(hop, nodeById, poolById), hop },
  }));
}

/** Edge between two hops: bezier curve + animated dashes + closed arrow at
 *  the target — direction (client → internet) reads at a glance. Arrow color
 *  is themed via CSS (`.react-flow__arrowhead` override), since marker colors
 *  are baked as inline styles by xyflow. */
function hopEdge(sourceId: string, targetId: string): Edge {
  return {
    id: `${sourceId}->${targetId}`,
    source: sourceId,
    target: targetId,
    type: "default",
    animated: true,
    markerEnd: { type: MarkerType.ArrowClosed, strokeWidth: 2 },
  };
}

function edgesFromHops(hops: ChainHop[]): Edge[] {
  const out: Edge[] = [];
  for (let i = 0; i < hops.length - 1; i++) {
    out.push(hopEdge(hopFlowId(hops[i]), hopFlowId(hops[i + 1])));
  }
  return out;
}

/** One entry in a RowMenu dropdown. */
type RowMenuItem = {
  key: string;
  label: string;
  danger?: boolean;
  onClick: () => void;
};

/** Compact "⋮" overflow menu for pool rows and chain cards — the same idiom
    as the subscription card menu: opaque popover (never glass), capture-phase
    outside click via [data-chain-menu], Escape to close. The open id is owned
    by ChainPage (one menuId for every ⋮ on the page), so opening one menu
    closes the previous — per-instance state used to leave both open. Rows in
    the lower half of a list pass flipUp so the popup opens toward the
    roomier side. */
function RowMenu({
  id,
  openId,
  setOpenId,
  items,
  flipUp = false,
}: {
  id: string;
  openId: string | null;
  setOpenId: (id: string | null) => void;
  items: RowMenuItem[];
  flipUp?: boolean;
}) {
  const { t } = useI18n();
  const open = openId === id;

  return (
    <div className="rule-menu chain-menu" data-chain-menu>
      <button
        type="button"
        className="rule-menu-trigger"
        aria-label={t("common.actions")}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpenId(open ? null : id)}
      >
        ⋮
      </button>
      {open && (
        <div className={`rule-menu-pop chain-menu-pop${flipUp ? " up" : ""}`} role="menu">
          {items.map((it) => (
            <button
              key={it.key}
              type="button"
              role="menuitem"
              className={`rule-menu-item${it.danger ? " danger" : ""}`}
              onClick={() => {
                setOpenId(null);
                it.onClick();
              }}
            >
              {it.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

function PoolRow({
  summary, optimize, source, role, detail,
  pool,
  nodes,
  usedByChains,
  flipUp,
  openMenuId,
  setOpenMenuId,
  onEdit,
  onDelete,
}: {
  source?: string;
  /** "第 1 跳前置" style role of this pool in the chain currently in use. */
  role?: string;
  /** Member · whole-chain latency; switch reason and exclusions live in the tooltip. */
  summary?: string;
  /** Hover-only detail: source/keywords, recent switch reason, exclusions. */
  detail?: string;
  optimize?: () => void;
  pool: NodePool;
  nodes: ProxyNode[];
  /** How many chains route through this pool — deletion-risk hint. */
  usedByChains: number;
  /** Lower-half rows open the ⋮ menu upward (no room below the list). */
  flipUp: boolean;
  openMenuId: string | null;
  setOpenMenuId: (id: string | null) => void;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const { t } = useI18n();
  let memberCount: number;
  let keywords: string | null;
  if (pool.mode.mode === "explicit") {
    memberCount = pool.mode.node_ids.length;
    keywords = null;
  } else if (pool.mode.mode === "subscription") {
    const { subscription_id } = pool.mode;
    memberCount = nodes.filter((node) => node.subscription_id === subscription_id).length;
    keywords = null;
  } else {
    const { include, exclude } = pool.mode;
    memberCount = nodes.filter((n) => poolKeywordMatch(n.name, include, exclude)).length;
    keywords = [
      ...include.map((k) => `+${k}`),
      ...exclude.map((k) => `−${k}`),
    ].join(" ");
  }
  const fallback = t(role ? "chain.poolIdle" : "chain.poolModeExplicit");
  const line = [role, summary ?? (pool.selection?.automatic ? role ? undefined : t("chain.fastest") : undefined)].filter(Boolean).join(" · ") || fallback;
  const description = [source || keywords || t("chain.poolModeExplicit"), detail ?? summary].filter(Boolean).join(" · ");
  return (
    <div className="chain-pool-row">
      <span className="chain-pool-name" title={pool.name}>
        <span className="chain-pool-glyph" aria-hidden="true">
          <PoolGlyph />
        </span>
        {pool.name}
      </span>
      <span className={`chain-pool-row-kw${role && !summary ? " pending" : ""}`} title={description}>{line}</span>
      <span className={`pill ${pool.mode.mode === "explicit" ? "target-node" : "target-smart"}`}>
        {pool.mode.mode === "explicit" ? t("chain.poolModeExplicit") : pool.mode.mode === "keyword" ? t("chain.poolModeKeyword") : t("chain.poolModeSubscription")}
      </span>
      <span className="chain-row-meta">
        {memberCount} {t("chain.poolMembersSuffix")}
      </span>
      <ChainRefBadge count={usedByChains} />
      <RowMenu
        id={`pool-${pool.id}`}
        openId={openMenuId}
        setOpenId={setOpenMenuId}
        flipUp={flipUp}
        items={[
          ...(optimize ? [{ key: "opt", label: t("chain.optimize"), onClick: optimize }] : []),
          { key: "edit", label: t("common.edit"), onClick: onEdit },
          { key: "delete", label: t("common.delete"), danger: true, onClick: onDelete },
        ]}
      />
    </div>
  );
}

function PoolEditorModal({
  subscriptionNodes,
  pool,
  nodes,
  onClose,
  onSaved,
}: {
  subscriptionNodes: ProxyNode[];
  /** `null` = creating a new pool. */
  pool: NodePool | null;
  nodes: ProxyNode[];
  onClose: () => void;
  onSaved: () => void;
}) {
  const { t } = useI18n();
  const [policy, setPolicy] = useState<PoolSelection>(pool?.selection ?? { automatic: false, allow_exit: false, monitor: true, cooldown_minutes: 30 });
  const [name, setName] = useState(pool?.name ?? "");
  const [mode, setMode] = useState<PoolMode["mode"]>(pool?.mode.mode ?? "explicit");
  const [subscriptionId, setSubscriptionId] = useState(
    pool?.mode.mode === "subscription" ? pool.mode.subscription_id : "",
  );
  const [subset, setSubset] = useState<Set<string>>(new Set());
  const [subscriptions, setSubscriptions] = useState<SubscriptionView[]>([]);
  const [subscriptionsError, setSubscriptionsError] = useState<string | null>(null);
  useEffect(() => {
    if (mode !== "subscription") return;
    let active = true;
    setSubscriptionsError(null);
    void listSubscriptions().then(
      (profiles) => { if (active) setSubscriptions(profiles.filter((profile) => !profile.custom_kind && profile.source_kind !== "custom")); },
      (error) => { if (active) setSubscriptionsError(String(error)); },
    );
    return () => { active = false; };
  }, [mode]);
  const [nodeIds, setNodeIds] = useState<Set<string>>(
    new Set(pool?.mode.mode === "explicit" ? pool.mode.node_ids : []),
  );
  const [include, setInclude] = useState(
    pool?.mode.mode === "keyword" ? pool.mode.include.join(" ") : "",
  );
  const [exclude, setExclude] = useState(
    pool?.mode.mode === "keyword" ? pool.mode.exclude.join(" ") : "",
  );
  const [query, setQuery] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const filteredNodes = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return nodes;
    return nodes.filter((n) => n.name.toLowerCase().includes(q));
  }, [nodes, query]);

  function toggleNode(id: string) {
    setNodeIds((cur) => {
      const next = new Set(cur);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  // Live keyword-filter preview: same parsing + matching as submit, so the
  // count/names shown while typing are exactly what the pool will contain.
  const matchedNodes = useMemo(
    () => nodes.filter((n) => poolKeywordMatch(n.name, parseKeywords(include), parseKeywords(exclude))),
    [nodes, include, exclude],
  );

  async function onSubmit() {
    const trimmed = name.trim();
    if (!trimmed) {
      setError(t("chain.needPoolName"));
      return;
    }
    const poolMode: PoolMode =
      mode === "explicit"
        ? { mode: "explicit", node_ids: Array.from(nodeIds) }
        : mode === "keyword"
          ? { mode: "keyword", include: parseKeywords(include), exclude: parseKeywords(exclude) }
          : subset.size ? { mode: "explicit", node_ids: Array.from(subset) }
          : { mode: "subscription", subscription_id: subscriptionId };
    if (poolMode.mode === "explicit" && poolMode.node_ids.length === 0) {
      setError(t("chain.needPoolNodes"));
      return;
    }
    if (poolMode.mode === "subscription" && !poolMode.subscription_id) {
      setError(t("chain.needPoolSubscription"));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      if (pool) {
        await updatePool(pool.id, trimmed, poolMode, policy);
      } else {
        await createPool(trimmed, poolMode, policy);
      }
      onSaved();
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="modal-backdrop">
      <div className="modal rules-form-modal">
        <header className="modal-header">
          <h2>{pool ? t("chain.editPool") : t("chain.newPool")}</h2>
          <button type="button" className="icon-btn" onClick={onClose}>
            ×
          </button>
        </header>
        <div className="modal-body">
          <label className="field">
            <span>{t("chain.poolName")}</span>
            <input
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={t("chain.poolNamePh")}
              maxLength={64}
              autoFocus
            />
          </label>
          <div className="field">
            <span>{t("chain.strategy")}</span>
            <GlassSeg value={policy.automatic ? "auto" : "manual"} ariaLabel={t("chain.strategy")}
              options={[{ value: "manual", label: t("chain.manualPick") }, { value: "auto", label: t("chain.fastest") }]}
              onChange={v => setPolicy({ ...policy, automatic: v === "auto" })} />
            {policy.automatic && <>
              <label><input type="checkbox" checked={policy.monitor} onChange={e => setPolicy({ ...policy, monitor: e.target.checked })} /> {t("chain.monitor")}</label>
              <label><input type="checkbox" checked={policy.allow_exit} onChange={e => setPolicy({ ...policy, allow_exit: e.target.checked })} /> {t("chain.exitAuto")}</label>
              <label>{t("chain.cooldown")} <input type="number" min={1} max={1440} style={{ width: 88 }} value={policy.cooldown_minutes || ""} onChange={e => setPolicy({ ...policy, cooldown_minutes: Math.max(0, Math.min(1440, Math.trunc(Number(e.target.value)))) })} /></label>
            </>}
          </div>
          <label className="field">
            <span>{t("chain.poolMode")}</span>
            <GlassSeg
              value={mode}
              ariaLabel={t("chain.poolMode")}
              onChange={(v) => setMode(v as PoolMode["mode"])}
              options={[
                { value: "explicit", label: t("chain.poolModeExplicit") },
                { value: "keyword", label: t("chain.poolModeKeyword") },
                { value: "subscription", label: t("chain.poolModeSubscription") },
              ]}
            />
          </label>
          {mode === "subscription" ? (
            <div className="field">
              <span>{t("chain.poolSubscription")}</span>
              <SolidSelect
                value={subscriptionId}
                onChange={(id) => { setSubscriptionId(id); setSubset(new Set()); }}
                aria-label={t("chain.poolSubscription")}
                placeholder={t("chain.poolSubscriptionPlaceholder")}
                options={subscriptions.map(({ id, name }) => ({ value: id, label: name }))}
              />
              {subscriptionId && <div className="chain-pool-node-list">
                <label className="chain-pool-node-item">
                  <input type="checkbox" checked={!subset.size} onChange={() => setSubset(new Set())} />
                  {t("chain.fullSub")}
                </label>
                {subscriptionNodes.filter(n => n.subscription_id === subscriptionId).map(n => (
                  <label key={n.id} className="chain-pool-node-item">
                    <input type="checkbox" checked={subset.has(n.id)} onChange={() => setSubset(prev => {
                      const next = new Set(prev);
                      if (next.has(n.id)) next.delete(n.id); else next.add(n.id);
                      return next;
                    })} />
                    {n.name} <ChainRefBadge nodeId={n.id} />
                  </label>
                ))}
              </div>}
              {subscriptionsError && <p role="alert">{subscriptionsError}</p>}
            </div>
          ) : mode === "explicit" ? (
            <div className="field rule-node-pick">
              <span>{t("chain.poolPickNodes")}</span>
              {nodes.length === 0 ? (
                <p className="muted" style={{ margin: 0, fontSize: 12 }}>
                  {t("rules.noNodes")}
                </p>
              ) : (
                <>
                  <input
                    autoCapitalize="off"
                    autoCorrect="off"
                    spellCheck={false}
                    className="search"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder={t("rules.pickNodePh")}
                  />
                  <div className="chain-pool-node-list">
                    {filteredNodes.map((n) => (
                      <label key={n.id} className="chain-pool-node-item">
                        <input
                          type="checkbox"
                          checked={nodeIds.has(n.id)}
                          onChange={() => toggleNode(n.id)}
                        />
                        <span>{n.name}</span><ChainRefBadge nodeId={n.id} />
                      </label>
                    ))}
                  </div>
                  <p className="muted" style={{ margin: "6px 0 0", fontSize: 12 }}>
                    {t("chain.poolSelectedCount", { n: nodeIds.size })}
                  </p>
                </>
              )}
            </div>
          ) : (
            <div className="field rule-smart-filters">
              <label className="field" style={{ marginBottom: 8 }}>
                <span>{t("rules.smartInclude")}</span>
                <input
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  value={include}
                  onChange={(e) => setInclude(e.target.value)}
                  placeholder={t("rules.smartIncludePh")}
                />
              </label>
              <label className="field">
                <span>{t("rules.smartExclude")}</span>
                <input
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  value={exclude}
                  onChange={(e) => setExclude(e.target.value)}
                  placeholder={t("rules.smartExcludePh")}
                />
              </label>
              {/* Live match feedback while typing keywords. */}
              <div className="chain-pool-match">
                <span className="chain-pool-match-count">
                  {t("chain.matchedNodes", { n: matchedNodes.length })}
                  {parseKeywords(include).length === 0 &&
                    ` · ${t("chain.poolKeywordAll")}`}
                </span>
                {matchedNodes.length > 0 && (
                  <span
                    className="chain-pool-match-names"
                    title={matchedNodes.map((n) => n.name).join(" · ")}
                  >
                    {matchedNodes
                      .slice(0, 6)
                      .map((n) => n.name)
                      .join(" · ") + (matchedNodes.length > 6 ? " …" : "")}
                  </span>
                )}
              </div>
            </div>
          )}
        </div>
        <footer className="modal-footer">
          <GlassButton onClick={onClose}>{t("common.cancel")}</GlassButton>
          <GlassButton variant="primary" disabled={busy} onClick={() => void onSubmit()}>
            {t("common.save")}
          </GlassButton>
        </footer>
      </div>
      {error && <ErrorModal message={error} onClose={() => setError(null)} />}
    </div>
  );
}

function ChainFlowEditor({
  chain,
  nodes,
  pools,
  nodeById,
  poolById,
  onSubmit,
  busy,
  onClose,
  autoName,
}: {
  chain: ProxyChain | null;
  nodes: ProxyNode[];
  pools: NodePool[];
  nodeById: Map<string, ProxyNode>;
  poolById: Map<string, NodePool>;
  onSubmit: (flowNodes: FlowNode[], edges: Edge[]) => void;
  busy: boolean;
  onClose: () => void;
  /** New-chain mode: receives "A → B → C" derived from the live graph order,
   *  so the name field can auto-follow the hops being placed. */
  autoName?: (label: string) => void;
}) {
  const { t } = useI18n();
  const { screenToFlowPosition, fitView, getZoom, getViewport, setCenter } = useReactFlow();
  const canvasRef = useRef<HTMLDivElement>(null);

  const [flowNodes, setFlowNodes, onNodesChange] = useNodesState<FlowNode>(
    layoutHops(chain?.hops ?? [], nodeById, poolById),
  );
  const [edges, setEdges, onEdgesChange] = useEdgesState<Edge>(
    edgesFromHops(chain?.hops ?? []),
  );
  const [candidateKind, setCandidateKind] = useState<"node" | "pool">("node");
  // Quick filter over the sidebar candidates — substring match on the name,
  // same convention as the pool editor's node picker.
  const [expandedPool, setExpandedPool] = useState<string | null>(null);
  const [candidateQuery, setCandidateQuery] = useState("");
  function members({ mode }: NodePool) {
    if (mode.mode === "subscription") return nodes.filter(n => n.subscription_id === mode.subscription_id);
    if (mode.mode === "explicit") {
      const ids = new Set(mode.node_ids);
      return nodes.filter(n => ids.has(n.id));
    }
    return nodes.filter(n => poolKeywordMatch(n.name, mode.include, mode.exclude));
  }
  const candidateNodes = useMemo(() => {
    const q = candidateQuery.trim().toLowerCase();
    if (!q) return nodes;
    return nodes.filter((n) => `${n.name} ${n.subscription_name ?? ""}`.toLowerCase().includes(q));
  }, [nodes, candidateQuery]);
  const candidatePools = useMemo(() => {
    const q = candidateQuery.trim().toLowerCase();
    if (!q) return pools;
    return pools.filter((p) => p.name.toLowerCase().includes(q));
  }, [pools, candidateQuery]);
  // Manual pointer-based drag: WKWebView (macOS Tauri) doesn't reliably fire
  // HTML5 drag-and-drop events (dragstart/drop over DataTransfer), so the
  // sidebar → canvas drag is implemented with pointer events instead — a
  // "ghost" label follows the cursor, and dropping is resolved by hit-testing
  // the canvas element under the pointer on release.
  const [dragging, setDragging] = useState<
    {
      hop: ChainHop;
      label: string;
      x: number;
      y: number;
      sx: number;
      sy: number;
      isPool: boolean;
    } | null
  >(null);
  const draggingRef = useRef(dragging);
  draggingRef.current = dragging;

  // Current graph-derived hop order (null = not a single simple path), used
  // for the live validity status and the numbered badges on each node.
  const graphOrder = useMemo(() => hopsFromGraph(flowNodes, edges), [flowNodes, edges]);

  // "A → B → C" from the live graph order — feeds the new-chain auto-name.
  // Computed as a string so the effect below only fires when it actually
  // changes (position-only drags don't re-trigger it).
  const autoNameLabel = useMemo(() => {
    if (!graphOrder) return null;
    return graphOrder
      .map((o) => String(flowNodes.find((n) => n.id === o.id)?.data.label ?? ""))
      .join(" → ");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [graphOrder]);

  useEffect(() => {
    if (autoName && autoNameLabel != null) autoName(autoNameLabel);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [autoNameLabel]);

  // Fit exactly once, and only when the editor was opened with saved hops.
  // Fitting on node-count changes (the old behavior) panned/zoomed the
  // viewport away from the cursor right after a drop, so the new node looked
  // like it hadn't stayed where it was released. Waiting for
  // `useNodesInitialized` matters too: node dimensions are measured
  // asynchronously (ResizeObserver), and fitting against unmeasured 0×0
  // nodes computes a broken viewport that leaves the canvas looking empty.
  // The canvas-size re-check guards against the flex-sized modal settling
  // after the nodes were already measured.
  const openedWithHopsRef = useRef((chain?.hops?.length ?? 0) > 0);
  const nodesInitialized = useNodesInitialized();
  const didFitRef = useRef(false);
  useEffect(() => {
    if (didFitRef.current || !openedWithHopsRef.current) return;
    const el = canvasRef.current;
    if (!el) return;
    const tryFit = () => {
      if (didFitRef.current || !nodesInitialized) return;
      if (el.clientWidth < 2 || el.clientHeight < 2) return;
      didFitRef.current = true;
      fitView({ padding: 0.3, duration: 250, maxZoom: 1.1 });
    };
    tryFit();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(tryFit);
    ro.observe(el);
    return () => ro.disconnect();
  }, [nodesInitialized, fitView]);

  // Mirror the hop order into node data (badge number / entry-exit accent).
  // The merge is diffed so position-only changes (dragging nodes around)
  // don't loop through setFlowNodes.
  useEffect(() => {
    setFlowNodes((cur) => {
      let changed = false;
      const next = cur.map((n) => {
        const idx = graphOrder ? graphOrder.findIndex((o) => o.id === n.id) : -1;
        const index = idx === -1 ? null : idx + 1;
        const total = graphOrder ? graphOrder.length : null;
        if (n.data.index === index && n.data.total === total) return n;
        changed = true;
        return { ...n, data: { ...n.data, index, total } };
      });
      return changed ? next : cur;
    });
  }, [graphOrder]);

  // Linear-chain invariant, enforced while a connection is being dragged:
  // no self/parallel edges, at most one outgoing edge per hop and one
  // incoming edge per hop, and nothing that would close a cycle.
  // (`hopsFromGraph` at save time remains the backstop.)
  const isValidConnection = useCallback(
    (conn: Connection | Edge): boolean => {
      const { source, target } = conn;
      if (!source || !target || source === target) return false;
      if (edges.some((e) => e.source === source && e.target === target)) return false;
      if (edges.some((e) => e.source === source && e.target !== target)) return false;
      if (edges.some((e) => e.target === target && e.source !== source)) return false;
      const nextOf = new Map<string, string>();
      for (const e of edges) if (e.source !== source) nextOf.set(e.source, e.target);
      nextOf.set(source, target);
      let cur: string | undefined = target;
      const seen = new Set<string>();
      while (cur && !seen.has(cur)) {
        if (cur === source) return false; // target can already reach source → cycle
        seen.add(cur);
        cur = nextOf.get(cur);
      }
      return true;
    },
    [edges],
  );

  const onConnect = useCallback(
    (connection: Connection) => {
      if (!isValidConnection(connection)) return;
      setEdges((eds) => addEdge(connection, eds));
    },
    [isValidConnection, setEdges],
  );

  function selectOnly(id: string) {
    setFlowNodes((cur) => cur.map((n) => ({ ...n, selected: n.id === id })));
    setEdges((cur) => cur.map((e) => ({ ...e, selected: false })));
  }

  /** Pan the viewport (zoom unchanged) just enough to bring a hop into view.
   *  Appending places the new hop to the right of the chain tail, which is
   *  regularly outside the current viewport on longer chains — without this
   *  the add looks like a no-op until "tidy layout" re-fits. */
  function revealPosition(position: { x: number; y: number }) {
    const el = canvasRef.current;
    const vp = getViewport();
    if (el) {
      const left = -vp.x / vp.zoom;
      const top = -vp.y / vp.zoom;
      const right = left + el.clientWidth / vp.zoom;
      const bottom = top + el.clientHeight / vp.zoom;
      // Card is ~260px wide worst case (pool) × ~100 tall; keep a margin so
      // it doesn't hug the edge.
      const m = 48;
      const visible =
        position.x - m >= left &&
        position.x + 260 + m <= right &&
        position.y - m >= top &&
        position.y + 100 + m <= bottom;
      if (visible) return;
    }
    setCenter(position.x + 130, position.y + 50, { zoom: vp.zoom, duration: 250 });
  }

  function dropHopAt(hop: ChainHop, clientX: number, clientY: number) {
    const id = hopFlowId(hop);
    if (flowNodes.some((n) => n.id === id)) {
      const existing = flowNodes.find((n) => n.id === id)!;
      selectOnly(id); // already on the canvas — surface it instead of a silent no-op
      revealPosition(existing.position);
      return;
    }
    // Center the card under the cursor (css-size/2 scaled back into flow
    // coordinates) so the node visually lands exactly where it was dropped.
    const p = screenToFlowPosition({ x: clientX, y: clientY });
    const zoom = getZoom();
    const position = { x: p.x - 95 / zoom, y: p.y - 30 / zoom };
    setFlowNodes((cur) => [
      ...cur,
      { id, type: "hop", position, data: { ...hopCardData(hop, nodeById, poolById), hop } },
    ]);
  }

  /** Click (as opposed to drag) on a sidebar candidate: append the hop after
   *  the current chain tail, auto-connecting it so a chain can be built with
   *  keyboard-free clicks alone. */
  function appendHop(hop: ChainHop) {
    const id = hopFlowId(hop);
    if (flowNodes.some((n) => n.id === id)) {
      const existing = flowNodes.find((n) => n.id === id)!;
      selectOnly(id);
      revealPosition(existing.position);
      return;
    }
    const card = hopCardData(hop, nodeById, poolById);
    const path = hopsFromGraph(flowNodes, edges);
    const tailId = path && path.length > 0 ? path[path.length - 1].id : null;
    const anchor = tailId ? flowNodes.find((n) => n.id === tailId) : undefined;
    let position: { x: number; y: number };
    if (anchor) {
      position = { x: anchor.position.x + 320, y: anchor.position.y };
    } else if (flowNodes.length > 0) {
      // Not a valid path right now — still append visibly to the right.
      const maxX = Math.max(...flowNodes.map((n) => n.position.x));
      position = { x: maxX + 320, y: 60 };
    } else {
      const rect = canvasRef.current?.getBoundingClientRect();
      position = rect
        ? screenToFlowPosition({ x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 })
        : { x: 60, y: 60 };
    }
    setFlowNodes((cur) => [
      ...cur.map((n) => ({ ...n, selected: false })),
      { id, type: "hop", position, data: { ...card, hop }, selected: true },
    ]);
    if (tailId && tailId !== id) {
      const edge = hopEdge(tailId, id);
      setEdges((cur) => (cur.some((e) => e.id === edge.id) ? cur : [...cur, edge]));
    }
    // Bring the freshly-appended hop into view (see revealPosition).
    revealPosition(position);
  }

  /** Re-lay the nodes into a clean left-to-right line (in graph order when
   *  the chain is valid, otherwise by current x position) and re-fit. */
  function tidyLayout() {
    const orderedIds =
      graphOrder && graphOrder.length === flowNodes.length
        ? graphOrder.map((o) => o.id)
        : [...flowNodes]
            .sort((a, b) => a.position.x - b.position.x || a.position.y - b.position.y)
            .map((n) => n.id);
    const rank = new Map(orderedIds.map((id, i) => [id, i] as const));
    setFlowNodes((cur) =>
      cur.map((n) => {
        const i = rank.get(n.id) ?? 0;
        return { ...n, position: { x: 40 + i * 320, y: 60 } };
      }),
    );
    requestAnimationFrame(() => fitView({ padding: 0.3, duration: 250, maxZoom: 1.1 }));
  }

  useEffect(() => {
    if (!dragging) return;

    function onMove(e: PointerEvent) {
      setDragging((cur) => (cur ? { ...cur, x: e.clientX, y: e.clientY } : cur));
    }

    function onUp(e: PointerEvent) {
      const current = draggingRef.current;
      setDragging(null);
      if (!current) return;
      // Released without moving = a plain click on the sidebar item.
      const moved = Math.hypot(e.clientX - current.sx, e.clientY - current.sy);
      if (moved < 5) {
        appendHop(current.hop);
        return;
      }
      const target = document.elementFromPoint(e.clientX, e.clientY);
      const overCanvas = !!canvasRef.current && !!target && canvasRef.current.contains(target);
      if (overCanvas) {
        dropHopAt(current.hop, e.clientX, e.clientY);
      }
    }

    function onKey(e: KeyboardEvent) {
      if (e.key === "Escape") setDragging(null);
    }

    function onCancel() {
      setDragging(null);
    }

    document.addEventListener("pointermove", onMove);
    document.addEventListener("pointerup", onUp, { once: true });
    document.addEventListener("pointercancel", onCancel);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointermove", onMove);
      document.removeEventListener("pointerup", onUp);
      document.removeEventListener("pointercancel", onCancel);
      document.removeEventListener("keydown", onKey);
    };
    // appendHop/dropHopAt/draggingRef are read through refs/closures scoped
    // to this effect's own render — re-running only on dragging's presence
    // (not its x/y) avoids tearing down/re-attaching listeners on every
    // pointermove.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dragging !== null]);

  function onCandidatePointerDown(e: React.PointerEvent, hop: ChainHop, label: string) {
    if (e.button !== 0) return;
    e.preventDefault();
    setDragging({
      hop,
      label,
      x: e.clientX,
      y: e.clientY,
      sx: e.clientX,
      sy: e.clientY,
      isPool: hop.kind === "pool",
    });
  }

  function removeSelected() {
    setFlowNodes((cur) => cur.filter((n) => !n.selected));
    setEdges((cur) => cur.filter((e) => !e.selected));
  }

  return (
    <>
      <div className="modal-body chain-editor-body">
        <p className="muted chain-editor-hint" title={t("chain.editorHint")}>
          {t("chain.editorHint")}
        </p>
        <div className="chain-editor-layout">
          <aside className="chain-editor-sidebar">
            <GlassSeg
              value={candidateKind}
              ariaLabel={t("chain.candidateKind")}
              onChange={(v) => setCandidateKind(v as "node" | "pool")}
              options={[
                { value: "node", label: t("rules.pickNode") },
                { value: "pool", label: t("chain.pool") },
              ]}
            />
            <input
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              className="search chain-candidate-search"
              value={candidateQuery}
              onChange={(e) => setCandidateQuery(e.target.value)}
              placeholder={
                candidateKind === "node" ? t("rules.pickNodePh") : t("chain.searchPoolPh")
              }
            />
            <div className="chain-candidate-list">
              {candidateKind === "node"
                ? candidateNodes.map((n) => (
                    <div
                      key={n.id}
                      onPointerDown={(e) =>
                        onCandidatePointerDown(e, { kind: "node", node_id: n.id }, n.name)
                      }
                      className="chain-candidate-item"
                      title={`${n.name} · ${n.subscription_name ?? ""}\n${t("chain.dragHint")}`}
                    >
                      {n.name}{n.subscription_name && ` · ${n.subscription_name}`}
                    </div>
                  ))
                : candidatePools.map((p) => (
                  <div key={p.id}>
                    <div className="chain-pool-choice">
                    <button type="button" className="icon-btn" aria-expanded={expandedPool === p.id}
                      aria-label={t("chain.members", { name: p.name })}
                      onClick={() => setExpandedPool(expandedPool === p.id ? null : p.id)}>
                      {expandedPool === p.id ? "▾" : "▸"}
                    </button>
                    <div
                      onPointerDown={(e) =>
                        onCandidatePointerDown(e, { kind: "pool", pool_id: p.id }, p.name)
                      }
                      className="chain-candidate-item"
                      title={t("chain.dragHint")}
                    >
                      <span className="chain-candidate-glyph" aria-hidden="true">
                        <PoolGlyph />
                      </span>
                      {p.name}
                    </div>
                    </div>
                    {expandedPool === p.id && <div className="chain-pool-members">
                      {members(p).map(n => (
                        <div key={n.id} className="chain-candidate-item"
                          title={`${n.name} · ${n.subscription_name ?? ""}`}
                          onPointerDown={e => onCandidatePointerDown(e, { kind: "node", node_id: n.id }, n.name)}>
                          <span className="chain-pool-name">{n.name}{n.subscription_name && ` · ${n.subscription_name}`}</span>
                          <ChainRefBadge nodeId={n.id} />
                        </div>
                      ))}
                    </div>}
                  </div>
                  ))}
              {candidateKind === "node" && nodes.length === 0 && (
                <p className="muted" style={{ fontSize: 12 }}>
                  {t("rules.noNodes")}
                </p>
              )}
              {candidateKind === "pool" && pools.length === 0 && (
                <p className="muted" style={{ fontSize: 12 }}>
                  {t("chain.noPools")}
                </p>
              )}
              {((candidateKind === "node" && nodes.length > 0) ||
                (candidateKind === "pool" && pools.length > 0)) &&
                (candidateKind === "node" ? candidateNodes.length : candidatePools.length) ===
                  0 && (
                  <p className="muted" style={{ fontSize: 12 }}>
                    {t("chain.noMatch")}
                  </p>
                )}
            </div>
            <div className="chain-editor-sidebar-actions">
              <GlassButton onClick={removeSelected}>{t("chain.removeSelected")}</GlassButton>
              <GlassButton onClick={tidyLayout}>{t("chain.tidyLayout")}</GlassButton>
            </div>
          </aside>
          <div className="chain-editor-canvas-col">
            <div className="chain-editor-canvas" ref={canvasRef}>
              <ReactFlow
                nodes={flowNodes}
                edges={edges}
                onNodesChange={onNodesChange}
                onEdgesChange={onEdgesChange}
                onConnect={onConnect}
                isValidConnection={isValidConnection}
                nodeTypes={nodeTypes}
                defaultViewport={{ x: 0, y: 0, zoom: 1 }}
                minZoom={0.2}
                maxZoom={2}
                deleteKeyCode={["Backspace", "Delete"]}
                panOnScroll
                zoomOnScroll={false}
                defaultEdgeOptions={{
                  type: "default",
                  animated: true,
                  markerEnd: { type: MarkerType.ArrowClosed, strokeWidth: 2 },
                }}
                proOptions={{ hideAttribution: true }}
              >
                <Background gap={20} />
                <Controls showInteractive={false} />
              </ReactFlow>
            </div>
            <p
              className={`chain-graph-status${
                graphOrder === null ? " bad" : flowNodes.length === 0 ? "" : " ok"
              }`}
            >
              {graphOrder === null
                ? t("chain.graphInvalid")
                : flowNodes.length === 0
                  ? t("chain.graphEmpty")
                  : t("chain.graphValid", { n: graphOrder.length })}
            </p>
          </div>
        </div>
      </div>
      {dragging && (
        <div className="chain-drag-ghost" style={{ left: dragging.x, top: dragging.y }}>
          {dragging.isPool && (
            <span className="chain-drag-glyph" aria-hidden="true">
              <PoolGlyph />
            </span>
          )}
          {dragging.label}
        </div>
      )}
      <footer className="modal-footer">
        <GlassButton onClick={onClose}>{t("common.cancel")}</GlassButton>
        <GlassButton
          variant="primary"
          disabled={busy}
          onClick={() => onSubmit(flowNodes, edges)}
        >
          {t("common.save")}
        </GlassButton>
      </footer>
    </>
  );
}

/** One probe cell: green ms on success, red ✗ (tooltip = raw error) on
 *  failure, em-dash when there was nothing to probe. */
function DiagCell({
  ms,
  error,
  stale,
  staleText,
}: {
  ms?: number | null;
  error?: string | null;
  stale?: boolean;
  staleText: string;
}) {
  if (stale) return <span className="chain-diag-cell bad" title={staleText}>✗ {staleText}</span>;
  if (ms != null) return <span className="chain-diag-cell ok">{ms} ms</span>;
  if (error) return <span className="chain-diag-cell bad" title={error}>✗</span>;
  return <span className="chain-diag-cell">—</span>;
}

/** Chain diagnostics: per-hop solo + chain-prefix probes through the live
 *  Clash delay API. The last hop's "chained" column IS the whole chain (the
 *  exit the internet sees). solo-ok + chained-failed localizes the break to
 *  the relay into that hop. */
function ChainDiagModal({ chain, onClose, onMeasured }: {
  chain: ProxyChain;
  onClose: () => void;
  /** The run's real exit and whole-chain latency also feed the chain card. */
  onMeasured?: (chain: ProxyChain, diag: ChainDiagnosis) => void;
}) {
  const { t } = useI18n();
  const [diag, setDiag] = useState<ChainDiagnosis | null>(null);
  // Manual-start flow: idle until the user clicks (a stale `true` here shows
  // the spinner AND disables the start button — permanently stuck).
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const run = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await diagnoseChain(chain.id);
      setDiag(result);
      onMeasured?.(chain, result);
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    } finally {
      setBusy(false);
    }
  }, [chain, onMeasured]);

  // No auto-run: probing switches a selector and spends real round-trips,
  // so it starts on an explicit click (the footer's primary button).

  return (
    <div className="modal-backdrop">
      <div className="modal chain-diag-modal">
        <header className="modal-header">
          <h2>{t("chain.diagTitle", { name: chain.name })}</h2>
          <button type="button" className="icon-btn" onClick={onClose}>
            ×
          </button>
        </header>
        <div className="modal-body">
          <div className="chain-diag-table">
            <div className="chain-diag-row chain-diag-head">
              <span>{t("chain.diagHop")}</span>
              <span>{t("chain.diagSolo")}</span>
              <span>{t("chain.diagChained")}</span>
            </div>
            {busy && (
              <div className="chain-diag-loading">
                <span className="chain-diag-spinner" aria-hidden="true" />
                <span>{t("chain.diagRunning")}</span>
              </div>
            )}
            {!busy && !diag && <p className="muted chain-diag-idle">{t("chain.diagIdle")}</p>}
            {diag?.hops.map((h, i) => {
              const last = i === diag.hops.length - 1;
              return (
                <div key={i} className={`chain-diag-row${last ? " whole" : ""}`}>
                  <span className="chain-diag-hop">
                    <span className="chain-diag-order">{i + 1}</span>
                    {h.kind === "pool" && (
                      <span className="chain-candidate-glyph" aria-hidden="true">
                        <PoolGlyph />
                      </span>
                    )}
                    <span className={`chain-diag-label${h.stale ? " stale" : ""}`} title={h.label}>
                      {h.label}
                    </span>
                    {last && <span className="chain-diag-exit">{t("chain.diagExit")}</span>}
                  </span>
                  <DiagCell
                    ms={h.soloMs}
                    error={h.soloError}
                    stale={h.stale}
                    staleText={t("rules.nodeStale")}
                  />
                  <DiagCell
                    ms={h.chainedMs}
                    error={h.chainedError}
                    stale={h.stale}
                    staleText={t("rules.nodeStale")}
                  />
                </div>
              );
            })}
            {diag && (
              <div className="chain-diag-exit-block">
                <div className="chain-diag-exit-row">
                  <span className="chain-diag-exit-label">ip.sb</span>
                  <DiagCell
                    ms={diag.exit.ipSbMs}
                    error={diag.exit.ipSbError}
                    staleText={t("rules.nodeStale")}
                  />
                </div>
                <div className="chain-diag-exit-row">
                  <span className="chain-diag-exit-label">{t("chain.diagRealExit")}</span>
                  {diag.exit.geo ? (
                    <span className="chain-diag-cell ok chain-diag-exit-ip" title={diag.exit.geo.ip}>
                      {diag.exit.geo.ip}
                    </span>
                  ) : (
                    <DiagCell error={diag.exit.ipError} staleText={t("rules.nodeStale")} />
                  )}
                </div>
                {diag.exit.geo && (
                  <div className="chain-diag-geo">
                    {!!diag.exit.geo.countryCode && (
                      <span className="chain-diag-geo-cc" title={diag.exit.geo.country ?? undefined}>
                        {diag.exit.geo.countryCode.toUpperCase()}
                      </span>
                    )}
                    <span className="chain-diag-geo-place">
                      {[diag.exit.geo.country, diag.exit.geo.region, diag.exit.geo.city]
                        .filter(Boolean)
                        .join(" · ")}
                    </span>
                    {(diag.exit.geo.asn || diag.exit.geo.asnOrganization) && (
                      <span
                        className="chain-diag-geo-asn"
                        title={diag.exit.geo.organization ?? undefined}
                      >
                        {[diag.exit.geo.asn, diag.exit.geo.asnOrganization]
                          .filter(Boolean)
                          .join(" · ")}
                      </span>
                    )}
                    {!!diag.exit.geo.timezone && (
                      <span className="chain-diag-geo-tz">{diag.exit.geo.timezone}</span>
                    )}
                  </div>
                )}
              </div>
            )}
          </div>
          <p className="muted chain-diag-hint">{t("chain.diagHint")}</p>
        </div>
        <footer className="modal-footer">
          <GlassButton
            variant="primary"
            disabled={busy}
            onClick={() => void run()}
          >
            {busy
              ? t("chain.diagRunning")
              : diag
                ? t("chain.diagRerun")
                : t("chain.diagStart")}
          </GlassButton>
          <GlassButton onClick={onClose}>{t("common.close")}</GlassButton>
        </footer>
      </div>
      {error && <ErrorModal message={error} onClose={() => setError(null)} />}
    </div>
  );
}

function ChainEditorModal({
  chain,
  nodes,
  pools,
  onClose,
  onSaved,
}: {
  /** `null` = creating a new chain. */
  chain: ProxyChain | null;
  nodes: ProxyNode[];
  pools: NodePool[];
  onClose: () => void;
  onSaved: () => void;
}) {
  const { t } = useI18n();
  const nodeById = useMemo(() => new Map(nodes.map((n) => [n.id, n])), [nodes]);
  const poolById = useMemo(() => new Map(pools.map((p) => [p.id, p])), [pools]);

  const [name, setName] = useState(chain?.name ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Empty-name on save is surfaced inline (focus + highlight) instead of an
  // error modal, so the user can just type the name and hit save again.
  const nameInputRef = useRef<HTMLInputElement>(null);
  const [nameMissing, setNameMissing] = useState(false);
  // Only chains explicitly saved as automatic follow their hops.
  const nameDirtyRef = useRef(chain != null && chain.name_manual !== false);
  const handleAutoName = useCallback((label: string) => {
    if (nameDirtyRef.current) return;
    setName(label.slice(0, 64));
  }, []);

  function onNameChange(value: string) {
    setName(value);
    nameDirtyRef.current = value.trim().length > 0;
    if (nameMissing && value.trim()) setNameMissing(false);
  }

  async function onSubmit(flowNodes: FlowNode[], edges: Edge[]) {
    const trimmed = name.trim();
    if (!trimmed) {
      setNameMissing(true);
      nameInputRef.current?.focus();
      nameInputRef.current?.select();
      return;
    }
    const ordered = hopsFromGraph(flowNodes, edges);
    if (ordered === null) {
      setError(t("chain.needLinearChain"));
      return;
    }
    if (ordered.length < 2) {
      setError(t("chain.needAtLeastTwoHops"));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const hops = ordered.map((o) => o.hop);
      if (chain) {
        await updateChain(chain.id, trimmed, hops, nameDirtyRef.current || chain.name_manual !== false);
      } else {
        await createChain(trimmed, hops, nameDirtyRef.current);
      }
      onSaved();
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="modal-backdrop">
      <div className="modal chain-editor-modal">
        <header className="modal-header">
          <h2>{chain ? t("chain.editChain") : t("chain.newChain")}</h2>
          <button type="button" className="icon-btn" onClick={onClose}>
            ×
          </button>
        </header>
        <label
          className={`field chain-editor-name-field${nameMissing ? " field-invalid" : ""}`}
        >
          <span>{t("chain.chainName")}</span>
          <input
            ref={nameInputRef}
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
            value={name}
            onChange={(e) => onNameChange(e.target.value)}
            placeholder={t("chain.chainNamePh")}
            maxLength={64}
            autoFocus
          />
          {nameMissing && <em className="field-invalid-msg">{t("chain.needChainName")}</em>}
        </label>
        <ReactFlowProvider>
          <ChainFlowEditor
            chain={chain}
            nodes={nodes}
            pools={pools}
            nodeById={nodeById}
            poolById={poolById}
            onSubmit={onSubmit}
            busy={busy}
            onClose={onClose}
            autoName={!chain || chain.name_manual === false ? handleAutoName : undefined}
          />
        </ReactFlowProvider>
      </div>
      {error && <ErrorModal message={error} onClose={() => setError(null)} />}
    </div>
  );
}

export function ChainPage() {
  const { t } = useI18n();
  const [pools, setPools] = useState<NodePool[]>([]);
  const [chains, setChains] = useState<ProxyChain[]>([]);
  const [current, setCurrent] = useState<string | null>(null);
  const [session, setSession] = useState<number | null>(null);
  const [route, setRoute] = useState("");
  const [pending, setPending] = useState(true);
  const measurement = useRef(0);
  const followSession = useCallback((status: Awaited<ReturnType<typeof getProxyStatus>>) => {
    setRoute(exitKey(status));
    setSession(status.core_started_at ?? null);
    const blocked = !!status.config_pending || !!status.config_apply_failed;
    setPending(blocked);
    setCurrent(!blocked && status.running && status.core_type === "singbox" && status.runtime_source === "generated"
      ? status.current_node_id ?? null : null);
  }, []);
  useEffect(() => onProxySnapshot(followSession), [followSession]);
  const [activeNodes, setActiveNodes] = useState<ProxyNode[]>([]);
  const [disabledSubs, setDisabledSubs] = useState(new Set<string>());
  const [nodes, setNodes] = useState<ProxyNode[]>([]);
  /** Rule-set names referencing each chain (deletion-risk hint). */
  const [chainUsage, setChainUsage] = useState<Record<string, string[]>>({});
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const [poolEditor, setPoolEditor] = useState<{ pool: NodePool | null } | null>(null);
  const [chainEditor, setChainEditor] = useState<{ chain: ProxyChain | null } | null>(null);
  const [exportId, setExportId] = useState<string | null>(null);
  const [diagFor, setDiagFor] = useState<ProxyChain | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<
    { kind: "pool" | "chain"; id: string; name: string } | null
  >(null);
  /** Which ⋮ menu is open ("pool-…"/"chain-…") — single owner for every
      RowMenu on the page so a second one replaces the first. */
  const [menuId, setMenuId] = useState<string | null>(null);

  useEffect(() => {
    if (!menuId) return;
    function onDocPointerDown(e: PointerEvent) {
      const t = e.target as HTMLElement | null;
      if (t?.closest?.("[data-chain-menu]")) return;
      setMenuId(null);
    }
    function onKey(e: KeyboardEvent) {
      if (e.key === "Escape") setMenuId(null);
    }
    document.addEventListener("pointerdown", onDocPointerDown, true);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onDocPointerDown, true);
      document.removeEventListener("keydown", onKey);
    };
  }, [menuId]);

  const nodeById = useMemo(() => new Map(nodes.map((n) => [n.id, n])), [nodes]);
  const poolById = useMemo(() => new Map(pools.map((p) => [p.id, p])), [pools]);
  const poolChainCount = useMemo(() => {
    const counts = new Map<string, number>();
    for (const c of chains) {
      for (const h of c.hops) {
        if (h.kind === "pool") counts.set(h.pool_id, (counts.get(h.pool_id) ?? 0) + 1);
      }
    }
    return counts;
  }, [chains]);

  const [refs, setRefs] = useState<Record<string, string[]>>({});
  const [sourceNames, setSourceNames] = useState<Record<string, string>>({});
  const [checking, setChecking] = useState<string | null>(null);
  const [notice, setNotice] = useState("");
  const [selection, setSelection] = useState<ChainSelectionStatus | null>(null);
  const [optimizing, setOptimizing] = useState(false);
  async function refreshSelection() {
    if (pools.some(p => p.selection?.automatic)) setSelection(await chainSelectionStatus().catch(() => null));
  }
  useVisibleInterval(refreshSelection, 3000);
  const live = selection && current === `chain:${selection.chain_id}` ? selection : null;
  /** The home page's exit readings, re-read whenever one arrives. */
  const [, setSampleTick] = useState(0);
  useEffect(() => onChainSample(() => setSampleTick(n => n + 1)), []);
  useEffect(() => () => { ++measurement.current; }, [route]);
  /** Latest lists/samples for callbacks that outlive a render. */
  const latest = useRef({ nodes, pools, selection, current, session });
  latest.current = { nodes, pools, selection, current, session };
  /** One exit measurement per chain, core session and page entry (and once
   *  more after a failover): the same two calls the home page makes, fired
   *  on entering the page — no polling. Only a reading taken while the
   *  chain is still the selection is stored, and only when it has an IP
   *  (a failed probe never erases an earlier valid reading). */
  const measured = useRef("");
  async function measureExit(chain: ProxyChain) {
    const pick = `chain:${chain.id}`;
    if (pending || latest.current.current !== pick || measured.current === route) return;
    measured.current = route;
    const version = ++measurement.current;
    const initial = latest.current.selection;
    const members = initial?.chain_id === chain.id ? initial.members : [];
    const keys = chainSampleKeys(chain, members, latest.current.nodes, latest.current.pools);
    const [info, latency] = await Promise.all([
      checkExitIp().catch(() => null),
      measureChainLatency(chain.id).catch(() => null),
    ]);
    const [after, status] = await Promise.all([
      getProxyStatus().catch(() => null),
      chainSelectionStatus().catch(() => null),
    ]);
    if (!after?.running || after.config_pending || after.config_apply_failed || version !== measurement.current || exitKey(after) !== route) return;
    if (!info?.viaProxy || !info.ip) return;
    const { nodes: ns, pools: ps, selection: observed } = latest.current;
    const finalMembers = status?.chain_id === chain.id ? status.members : [];
    const { defKey, pathKey } = chainSampleKeys(chain, finalMembers, ns, ps);
    if (defKey !== keys.defKey || pathKey !== keys.pathKey ||
        (observed?.chain_id === chain.id && chainSampleKeys(chain, observed.members, ns, ps).pathKey !== pathKey)) return;
    rememberChainSample(chain.id, {
      defKey, pathKey,
      exit: { ip: info.ip, countryCode: info.countryCode },
      ms: typeof latency === "number" ? latency : null,
      session: after.core_started_at ?? null,
    });
  }
  useEffect(() => {
    const chain = chains.find(c => c.enabled !== false && `chain:${c.id}` === current);
    if (chain) void measureExit(chain);
    else measured.current = "";
  }, [current, chains, route, pending]);
  useEffect(() => onChainFailover(payload => {
    if (!payload) return;
    const chain = chains.find(c => c.enabled !== false && `chain:${c.id}` === current);
    if (!chain) return;
    measured.current = "";
    rememberChainSample(chain.id, null);
    const version = ++measurement.current;
    void chainSelectionStatus().then(status => {
      if (version !== measurement.current || exitKey(peekProxyStatus()) !== route) return;
      setSelection(status);
      latest.current.selection = status;
      void measureExit(chain);
    }).catch(() => undefined);
  }), [chains, current, route, pending]);
  /** 「检测」measures the chain's real exit and whole-chain latency through
   *  the diagnostics inbound — valid whether or not the chain is in use. */
  function fillFromDiag(chain: ProxyChain, diag: ChainDiagnosis) {
    const geo = diag.exit?.geo;
    if (pending || !geo?.ip || exitKey(peekProxyStatus()) !== route) return;
    const { nodes: ns, pools: ps, selection: live, session: core } = latest.current;
    const members = live?.chain_id === chain.id ? live.members : [];
    const started = selection?.chain_id === chain.id ? selection.members : [];
    if (JSON.stringify(started) !== JSON.stringify(members)) return;
    if (current === `chain:${chain.id}`) ++measurement.current;
    const { defKey, pathKey } = chainSampleKeys(chain, members, ns, ps);
    rememberChainSample(chain.id, {
      defKey, pathKey,
      exit: { ip: geo.ip, countryCode: geo.countryCode },
      ms: diag.hops[diag.hops.length - 1]?.chainedMs ?? null,
      session: core,
    });
  }

  /** "第 1 跳前置" / "第 2 跳落地" for a pool while its chain is the live selection. */
  function poolRole(poolId: string): string | undefined {
    if (!live) return undefined;
    const chain = chains.find(c => c.id === live.chain_id);
    const index = chain?.hops.findIndex(h => h.kind === "pool" && h.pool_id === poolId) ?? -1;
    if (!chain || index < 0) return undefined;
    const exit = index === chain.hops.length - 1;
    return t(exit ? "chain.poolRoleExit" : "chain.poolRoleRelay", { n: index + 1 });
  }

  const optimize = (id: string) => async () => {
    if (current !== `chain:${id}`) { setError(t("chain.useFirst")); return; }
    if (optimizing || checking || live?.busy) { setNotice(t("chain.optimizing")); return; }
    setOptimizing(true);
    try { await optimizeChain(id); await refreshSelection(); }
    catch (e) { setError(String(e)); }
    finally { setOptimizing(false); }
  };
  /** Visible pool line: "current member · whole-chain latency". The reason and
   *  exclusion counts are hover-only, so the second row stays short. */
  function summary(poolId?: string): string | undefined {
    if (!live) return undefined;
    const members = live.members.filter(([id]) => !poolId || id === poolId);
    if (!members.length) return undefined;
    const who = members.map(([, id]) => nodeById.get(id)?.name.replace(stripProtocol, "") ?? "—").join(" → ");
    const ms = live.busy || optimizing ? t("chain.optimizing") : live.ms == null ? "—" : `${live.ms} ms`;
    return [who, ms].join(" · ");
  }
  /** Hover text for the same pool: why the member was chosen and what is excluded. */
  function poolDetail(poolId?: string): string | undefined {
    if (!live) return undefined;
    if (poolId && !live.members.some(([id]) => id === poolId)) return undefined;
    const reason = live.reason && live.reason !== "monitor" ? t(`chain.${live.reason}`) : "";
    const exclusions = Object.entries(live.excluded).filter(([, n]) => n).map(([key, n]) => `${key} ${n}`).join(", ");
    return [reason, live.error, exclusions && `${t("chain.exclusions")} ${exclusions}`].filter(Boolean).join(" · ");
  }
  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(""), 5000);
    return () => window.clearTimeout(timer);
  }, [notice]);

  function hopIssue(h: ChainHop, index: number): string | null {
    const n = index + 1;
    if (h.kind === "node") return nodeById.has(h.node_id) ? null : t("chain.missingNode", { n });
    const pool = poolById.get(h.pool_id);
    if (!pool) return t("chain.missingPool", { n });
    const mode = pool.mode;
    const populated = mode.mode === "explicit" ? mode.node_ids.some(id => nodeById.has(id))
      : mode.mode === "subscription" ? nodes.some(node => node.subscription_id === mode.subscription_id)
      : nodes.some(node => poolKeywordMatch(node.name, mode.include, mode.exclude));
    return populated ? null : t("chain.emptyPool", { n });
  }

  async function act(c: ProxyChain, action: "toggle" | "copy" | "use" | "diag") {
    setNotice("");
    setError(null);
    try {
      if (action === "use" || action === "diag" || (action === "toggle" && c.enabled === false)) {
        const issue = c.hops.map(hopIssue).find(Boolean);
        if (issue) throw `${issue}\n${t("chain.repairHop")}`;
      }
      if (action === "toggle") await setChainEnabled(c.id, c.enabled === false);
      else if (action === "use") {
        setChecking(c.id);
        const [mix, names, disabled = []] = await useProxyChain(c.id);
        await reload();
        setNotice([t("chain.selected", { name: c.name }), mix && t("chain.autoMix"),
          names.length && t("chain.autoSources", { names: names.join(", ") }),
          disabled.length && t("chain.disabledSources", { names: disabled.join(", ") })].filter(Boolean).join(" · "));
        return;
      } else if (action === "copy") {
        let index = 2;
        while (chains.some(other => other.name === `${c.name.slice(0, 56)} (${index})`)) index++;
        await createChain(`${c.name.slice(0, 56)} (${index})`, c.hops, true);
      } else {
        const inactive = (id: string) => disabledSubs.has(nodeById.get(id)?.subscription_id ?? "");
        const missing = c.hops.some(h => {
          if (h.kind === "node") return inactive(h.node_id);
          const mode = poolById.get(h.pool_id)?.mode;
          return mode?.mode === "subscription" ? disabledSubs.has(mode.subscription_id)
            : mode?.mode === "explicit" && mode.node_ids.every(inactive);
        });
        if (missing) throw new Error(t("chain.needsMix"));
        setDiagFor(c);
        return;
      }
      await reload();
    } catch (e) { setError(String(e)); }
    finally { if (action === "use") setChecking(null); }
  }

  const reload = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [p, c, active, usage, profiles, runtime, references, status] = await Promise.all([
        listPools(), listChains(), listAllNodes(), listChainUsage(), listSubscriptions(), getProxyStatus(), nodeChainRefs(), chainSelectionStatus(),
      ]);
      setRefs(references ?? {});
      setSelection(status);
      setSourceNames(Object.fromEntries(profiles.map(s => [s.id, s.name])));
      const sources = profiles.filter(s => !s.custom_kind && s.source_kind !== "custom");
      const entries = await Promise.all(sources.map(async s =>
        (await listSubscriptionNodes(s.id) ?? []).map(n => ({ ...n, subscription_id: s.id, subscription_name: s.name }))));
      followSession(peekProxyStatus() ?? runtime);
      setDisabledSubs(new Set(sources.filter(s => !s.enabled).map(s => s.id)));
      const n = Array.from(new Map([...entries.flat(), ...active].map(node => [node.id, node])).values());
      setPools(p);
      setChains(c);
      setActiveNodes(active);
      setNodes(n);
      setChainUsage(usage);
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    } finally {
      setLoading(false);
    }
  }, [followSession]);

  useEffect(() => {
    void reload();
  }, [reload]);

  async function onConfirmDelete() {
    if (!confirmDelete) return;
    try {
      if (confirmDelete.kind === "pool") {
        await deletePool(confirmDelete.id);
      } else {
        await deleteChain(confirmDelete.id);
      }
      setConfirmDelete(null);
      await reload();
    } catch (err) {
      setConfirmDelete(null);
      setError(typeof err === "string" ? err : String(err));
    }
  }

  return (
    <ChainRefs.Provider value={refs}>
    <div className="page chain-page">
        <header className="page-header">
          <div>
            <h1>{t("chain.title")}</h1>
            <p className="page-desc">{t("chain.desc")}</p>
          </div>
        </header>

      {notice && <div className="banner ok" role="status">{notice}</div>}
      <section className="chain-section">
        <div className="chain-section-head">
          <h2>{t("chain.poolsHeading")}</h2>
          <GlassButton onClick={() => setPoolEditor({ pool: null })}>
            {t("common.create")}
          </GlassButton>
        </div>
        {loading ? (
          <p className="muted">{t("common.loading")}</p>
        ) : pools.length === 0 ? (
          <p className="muted">{t("chain.noPoolsYet")}</p>
        ) : (
          <div className="card chain-pool-list">
            {pools.map((p, i) => (
              <PoolRow
                key={p.id}
                pool={p}
                nodes={nodes}
                source={p.mode.mode === "subscription" ? sourceNames[p.mode.subscription_id] ?? t("chain.poolModeSubscription") : undefined}
                role={poolRole(p.id)}
                summary={summary(p.id)}
                detail={poolDetail(p.id)}
                optimize={live?.members.some(([id]) => id === p.id) ? optimize(live.chain_id) : undefined}
                usedByChains={poolChainCount.get(p.id) ?? 0}
                flipUp={i >= Math.ceil(pools.length / 2)}
                openMenuId={menuId}
                setOpenMenuId={setMenuId}
                onEdit={() => setPoolEditor({ pool: p })}
                onDelete={() => setConfirmDelete({ kind: "pool", id: p.id, name: p.name })}
              />
            ))}
          </div>
        )}
      </section>

      <section className="chain-section">
        <div className="chain-section-head">
          <h2>{t("chain.chainsHeading")}</h2>
          <GlassButton onClick={() => setChainEditor({ chain: null })}>
            {t("common.create")}
          </GlassButton>
        </div>
        {loading ? (
          <p className="muted">{t("common.loading")}</p>
        ) : chains.length === 0 ? (
          <p className="muted">{t("chain.noChainsYet")}</p>
        ) : (
          <div className="chain-list">
            {chains.map((c, i) => {
              const usageNames = chainUsage[c.id] ?? [];
              const issues = c.hops.map(hopIssue);
              const issue = issues.find(Boolean);
              const title = c.name_manual === false ? c.hops.map(h => hopLabel(h, nodeById, poolById).text).join(" → ") : c.name;
              // One grey line for every chain: "IP · country code · chain latency"
              // (live reading while in use, last reading or "未测" otherwise).
              const inUse = !issue && c.enabled !== false && current === `chain:${c.id}`;
              const subtitle = chainExitLine(c, nodes, pools, nodeById, live?.chain_id === c.id ? live : null, inUse, optimizing, session, t);
              const canOptimize = c.enabled !== false && c.hops.some((h, index) => {
                const policy = h.kind === "pool" && poolById.get(h.pool_id)?.selection;
                return policy && policy.automatic && (index < c.hops.length - 1 || policy.allow_exit);
              });
              return (
                <div key={c.id} className="card chain-card">
                  <div className="chain-card-head">
                    <div className="chain-card-title">
                      <div className="chain-card-name" title={title}>{title}</div>
                      {subtitle && (
                        <div className={`chain-card-members${subtitle.stalled ? " stalled" : ""}`} title={subtitle.full}>
                          <span className="chain-exit">
                            {[
                              subtitle.main && <span key="main" className={`chain-exit-main${subtitle.mainIsIp ? " mono" : ""}`}>{subtitle.main}</span>,
                              subtitle.region && <span key="region" className="chain-exit-region">{subtitle.region}</span>,
                              subtitle.msText && <span key="ms" className={`chain-exit-ms ${latencyClass(subtitle.ms)}`}>{subtitle.msText}</span>,
                              subtitle.state && <span key="state" className="chain-exit-state">{subtitle.state}</span>,
                            ].filter(Boolean).map((part, i) => (
                              <Fragment key={i}>{i > 0 && <span className="chain-exit-sep">{" · "}</span>}{part}</Fragment>
                            ))}
                          </span>
                        </div>
                      )}
                    </div>
                    <span className="chain-card-badges">
                      <span className="chain-row-meta">
                        {t("chain.hopsCount", { n: c.hops.length })}
                      </span>
                      <span className={`chain-card-usage${inUse ? " pill chain-active" : ""}`} title={issue || usageNames.join(" · ")} style={issue ? { color: "var(--danger)" } : undefined}>
                        {issue ? t("chain.invalid") : c.enabled === false ? t("chain.off") : current === `chain:${c.id}` ? t("chain.inUse") : t("chain.on")}
                      </span>
                      <GlassButton className="chain-test" disabled={!!checking || c.enabled === false} title={t("chain.diag")} onClick={() => void act(c, "diag")}>{t("chain.test")}</GlassButton>
                      <GlassButton variant="primary" disabled={!!checking || inUse} title={issue || t("chain.useHint")} onClick={() => void act(c, "use")}>{t(checking === c.id ? "chain.switching" : "chain.use")}</GlassButton>
                      <GlassButton className={c.enabled === false ? "" : "chain-stop"} disabled={!!checking} onClick={() => void act(c, "toggle")}>{t(c.enabled === false ? "chain.turnOn" : "chain.turnOff")}</GlassButton>
                      <RowMenu
                        id={`chain-${c.id}`}
                        openId={menuId}
                        setOpenId={setMenuId}
                        flipUp={i >= Math.ceil(chains.length / 2)}
                        items={[
                          { key: "copy", label: t("chain.clone"), onClick: () => void act(c, "copy") },
                          ...(canOptimize ? [{ key: "opt", label: t("chain.optimize"), onClick: optimize(c.id) }] : []),
                          { key: "text", label: t("chain.copyText"), onClick: () => void navigator.clipboard.writeText(c.hops.map(h => hopLabel(h, nodeById, poolById).text).join(" → ")).catch(e => setError(String(e))) },
                          { key: "yaml", label: t("chain.copyYaml"), onClick: () => setExportId(c.id) },
                          {
                            key: "edit",
                            label: t("common.edit"),
                            onClick: () => setChainEditor({ chain: c }),
                          },
                          {
                            key: "delete",
                            label: t("common.delete"),
                            danger: true,
                            onClick: () =>
                              setConfirmDelete({ kind: "chain", id: c.id, name: c.name }),
                          },
                        ]}
                      />
                    </span>
                  </div>
                  {/* The pipeline IS the card: stations on a rail — entry
                      dot green, exit dot blue, arrows read client →
                      internet; pools marked by the layer glyph. */}
                  <div className="chain-stepper">
                    {c.hops.map((hop, i) => {
                      const stale = Boolean(issues[i]);
                      const text = issues[i] ?? hopLabel(hop, nodeById, poolById).text;
                      const isPool = hop.kind === "pool";
                      const last = i === c.hops.length - 1;
                      const role = i === 0 ? "entry" : last ? "exit" : "mid";
                      return (
                        <div key={i} className={`chain-station${stale ? " stale" : ""}`} title={text}>
                          <span className="chain-station-marker" aria-hidden="true">
                            {/* Ghost rails keep first/last dots centered over
                                their names while the visible rail stays
                                connected edge-to-edge. */}
                            <span className={`chain-rail${i > 0 ? "" : " ghost"}`} />
                            <span className={`chain-station-dot ${role}`} />
                            {last ? (
                              <span className="chain-rail ghost" />
                            ) : (
                              <span className="chain-rail">
                                <span className="chain-rail-arrow" />
                              </span>
                            )}
                          </span>
                          <span className="chain-station-name">
                            {isPool && (
                              <span className="chain-flow-glyph" aria-hidden="true">
                                <PoolGlyph />
                              </span>
                            )}
                            {text}
                          </span>
                          <span className="chain-flow-type">
                            {isPool ? t("chain.pool") : t("rules.pickNode")}
                          </span>
                        </div>
                      );
                    })}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      {poolEditor && (
        <PoolEditorModal
          pool={poolEditor.pool}
          nodes={activeNodes}
          subscriptionNodes={nodes}
          onClose={() => setPoolEditor(null)}
          onSaved={() => {
            setPoolEditor(null);
            void reload();
          }}
        />
      )}
      {chainEditor && (
        <ChainEditorModal
          chain={chainEditor.chain}
          nodes={nodes}
          pools={pools}
          onClose={() => setChainEditor(null)}
          onSaved={() => {
            setChainEditor(null);
            void reload();
          }}
        />
      )}
      {diagFor && <ChainDiagModal chain={diagFor} onClose={() => setDiagFor(null)} onMeasured={fillFromDiag} />}
      {exportId && <ConfirmModal title={t("chain.copyYaml")} message={t("chain.copyWarning")} confirmLabel={t("chain.copyYaml")} onClose={() => setExportId(null)} onConfirm={() => {
        setExportId(null);
        void exportChainYaml(exportId).then(text => navigator.clipboard.writeText(text)).catch(e => setError(String(e)));
      }} />}
      {confirmDelete && (
        <div className="modal-backdrop">
          <div className="modal">
            <header className="modal-header">
              <h2>{t("common.confirm")}</h2>
            </header>
            <div className="modal-body">
              <p>
                {confirmDelete.kind === "pool"
                  ? t("chain.confirmDeletePool", { name: confirmDelete.name })
                  : t("chain.confirmDeleteChain", { name: confirmDelete.name })}
              </p>
            </div>
            <footer className="modal-footer">
              <GlassButton onClick={() => setConfirmDelete(null)}>
                {t("common.cancel")}
              </GlassButton>
              <GlassButton variant="danger" onClick={() => void onConfirmDelete()}>
                {t("common.delete")}
              </GlassButton>
            </footer>
          </div>
        </div>
      )}
      {error && <ErrorModal message={error} onClose={() => setError(null)} />}
    </div>
    </ChainRefs.Provider>
  );
}

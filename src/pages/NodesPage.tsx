import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import {
  generateSingboxConfig,
  getProxyStatus,
  getSettings,
  listAllNodes,
  listChains, nodeChainRefs,
  listCustomConfigNodes,
  listNodeIds,
  onNodeLatencyChanged,
  onProxySnapshot,
  pingNodesLatency,
  setCurrentNode,
  testCustomNodesLatency,
  testNodesLatency,
  toggleFavoriteNode,
  appendClipboardNodes,
  deleteNode,
  deleteNodes,
  getNodeShareUri,
  listDeletedNodes,
  setNodeCoreOverride,
  reorderNodes,
} from "../api";
import { GlassButton } from "../components/GlassButton";
import { GlassSwitch } from "../components/GlassSwitch";
import { ErrorModal } from "../components/ErrorModal";
import { EditNodeModal } from "../components/EditNodeModal";
import { createPortal } from "react-dom";
import { ConfirmModal } from "../components/ConfirmModal";
import { NodeShareModal } from "../components/NodeShareModal";
import { RestoreDeletedNodesModal } from "../components/RestoreDeletedNodesModal";
import { NodeDetailModal } from "../components/NodeDetailModal";
import { ChainRefBadge } from "../components/ChainRefBadge";
import { useI18n } from "../i18n";
import { nodeFeatureBadges, nodeTip } from "../nodeTooltip";
import { chainVirtualNodes, isChainId } from "../chainNode";
import { groupNodes, type GroupBy } from "../nodeGroups";
import { GlassSeg } from "../components/GlassSeg";
import { waitForCoreRestart } from "../coreBusy";
import { useRulesetDragSort } from "../hooks/useRulesetDragSort";
import { useVirtualRange } from "../hooks/useVirtualRange";
import { useVisibleInterval } from "../hooks/useVisibleInterval";
import { filterCustomNodes, applyCustomLatency, sortNodes, type CustomLatencyMap } from "../customNodes";
import { applyProbe, createLatencyResultBuffer, explicitTimeout, failureKind } from "../latencyStream";
import type { AutoSelectMode, ProxyChain, ProxyNode, SortMode, ViewMode } from "../types";

const VIRTUALIZE_AFTER = 200;
const LIST_ROW_HEIGHT = 49;
const GRID_ROW_HEIGHT = 94;
/** Render items kept on each side of a row the locate button scrolls to
 *  while it sits outside the virtualizer's measured window (see withLocated):
 *  enough to cover the viewport plus overscan in both views. */
const LOCATE_CONTEXT_ITEMS = 24;
/** How long the locate outline shows on the row it scrolled to. */
const LOCATE_FLASH_MS = 1600;
/** Backstop for a pending locate (see the locate effects): the virtualizer
 *  normally re-measures a frame or two after the scroll; past this the
 *  override is dropped regardless. */
const LOCATE_SETTLE_MS = 1000;

/** Slim group header band height (px). */
const NODE_GROUP_H = 30;
/** List view column template — shared by the head row and every data row so
 *  they align without relying on native <table> auto-layout (dropped so the
 *  group header row can span full width and grow past a single line).
 *  Columns: lead / name / subscription / proto / host / port / latency. */
const NODE_LIST_COLS =
  "40px minmax(0,1.3fr) minmax(0,0.85fr) 90px minmax(0,1fr) 70px 90px";
/** .node-grid-virtual row gap (10px, tighter than the resting 0.65rem) —
 *  a spanning header row is followed by the gap before the next card row,
 *  so its pitch includes it. */
const GRID_GAP = 10;

/** Cards-per-row in the grid view. Must mirror the .node-grid
 *  grid-template-columns breakpoints in App.css (≤720px → 2, ≤900px → 3,
 *  else 4); the pro window is a fixed 960px so this is 4 in practice. */
function gridColumns() {
  if (window.innerWidth <= 720) return 2;
  if (window.innerWidth <= 900) return 3;
  return 4;
}

/** Flat render items with per-item heights: the virtualizer runs in pixel
 *  space (itemSize=1) and a prefix-offset window maps px → items, which
 *  keeps slim headers + collapsible groups exact. */
/** Group header band — shared shape between the list and grid item unions.
 *  Carries the group's nodes so the header's per-group test buttons can
 *  scope a probe run without a lookup. */
type GroupHeaderItem = {
  type: "group";
  key: string;
  label: string;
  flag?: string;
  count: number;
  nodes: ProxyNode[];
  h: number;
};

type ListItem = GroupHeaderItem | { type: "node"; n: ProxyNode; h: number };
/** Grid items are row-granular: one item = one row of cards carrying the
 *  full row pitch. Charging every card the full row height (the pre-fix
 *  bug) overstated the virtual total ~cols× and the initial window only
 *  rendered a couple of rows past the fold. */
type GridItem = GroupHeaderItem | { type: "row"; nodes: ProxyNode[]; h: number };

/** Slice of the render items that is mounted — see visibleWindow. */
interface ItemWindow {
  first: number;
  last: number;
  top: number;
  bottom: number;
  bottomPad: number;
}

/** One virtualizer's output for the current commit (useVirtualRange). */
type VirtualRange = ReturnType<typeof useVirtualRange>;

/** Index of the item holding a node: list items are one node each, grid
 *  items one row of cards. -1 when the node isn't in the rendered set. */
function locateIndex(items: ListItem[] | GridItem[], id: string): number {
  return items.findIndex((item) =>
    item.type === "node"
      ? item.n.id === id
      : item.type === "row" && item.nodes.some((n) => n.id === id),
  );
}

/** Locate override: while a locate is pending and its row sits outside the
 *  measured window, swap in a small window centred on it. scrollIntoView
 *  needs the row mounted, and a local window beats rendering everything
 *  between the viewport and a distant row. A no-op once the measured
 *  window has caught up with the scroll. */
function withLocated(
  items: ListItem[] | GridItem[],
  offsets: number[],
  win: ItemWindow,
  locateId: string | null,
): ItemWindow {
  const idx = locateId ? locateIndex(items, locateId) : -1;
  if (idx < 0 || (idx >= win.first && idx < win.last)) return win;
  const first = Math.max(0, idx - LOCATE_CONTEXT_ITEMS);
  const last = Math.min(items.length, idx + LOCATE_CONTEXT_ITEMS + 1);
  const total = offsets[items.length] ?? 0;
  const bottom = offsets[last] ?? total;
  return {
    first,
    last,
    top: offsets[first],
    bottom,
    bottomPad: Math.max(0, total - bottom),
  };
}

/** Outline pulse on the row/card the locate button scrolled to. Played on
 *  the element itself (Web Animations, not a class) so a repeated locate
 *  always replays it — a class React drops and re-adds may never be seen
 *  off by the browser. Reduced motion gets the same outline held still. */
/** Reduced motion: the OS preference, or the app's own motion setting
 *  (Settings → 应用 → 界面动效) set to "reduced". */
function appMotionReduced(): boolean {
  if (document.documentElement.dataset.motion === "reduced") return true;
  return !!window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
}

function flashRow(el: HTMLElement) {
  const accent =
    getComputedStyle(el).getPropertyValue("--primary").trim() || "currentColor";
  const ring = `inset 0 0 0 2px ${accent}`;
  const keyframes = appMotionReduced()
    ? [{ boxShadow: ring }, { boxShadow: ring }]
    : [
        { boxShadow: "inset 0 0 0 2px transparent", offset: 0 },
        { boxShadow: ring, offset: 0.1 },
        { boxShadow: "inset 0 0 0 2px transparent", offset: 0.22 },
        { boxShadow: ring, offset: 0.34 },
        { boxShadow: "inset 0 0 0 2px transparent", offset: 1 },
      ];
  el.animate(keyframes, { duration: LOCATE_FLASH_MS, easing: "ease-out" });
}

/** Render latency cell: spinner / ms / timeout / needs-core / dash */
function LatencyDisplay({
  ms,
  latencyAt,
  failure,
  testing,
  unsupported,
  unsupportedLabel,
}: {
  ms?: number | null;
  latencyAt?: number | null;
  failure?: string | null;
  testing: boolean;
  unsupported?: boolean;
  /** Overrides the default "start core" note — e.g. after a ping test the
      QUIC-only note applies instead (the core isn't involved at all). */
  unsupportedLabel?: string;
}) {
  const { t } = useI18n();
  if (testing) {
    return <span className="lat-spinner" aria-label={t("nodes.testingAria")} />;
  }
  if (unsupported) {
    const label = unsupportedLabel ?? t("nodes.latencyNeedsCore");
    // No title here (text is its own explanation) — hovering the latency
    // cell falls through to the row/card node hover card.
    return <span className="lat lat-none">{label}</span>;
  }
  if (ms != null && ms >= 0) {
    return (
      <span className={`lat ${latencyClass(ms)}`}>{ms}ms</span>
    );
  }
  // tested but no value → timeout
  if (latencyAt != null) {
    return <span className="lat lat-timeout">{failure === "timeout" ? "timeout" : t("nodes.probeFailed")}</span>;
  }
  return <span className="lat lat-none">—</span>;
}

function latencyClass(ms?: number | null) {
  if (ms == null || ms < 0) return "lat-none";
  if (ms < 200) return "lat-good";
  if (ms < 300) return "lat-ok";
  return "lat-slow";
}

export function NodesPage() {
  const { t, locale } = useI18n();
  const [nodes, setNodes] = useState<ProxyNode[]>([]);
  const [currentId, setCurrentId] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [loading, setLoading] = useState(true);
  const [total, setTotal] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [autoSelect, setAutoSelect] = useState<AutoSelectMode>("off");
  // Manual click in kernel-auto mode: urltest → selector rebuild restarts the core.
  const [switching, setSwitching] = useState(false);
  const [viewMode, setViewMode] = useState<ViewMode>(() => {
    return (localStorage.getItem("nodes.viewMode") as ViewMode) || "list";
  });
  const [sortMode, setSortMode] = useState<SortMode>(() => {
    return (localStorage.getItem("nodes.sortMode") as SortMode) || "default";
  });
  // "Show favorites only" — persisted like viewMode.
  const [showFavoritesOnly, setShowFavoritesOnly] = useState<boolean>(
    () => localStorage.getItem("nodes.favoritesOnly") === "1",
  );
  // Node card ⋮ action menu: id of the node whose menu is open, or null.
  const [contextPoint, setContextPoint] = useState({ x: 0, y: 0 });
  const [menuId, setMenuId] = useState<string | null>(null);
  const contextNode = viewMode === "list" && menuId ? nodes.find(n => n.id === menuId) : null;
  useLayoutEffect(() => {
    if (!contextNode) return;
    const menu = document.querySelector<HTMLElement>(".node-context-menu");
    if (!menu) return;
    const rect = menu.getBoundingClientRect();
    menu.style.left = `${Math.max(4, Math.min(contextPoint.x, window.innerWidth - rect.width - 4))}px`;
    menu.style.top = `${Math.max(4, Math.min(contextPoint.y, window.innerHeight - rect.height - 4))}px`;
  }, [contextNode, contextPoint]);
  // Node-detail modal: the full node object (list payloads already carry
  // protocol parameters — see ListedNode's serde-flattened ProxyNode).
  const [detailNode, setDetailNode] = useState<ProxyNode | null>(null);
  // Parameter-edit modal (⋮ 编辑节点). Store-backed nodes only — custom
  // runtime nodes are parsed on demand from a raw config body.
  const [editNode, setEditNode] = useState<ProxyNode | null>(null);
  // ⋮ 删除节点 confirmation target; ⋮ 分享 modal target; ⋮ menu "Restore
  // deleted nodes" dialog. All store-backed nodes only (custom mode is
  // read-only: its nodes are parsed from the user's own config).
  const [refs, setRefs] = useState<Record<string, string[]>>({});
  const affected = (ids: string[]) => [...new Set(ids.flatMap(id => refs[id] ?? []))];
  function warning(ids: string[]) {
    const n = affected(ids).length;
    return n ? `\n\n${t("chain.refWarning", { n })}` : "";
  }
  const [deleteTarget, setDeleteTarget] = useState<ProxyNode | null>(null);
  const [shareNode, setShareNode] = useState<ProxyNode | null>(null);
  const [restoreOpen, setRestoreOpen] = useState(false);
  const [deletedCount, setDeletedCount] = useState(0);
  // Short-lived outcome line (original `.banner.ok`), e.g. paste result.
  const [notice, setNotice] = useState<string | null>(null);

  const [customRuntime, setCustomRuntime] = useState(false);
  // Session-only latency results for custom-mode nodes (not persisted backend-side).
  const [customLatency, setCustomLatency] = useState<CustomLatencyMap>(new Map());
  const [testing, setTesting] = useState(false);
  const [testingIds, setTestingIds] = useState<Set<string>>(new Set());
  // Key of the group a scoped (per-group header button) test is running for;
  // null = the run, if any, came from the toolbar and covers every group.
  const [testingGroupKey, setTestingGroupKey] = useState<string | null>(null);
  // Which probe the current/last run used — "real" rides the kernel's proxy
  // path, "ping" is direct TCP; drives button labels and the unsupported note.
  const [testKind, setTestKind] = useState<"real" | "ping">("real");
  // Node ids whose last test used method "unsupported" (UDP-only protocol,
  // core not running) — shown as "start core to test" instead of "timeout".
  const [unsupportedIds, setUnsupportedIds] = useState<Set<string>>(new Set());
  // Protocols delegated to a sidecar core (from settings, protocol → core) —
  // surfaced as a small badge so the egress path is visible per node.
  const [delegatedCores, setDelegatedCores] = useState<Map<string, string>>(
    new Map(),
  );
  // Per-node core choices (settings.node_core_overrides, node id → core) and
  // whether delegation can apply at all (multi-core on, sing-box main core,
  // generated config). A choice made while it cannot apply is kept.
  const [coreOverrides, setCoreOverrides] = useState<Map<string, string>>(new Map());
  const [delegationOn, setDelegationOn] = useState(false);
  // "Locate current node" (toolbar): the node to scroll to, from the click
  // until the virtualizer has re-measured at the new scroll position (see
  // the locate effects below). The tick makes every click its own request,
  // even for the same node while an earlier one is still pending.
  const [locateId, setLocateId] = useState<string | null>(null);
  const [locateTick, setLocateTick] = useState(0);
  const flashedTickRef = useRef(-1);
  // Tick of the latest click (the settle timer must not end a newer locate),
  // what the last locate scroll did (see step 2), and that timer.
  const locateTickRef = useRef(0);
  const locateScrollRef = useRef<{ moved: boolean; px: VirtualRange | null }>({
    moved: false,
    px: null,
  });
  const locateTimerRef = useRef(0);
  const pageRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => () => window.clearTimeout(locateTimerRef.current), []);
  // Batch-test streaming: the rAF buffer between channel messages and state
  // (see latencyStream.ts); stopped on unmount so no flush lands post-dismount.
  const latencyBufferRef = useRef<ReturnType<
    typeof createLatencyResultBuffer
  > | null>(null);
  useEffect(
    () => () => latencyBufferRef.current?.stop(),
    [],
  );

  // The same snapshots carry the node in use: smart switch and kernel
  // auto-select move it without this page reloading, so the row marker
  // follows the status rather than the mount-time settings read. A status
  // requested just before a click lands can still name the previous node —
  // while a pick is in flight the marker stays with the optimistic value.
  useEffect(
    () =>
      onProxySnapshot((status) => {
        if (!busyId && !switching) setCurrentId(status.current_node_id ?? null);
      }),
    [busyId, switching],
  );
  // Nothing else polls the status while this page is up (the dashboard is
  // unmounted), so ask for fresh snapshots ourselves while visible.
  useVisibleInterval(
    () => getProxyStatus().catch(() => undefined),
    3000,
  );

  // Live latency pushes: probe writes accepted by the store (manual batch
  // tests elsewhere, smart-switch patrol/scan) arrive as events — rows stay
  // warm without a reload. Guarded by tested_at so an older push never
  // rolls back a fresher streaming result; custom-mode nodes live outside
  // the store and never receive events.
  useEffect(() => {
    if (customRuntime) return;
    return onNodeLatencyChanged((change) => {
      setNodes((prev) => {
        const idx = prev.findIndex((n) => n.id === change.id);
        if (idx < 0) return prev;
        const n = prev[idx];
        if (
          change.latency_at != null &&
          n.latency_at != null &&
          change.latency_at < n.latency_at
        ) {
          return prev;
        }
        const next = [...prev];
        next[idx] = {
          ...n,
          latency_ms: change.latency_ms,
          latency_at: change.latency_at ?? n.latency_at,
          latency_method: change.method,
          latency_error: change.error,
        };
        // Same live re-sort as the streaming path so latency-sort mode
        // follows the fresh numbers immediately.
        return sortMode === "latency" ? sortNodes(next, sortMode) : next;
      });
    });
  }, [customRuntime, sortMode]);

  // Grouping: default (flat) / subscription / protocol / country, persisted
  // like viewMode. v2 key: the first iteration persisted "sub" as its
  // default — the feature is unreleased, so bump the key to let every
  // profile start on the new "default = flat" preference.
  const [groupBy, setGroupBy] = useState<GroupBy>(
    () =>
      (localStorage.getItem("nodes.groupBy.v2") as GroupBy | null) || "none",
  );
  useEffect(() => {
    localStorage.setItem("nodes.groupBy.v2", groupBy);
  }, [groupBy]);

  // Grid column count follows the CSS breakpoints (see gridColumns); kept
  // as state so a resize re-chunks the virtual row items.
  const [gridCols, setGridCols] = useState(gridColumns);
  useEffect(() => {
    const update = () => setGridCols(gridColumns());
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, []);

  const reload = useCallback(async () => {
    setError(null);
    try {
      const settings = await getSettings();
      // Hidden (deleted) nodes decide whether the toolbar offers restoring.
      if (!(settings.runtime_source ?? "generated").startsWith("singbox:")) {
        listDeletedNodes()
          .then((list) => setDeletedCount(list.length))
          .catch(() => setDeletedCount(0));
      } else {
        setDeletedCount(0);
      }
      const custom = (settings.runtime_source ?? "generated").startsWith("singbox:");
      setCustomRuntime(custom);
      setCurrentId(settings.current_node_id ?? null);
      setAutoSelect((settings.auto_select as AutoSelectMode) ?? "off");
      setDelegatedCores(
        settings.multi_core_enabled
          ? new Map(
              (settings.protocol_cores ?? []).map((e) => [
                e.protocol,
                e.core,
              ]),
            )
          : new Map(),
      );
      setCoreOverrides(new Map(Object.entries(settings.node_core_overrides ?? {})));
      setDelegationOn(
        !!settings.multi_core_enabled &&
          (settings.core_type ?? "singbox") === "singbox" &&
          !custom,
      );
      // Always load the full node set — grouping needs to see everything to
      // classify correctly, and pagination made "load more" ambiguous once
      // grouped (unclear which group new items would land in).
      // Chains the running core can route through appear as virtual rows
      // at the top of the list (see chainNode.ts); elsewhere they are hidden.
      const singboxGenerated =
        !custom && (settings.core_type ?? "singbox") === "singbox";
      const [all, chains, references] = await Promise.all([
        custom
          ? applyCustomLatency(await listCustomConfigNodes(), customLatency)
          : listAllNodes(),
        singboxGenerated ? listChains().catch(() => []) : Promise.resolve([] as ProxyChain[]),
        custom ? {} : nodeChainRefs(),
      ]);
      setRefs(references ?? {});
      const withChains: ProxyNode[] = singboxGenerated
        ? [...chainVirtualNodes(chains ?? []), ...all]
        : all;
      const filtered = filterCustomNodes(withChains, query, sortMode, 0, Number.MAX_SAFE_INTEGER);
      setNodes(filtered.nodes);
      setTotal(filtered.total);
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    } finally {
      setLoading(false);
    }
  }, [query, sortMode, customLatency]);

  useEffect(() => {
    setLoading(true);
    const timer = window.setTimeout(() => void reload(), 150);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query, sortMode]);

  useEffect(() => {
    localStorage.setItem("nodes.viewMode", viewMode);
  }, [viewMode]);

  useEffect(() => {
    localStorage.setItem("nodes.sortMode", sortMode);
  }, [sortMode]);

  useEffect(() => {
    localStorage.setItem("nodes.favoritesOnly", showFavoritesOnly ? "1" : "0");
  }, [showFavoritesOnly]);

  const displayed = useMemo(
    () => (showFavoritesOnly ? nodes.filter((n) => n.favorite) : nodes),
    [nodes, showFavoritesOnly],
  );

  // Flat render items: slim collapsible group headers interleave with
  // nodes; each item carries its own height (headers are slimmer than
  // rows) and the virtualizer runs in pixel space over prefix offsets.
  // Toolbar ⋮ menu; batch-delete confirmation target (timed-out nodes, or
  // the nodes matching the current search — both permanent, same as ⋮ 删除).
  const [toolMenu, setToolMenu] = useState(false);
  const [batchTarget, setBatchTarget] = useState<{ ids: string[]; kind: "timeout" | "failure" | "search"; unknown?: number } | null>(
    null,
  );
  // Failed and timed-out probes are separate bulk actions.
  // "searched" needs a query so the item never wipes every node by accident.
  const { failedIds, unknownCount } = useMemo(() => {
    const failedIds: string[] = [];
    let unknownCount = 0;
    for (const node of nodes) {
      if (isChainId(node.id) || (!node.latency_method && unsupportedIds.has(node.id))) continue;
      const kind = failureKind(node);
      if (kind) failedIds.push(node.id);
      if (kind === "unknown") unknownCount++;
    }
    return { failedIds, unknownCount };
  }, [nodes, unsupportedIds]);
  const timedOutIds = useMemo(
    () =>
      nodes
        .filter(
          (n) =>
            !isChainId(n.id) &&
            explicitTimeout(n),
        )
        .map((n) => n.id),
    [nodes],
  );
  const searchedIds = useMemo(
    () =>
      query.trim()
        ? displayed.filter((n) => !unsupportedIds.has(n.id) && !isChainId(n.id)).map((n) => n.id)
        : [],
    [query, displayed, unsupportedIds],
  );
  const groups = useMemo(
    () =>
      groupNodes(displayed, groupBy, locale, {
        other: t("nodes.groupOther"),
        noSub: t("nodes.groupNoSub"),
      }),
    [displayed, groupBy, locale, t],
  );

  // Collapsed group keys, persisted per grouping dimension (keys from one
  // dimension aren't meaningful in another). Default is every group
  // expanded; the user's last collapse state is restored on return.
  function collapsedStorageKey(by: GroupBy) {
    return `nodes.collapsedGroups.${by}`;
  }
  function loadCollapsed(by: GroupBy): Set<string> {
    if (by === "none") return new Set();
    try {
      const raw = localStorage.getItem(collapsedStorageKey(by));
      return raw ? new Set(JSON.parse(raw) as string[]) : new Set();
    } catch {
      return new Set();
    }
  }
  const [collapsedGroups, setCollapsedGroups] = useState<Set<string>>(() =>
    loadCollapsed(groupBy),
  );
  // Reload persisted state when the dimension changes (keys don't carry over).
  const prevGroupByRef = useRef<GroupBy>(groupBy);
  useEffect(() => {
    if (prevGroupByRef.current === groupBy) return;
    prevGroupByRef.current = groupBy;
    setCollapsedGroups(loadCollapsed(groupBy));
  }, [groupBy]);
  useEffect(() => {
    if (groupBy === "none") return;
    localStorage.setItem(
      collapsedStorageKey(groupBy),
      JSON.stringify([...collapsedGroups]),
    );
  }, [groupBy, collapsedGroups]);
  function toggleGroup(key: string) {
    setCollapsedGroups((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }
  function collapseAll() {
    setCollapsedGroups(new Set(groups.map((g) => g.key)));
  }
  function expandAll() {
    setCollapsedGroups(new Set());
  }

  const listItems = useMemo(() => {
    const out: ListItem[] = [];
    if (groups.length === 0) {
      for (const n of displayed) out.push({ type: "node", n, h: LIST_ROW_HEIGHT });
      return out;
    }
    for (const g of groups) {
      const open = !collapsedGroups.has(g.key);
      out.push({
        type: "group",
        key: g.key,
        label: g.label,
        flag: g.flag,
        count: g.nodes.length,
        nodes: g.nodes,
        h: NODE_GROUP_H,
      });
      if (open) {
        for (const n of g.nodes)
          out.push({ type: "node", n, h: LIST_ROW_HEIGHT });
      }
    }
    return out;
  }, [groups, displayed, collapsedGroups]);

  const gridItems = useMemo(() => {
    const out: GridItem[] = [];
    const pushRows = (list: ProxyNode[]) => {
      for (let i = 0; i < list.length; i += gridCols) {
        out.push({
          type: "row",
          nodes: list.slice(i, i + gridCols),
          h: GRID_ROW_HEIGHT,
        });
      }
    };
    if (groups.length === 0) {
      pushRows(displayed);
      return out;
    }
    for (const g of groups) {
      const open = !collapsedGroups.has(g.key);
      // Header pitch includes the row gap that follows the band.
      out.push({
        type: "group",
        key: g.key,
        label: g.label,
        flag: g.flag,
        count: g.nodes.length,
        nodes: g.nodes,
        h: NODE_GROUP_H + GRID_GAP,
      });
      if (open) pushRows(g.nodes);
    }
    return out;
  }, [groups, displayed, collapsedGroups, gridCols]);

  const virtualized = displayed.length > VIRTUALIZE_AFTER;

  // Pixel-space virtualization: itemSize=1 turns the hook into a px window
  // over the prefix-offset items (slim headers ≠ node rows, and collapse
  // changes counts dynamically — both need per-item offsets).
  function offsetsOf(items: { h: number }[]): number[] {
    const o = new Array<number>(items.length + 1);
    o[0] = 0;
    for (let i = 0; i < items.length; i++) o[i + 1] = o[i] + items[i].h;
    return o;
  }
  function visibleWindow<T extends { h: number }>(
    items: T[],
    offsets: number[],
    startPx: number,
    endPx: number,
  ): ItemWindow {
    let lo = 0;
    let hi = items.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (offsets[mid + 1] <= startPx) lo = mid + 1;
      else hi = mid;
    }
    const first = lo;
    let last = first;
    while (last < items.length && offsets[last] < endPx) last++;
    const total = offsets[items.length] ?? 0;
    const bottom = offsets[last] ?? total;
    return {
      first,
      last,
      top: offsets[first],
      bottom,
      bottomPad: Math.max(0, total - bottom),
    };
  }

  const listOffsets = useMemo(() => offsetsOf(listItems), [listItems]);
  const gridOffsets = useMemo(() => offsetsOf(gridItems), [gridItems]);
  const listPx = useVirtualRange({
    itemCount: Math.max(1, listOffsets[listOffsets.length - 1]),
    itemSize: 1,
    enabled: virtualized,
    overscanRows: 400,
  });
  const gridPx = useVirtualRange({
    itemCount: Math.max(1, gridOffsets[gridOffsets.length - 1]),
    itemSize: 1,
    enabled: virtualized,
    overscanRows: 400,
  });
  // `…WinMeasured` is the virtualizer's window; `…Win` is what gets
  // rendered — that one, or the locate override while a pending locate
  // points outside it.
  const listWinMeasured = useMemo(
    () =>
      visibleWindow(
        listItems,
        listOffsets,
        Math.max(0, listPx.start),
        Math.min(listPx.end, listOffsets[listOffsets.length - 1] ?? 0),
      ),
    [listItems, listOffsets, listPx],
  );
  const gridWinMeasured = useMemo(
    () =>
      visibleWindow(
        gridItems,
        gridOffsets,
        Math.max(0, gridPx.start),
        Math.min(gridPx.end, gridOffsets[gridOffsets.length - 1] ?? 0),
      ),
    [gridItems, gridOffsets, gridPx],
  );
  const listWin = useMemo(
    () =>
      virtualized
        ? withLocated(listItems, listOffsets, listWinMeasured, locateId)
        : listWinMeasured,
    [virtualized, listItems, listOffsets, listWinMeasured, locateId],
  );
  const gridWin = useMemo(
    () =>
      virtualized
        ? withLocated(gridItems, gridOffsets, gridWinMeasured, locateId)
        : gridWinMeasured,
    [virtualized, gridItems, gridOffsets, gridWinMeasured, locateId],
  );
  // Drag-and-drop order of the plain, ungrouped list in "default" sort.
  // Only the rows currently rendered (the virtual window) take part; the
  // saved order is the whole list's, so rows outside the window keep their
  // slots (see storage::node_order::merge_order).
  const dragSortable =
    !customRuntime && sortMode === "default" && groupBy === "none" && !showFavoritesOnly && !query.trim();
  const dragItems = useMemo(
    () =>
      dragSortable
        ? listItems
            .slice(listWin.first, listWin.last)
            .flatMap((i) => (i.type === "node" && !isChainId(i.n.id) ? [i.n] : []))
        : [],
    // listItems/listWin are derived from the same commit; see useVirtualRange.
    [dragSortable, listWin.first, listWin.last, listItems],
  );
  const { drag, onItemPointerDown } = useRulesetDragSort<ProxyNode>({
    items: dragItems,
    onReorder: (next, startIds) => {
      if (next.map((n) => n.id).join("\0") === startIds.join("\0")) return;
      void reorderNodes(next.map((n) => n.id)).then(
        () => void reload(),
        (e) => setError(String(e)),
      );
    },
  });
  // The virtualizer outputs of the current commit, for the locate effects
  // (step 1 reads them at layout-effect time, step 2 compares identities).
  const latestPxRef = useRef<{ list: VirtualRange; grid: VirtualRange } | null>(
    null,
  );
  latestPxRef.current = { list: listPx, grid: gridPx };

  // Locate, step 1: runs after every commit while a locate is pending, until
  // it has acted once for this click. Once the target is part of the rendered
  // set, it opens the group if it was collapsed, then scrolls the row to the
  // middle of the viewport and flashes it. The row may only be mounted a few
  // commits after the click — the filter reset re-queries the list, a
  // distant row waits for the override window — so earlier runs just return
  // and the effect comes back on the next commit.
  useLayoutEffect(() => {
    if (!locateId || loading) return;
    if (flashedTickRef.current === locateTick) return;
    const items = viewMode === "list" ? listItems : gridItems;
    const group = groups.find((g) => g.nodes.some((n) => n.id === locateId));
    if (group && collapsedGroups.has(group.key)) {
      toggleGroup(group.key);
      return;
    }
    if (locateIndex(items, locateId) < 0) {
      setLocateId(null);
      setError(t("nodes.locateNotFound"));
      return;
    }
    const row = pageRef.current?.querySelector<HTMLElement>(
      `[data-node-id="${CSS.escape(locateId)}"]`,
    );
    if (!row) return;
    flashedTickRef.current = locateTick;

    // What this scroll did, for step 2. `.main` is the scroller the
    // virtualizer listens to (useVirtualRange's default).
    const scroller = row.closest<HTMLElement>(".main");
    const before = scroller?.scrollTop ?? 0;
    row.scrollIntoView({ block: "center" });
    locateScrollRef.current = {
      moved: (scroller?.scrollTop ?? 0) !== before,
      px: latestPxRef.current?.[viewMode] ?? null,
    };
    flashRow(row);

    // Backstop: the virtualizer does not always deliver a fresh measurement
    // after a scroll (its listeners are not re-armed by a view switch, and
    // rAF is suspended while the window is hidden). A pending locate holds
    // the override, which must not outlive the scroll by much.
    const tick = locateTick;
    window.clearTimeout(locateTimerRef.current);
    locateTimerRef.current = window.setTimeout(() => {
      if (locateTickRef.current === tick) setLocateId(null);
    }, LOCATE_SETTLE_MS);
  }, [
    locateId,
    locateTick,
    loading,
    viewMode,
    listItems,
    gridItems,
    groups,
    collapsedGroups,
    t,
  ]);

  // Locate, step 2: drop the pending locate once the virtualizer's measured
  // window contains the row. Until then the override is what keeps it
  // mounted at the new scroll position. Only a measurement taken after the
  // scroll counts: the commit that scrolled may still carry the hook's
  // unmeasured placeholder (it reports the whole list until its layout
  // effect measures — right after the list turns virtualized, i.e. on every
  // locate out of a small filtered set), and dropping the override on that
  // blanked the viewport for the frame until the real measurement landed.
  useEffect(() => {
    if (!locateId) return;
    const items = viewMode === "list" ? listItems : gridItems;
    const win = viewMode === "list" ? listWinMeasured : gridWinMeasured;
    const idx = locateIndex(items, locateId);
    if (idx < 0 || idx < win.first || idx >= win.last) return;
    const scroll = locateScrollRef.current;
    if (
      virtualized &&
      scroll.moved &&
      scroll.px === latestPxRef.current?.[viewMode]
    ) {
      return;
    }
    setLocateId(null);
  }, [locateId, viewMode, virtualized, listItems, gridItems, listWinMeasured, gridWinMeasured]);

  async function onSelect(id: string) {
    if (busyId || switching) return;
    setBusyId(id);
    setError(null);
    try {
      const leavingKernel = autoSelect === "kernel";
      const selected = await setCurrentNode(id);
      setCurrentId(selected?.current_node_id ?? id);
      if (isChainId(id) || isChainId(currentId)) await reload();
      setAutoSelect("off");
      // Running: Clash API hot-switch — UI selection is enough feedback.
      // Stopped: write active.json so next start uses the new node.
      const status = await getProxyStatus().catch(() => null);
      if (!status?.running) {
        await generateSingboxConfig();
      } else if (leavingKernel) {
        // Main group rebuilds urltest → selector: hold the busy feedback
        // until the core restart finishes.
        setSwitching(true);
        await waitForCoreRestart();
      }
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    } finally {
      setSwitching(false);
      setBusyId(null);
    }
  }

  /** Companion core this node is shown as delegated to: the node's own
   *  choice first (`singbox` = native, hides the badge), else the
   *  protocol table. Mirrors runtime::delegated_core_for. */
  function effectiveSidecar(n: ProxyNode): "xray" | "mihomo" | null {
    if (!delegationOn) return null;
    const own = coreOverrides.get(n.id);
    if (own === "singbox") return null;
    if (own === "xray" || own === "mihomo") return own;
    const byProtocol = delegatedCores.get(n.protocol);
    return byProtocol === "xray" || byProtocol === "mihomo" ? byProtocol : null;
  }

  /** Node ⋮ → 使用内核: save the choice (kept even when delegation is
   *  off; it applies once multi-core is on under the sing-box core). */
  async function onPickNodeCore(id: string, core: string | null) {
    setMenuId(null);
    try {
      await setNodeCoreOverride(id, core);
      await reload();
    } catch (e) {
      setError(String(e));
    }
  }

  /** Toolbar "locate current node": scroll the row of the node in use to
   *  the middle of the list and flash it (see the locate effects). Asks the
   *  backend which node that is right now — smart switch / kernel
   *  auto-select move it without a reload — and drops the search and
   *  favorites filters so the row is in the displayed set. */
  /** Toolbar "Paste nodes": read share links from the clipboard and append
   * them to the current profile (see append_clipboard_nodes). */
  async function onPasteNodes() {
    let text = "";
    try {
      text = await navigator.clipboard.readText();
    } catch {
      setError(t("nodes.pasteEmpty"));
      return;
    }
    if (!text.trim()) {
      setError(t("nodes.pasteEmpty"));
      return;
    }
    try {
      const result = await appendClipboardNodes(text);
      await reload();
      // Outcome through the original success banner, briefly.
      setNotice(t("nodes.pasteDone", { n: result.node_count, skipped: result.skipped_count }));
      window.setTimeout(() => setNotice(null), 2500);
    } catch (e) {
      setError(t("nodes.pasteFailed") + ": " + String(e));
    }
  }

  /** Keyboard fallback for the drag sort: move one row up/down a slot. */
  async function moveNodeBy(id: string, dir: -1 | 1) {
    const ids = dragItems.map((n) => n.id);
    const from = ids.indexOf(id);
    const to = from + dir;
    if (from < 0 || to < 0 || to >= ids.length) return;
    const next = [...ids];
    next.splice(from, 1);
    next.splice(to, 0, id);
    try {
      await reorderNodes(next);
      await reload();
    } catch (e) {
      setError(String(e));
    }
  }

  async function onLocateCurrent() {
    setError(null);
    let id = currentId;
    try {
      const status = await getProxyStatus();
      id = status.current_node_id ?? id;
      setCurrentId(status.current_node_id ?? null);
    } catch {
      /* status unavailable — fall back to the last known id */
    }
    if (!id) {
      setError(t("nodes.locateNone"));
      return;
    }
    // Clearing the search re-queries the backend (reload): hold the locate
    // until that has landed. The favorites filter is client-side — it lifts
    // in the same render, no guard needed.
    if (query !== "") {
      setQuery("");
      setLoading(true);
    }
    setShowFavoritesOnly(false);
    const tick = locateTick + 1;
    locateTickRef.current = tick;
    setLocateTick(tick);
    setLocateId(id);
  }

  async function onTest(kind: "real" | "ping") {
    if (testing || displayed.length === 0) return;
    // Ids in current display order — the backend launches probes (and
    // streams results back) top to bottom of the list as shown. Custom mode
    // probes the extracted (unsaved) nodes as a whole — ids come from the
    // loaded list because they are not in the node store.
    const ids = customRuntime ? nodes.map((n) => n.id) : await listNodeIds(query, sortMode);
    await runBatchTest(kind, ids, null);
  }

  /** Per-group header buttons: the same batch body scoped to one group's
   *  node ids. Store-backed runs only — custom-mode extracted nodes can't
   *  be addressed by id (the buttons are hidden there). */
  async function onTestGroup(kind: "real" | "ping", group: GroupHeaderItem) {
    if (testing || group.nodes.length === 0) return;
    await runBatchTest(
      kind,
      group.nodes.map((n) => n.id),
      group.key,
    );
  }

  /** Batch-run body shared by the toolbar (all displayed nodes) and the
   *  per-group header buttons (one group's ids). groupKey is null for the
   *  toolbar run — a group header only spins for its own scoped run. */
  async function runBatchTest(
    kind: "real" | "ping",
    ids: string[],
    groupKey: string | null,
  ) {
    setTesting(true);
    setTestKind(kind);
    if (groupKey !== null) setTestingGroupKey(groupKey);
    setError(null);
    const idSet = new Set(ids);
    setTestingIds(idSet);


    // Per-node streaming: the backend pushes each result over an IPC channel
    // the moment its probe completes; the buffer applies them per animation
    // frame (see latencyStream.ts).
    const buffer = createLatencyResultBuffer((batch) => {
      setUnsupportedIds((prev) => {
        const next = new Set(prev);
        for (const r of batch.values())
          if (r.method === "unsupported") next.add(r.id);
        return next;
      });
      if (customRuntime) {
        // Session-only — remember results across filter / sort / page reloads.
        setCustomLatency((prev) => {
          const next = new Map(prev);
          for (const [id, r] of batch) {
            next.set(id, { ms: r.latency_ms ?? null, at: r.tested_at });
          }
          return next;
        });
      }
      // Retire the finished spinners as their results land.
      setTestingIds((prev) => {
        const next = new Set(prev);
        for (const id of batch.keys()) next.delete(id);
        return next;
      });
      setNodes((prev) => {
        const next = prev.map((n) => {
          const r = batch.get(n.id);
          if (!r) return n;
          return applyProbe(n, r);
        });
        // Re-sort in place as results stream in so the latency sort mode
        // moves faster nodes to the top live, not just after reload.
        return sortMode === "latency" ? sortNodes(next, sortMode) : next;
      });
    });
    latencyBufferRef.current = buffer;

    try {
      // Custom mode can't map into the running config, so both probes are
      // the same direct-TCP path there (group runs never reach this — their
      // extracted nodes can't be addressed by id).
      const batch = customRuntime
        ? await testCustomNodesLatency(3000, buffer.push)
        : kind === "ping"
          ? await pingNodesLatency(ids, 3000, buffer.push)
          : await testNodesLatency(ids, 3000, buffer.push);
      buffer.flushNow();
      setUnsupportedIds((prev) => {
        // This run's ids start fresh (a re-test clears stale marks), then
        // unsupported results are re-added — a group-scoped run leaves
        // other groups' marks untouched.
        const next = new Set(prev);
        for (const id of idSet) next.delete(id);
        for (const r of batch.results)
          if (r.method === "unsupported") next.add(r.id);
        return next;
      });
    } catch (e) {
      buffer.flushNow();
      setError(typeof e === "string" ? e : String(e));
      if (!customRuntime) await reload();
    } finally {
      setTesting(false);
      setTestingIds(new Set());
      setTestingGroupKey(null);
      // Custom results are session-only — keep the merged values instead of
      // re-reading the latency-less extracted list.
      if (!customRuntime) await reload();
    }
  }

  // After a ping run, "unsupported" means QUIC-only (unpingable), not "core
  // stopped" — swap the cell note accordingly.
  const pingNote = testKind === "ping" ? t("nodes.pingUnsupported") : undefined;

  // Click-test mode: probe one node with the real-latency path (Clash delay
  // API through the core; TCP fallback when the core is stopped). The backend
  // persists the result, same as the batch run.
  async function onTestOne(id: string) {
    if (testing || testingIds.size > 0 || busyId || switching) return;
    setTestKind("real");
    setError(null);
    setTestingIds(new Set([id]));
    try {
      const batch = await testNodesLatency([id], 3000);
      const r = batch.results.find((x) => x.id === id);
      setUnsupportedIds((prev) => {
        const next = new Set(prev);
        if (r?.method === "unsupported") next.add(id);
        else next.delete(id);
        return next;
      });
      if (r) {
        setNodes((prev) => {
          const next = prev.map((n) =>
            n.id === id
              ? applyProbe(n, r)
              : n,
          );
          return sortMode === "latency" ? sortNodes(next, sortMode) : next;
        });
      }
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    } finally {
      setTestingIds((prev) => {
        const next = new Set(prev);
        next.delete(id);
        return next;
      });
    }
  }

  // Optimistic favorite toggle: flip local state immediately, then confirm
  // with the backend. Reverts on failure (e.g. node no longer in the store).
  async function toggleFavorite(id: string) {
    const prevValue = nodes.find((n) => n.id === id)?.favorite ?? false;
    setNodes((prev) =>
      prev.map((n) => (n.id === id ? { ...n, favorite: !prevValue } : n)),
    );
    try {
      const next = await toggleFavoriteNode(id);
      setNodes((prev) =>
        prev.map((n) => (n.id === id ? { ...n, favorite: next } : n)),
      );
    } catch (e) {
      setNodes((prev) =>
        prev.map((n) => (n.id === id ? { ...n, favorite: prevValue } : n)),
      );
      setError(typeof e === "string" ? e : String(e));
    }
  }

  // Dismiss the ⋮ menu on outside click / Escape — same pattern as the
  // subscription card's action menu (ConfigPage's data-sub-menu guard).
  useEffect(() => {
    if (!menuId) return;
    function onDocPointerDown(e: PointerEvent) {
      const t = e.target as HTMLElement | null;
      if (t?.closest?.("[data-node-menu]")) return;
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
  // Same dismissal for the toolbar ⋮ menu.
  useEffect(() => {
    if (!toolMenu) return;
    function onDocPointerDown(e: PointerEvent) {
      const t = e.target as HTMLElement | null;
      if (t?.closest?.("[data-node-toolbar-menu]")) return;
      setToolMenu(false);
    }
    function onKey(e: KeyboardEvent) {
      if (e.key === "Escape") setToolMenu(false);
    }
    document.addEventListener("pointerdown", onDocPointerDown, true);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onDocPointerDown, true);
      document.removeEventListener("keydown", onKey);
    };
  }, [toolMenu]);

  /** Batch delete (toolbar ⋮): one call, the backend validates the whole
   *  list before changing anything. */
  async function onDeleteBatch(ids: string[], kind: "timeout" | "failure" | "search") {
    try {
      const n = await deleteNodes(ids, kind === "timeout", kind === "failure", affected(ids));
      await reload();
      setNotice(t("nodes.deleteBatchDone", { n }));
      window.setTimeout(() => setNotice(null), 2500);
    } catch (e) {
      setError(t("nodes.deleteFailed") + ": " + String(e));
    }
  }

  /** Node card ⋮ action menu: ping / real-latency test the single node.
   *  Favoriting has its own heart icon next to the menu trigger, so it's
   *  not duplicated here. Same visual pattern as the subscription card's
   *  action menu (.sub-menu / .sub-menu-pop in App.css). */
  function renderNodeMenu(n: ProxyNode, context = false) {
    const busy = testingIds.has(n.id);
    const open = menuId === n.id;
    return (
      <div
        className="sub-menu"
        data-node-menu
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => e.stopPropagation()}
      >
        {!context && <button
          type="button"
          className="sub-menu-trigger"
          aria-label={t("common.actions")}
          aria-haspopup="menu"
          aria-expanded={open}
          onClick={() => setMenuId((id) => (id === n.id ? null : n.id))}
        >
          ⋮
        </button>}
        {open && (
          <div className={`sub-menu-pop${context ? " node-context-menu" : ""}`} role="menu">
            <button
              type="button"
              role="menuitem"
              className="sub-menu-item"
              onClick={() => {
                setMenuId(null);
                setDetailNode(n);
              }}
            >
              {t("nodes.ctxDetails")}
            </button>
            {!customRuntime && n.protocol !== "unknown" && (
              <button
                type="button"
                role="menuitem"
                className="sub-menu-item"
                onClick={() => {
                  setMenuId(null);
                  setEditNode(n);
                }}
              >
                {t("nodes.ctxEdit")}
              </button>
            )}
            {!customRuntime && !context && (
              <>
                {/* The heading carries the hint: a disabled item gets no
                    hover events, so its own tooltip would never show. */}
                <div
                  className="sub-menu-label"
                  role="separator"
                  title={delegationOn ? undefined : t("nodes.ctxUseCoreUnavailableHint")}
                >
                  {t("nodes.ctxUseCore")}
                </div>
                {delegationOn ? (
                  (["auto", "singbox", "xray", "mihomo"] as const).map((value) => {
                    const current = coreOverrides.get(n.id) ?? "auto";
                    return (
                      <button
                        key={value}
                        type="button"
                        role="menuitemradio"
                        aria-checked={current === value}
                        className="sub-menu-item"
                        onClick={() => void onPickNodeCore(n.id, value === "auto" ? null : value)}
                      >
                        {current === value ? "● " : ""}
                        {t(`nodes.ctxUseCore.${value}`)}
                      </button>
                    );
                  })
                ) : (
                  <button
                    type="button"
                    role="menuitem"
                    className="sub-menu-item"
                    disabled
                  >
                    {t("nodes.ctxUseCoreUnavailable")}
                  </button>
                )}
              </>
            )}
            <button
              type="button"
              role="menuitem"
              className="sub-menu-item"
              onClick={() => {
                setMenuId(null);
                setShareNode(n);
              }}
            >
              {t(context ? "nodes.ctxQr" : "nodes.ctxShare")}
            </button>
            {context && <button type="button" role="menuitem" className="sub-menu-item" onClick={async () => {
              setMenuId(null);
              try {
                await navigator.clipboard.writeText(await getNodeShareUri(n.id));
                setNotice(t("common.copied"));
                window.setTimeout(() => setNotice(null), 2000);
              } catch (e) { setError(String(e)); }
            }}>{t("nodes.ctxCopy")}</button>}
            {!customRuntime && (
              <button
                type="button"
                role="menuitem"
                className="sub-menu-item danger"
                onClick={() => {
                  setMenuId(null);
                  setDeleteTarget(n);
                }}
              >
                {t("nodes.ctxDelete")}
              </button>
            )}
            <button
              type="button"
              role="menuitem"
              className="sub-menu-item"
              disabled={busy}
              onClick={() => {
                setMenuId(null);
                void onTestOne(n.id);
              }}
            >
              {t("nodes.ctxTestReal")}
            </button>
            <button
              type="button"
              role="menuitem"
              className="sub-menu-item"
              disabled={busy}
              onClick={() => {
                setMenuId(null);
                void onTestOnePing(n.id);
              }}
            >
              {t("nodes.ctxTestPing")}
            </button>
          </div>
        )}
      </div>
    );
  }

  /** Single-node ping probe — same direct-TCP path as the toolbar's batch
   *  ping, scoped to one id (context-menu "test ping"). */
  async function onTestOnePing(id: string) {
    if (testing || testingIds.size > 0 || busyId || switching) return;
    setTestKind("ping");
    setError(null);
    setTestingIds(new Set([id]));
    try {
      const batch = await pingNodesLatency([id], 3000);
      const r = batch.results.find((x) => x.id === id);
      setUnsupportedIds((prev) => {
        const next = new Set(prev);
        if (r?.method === "unsupported") next.add(id);
        else next.delete(id);
        return next;
      });
      if (r) {
        setNodes((prev) => {
          const next = prev.map((n) =>
            n.id === id
              ? applyProbe(n, r)
              : n,
          );
          return sortMode === "latency" ? sortNodes(next, sortMode) : next;
        });
      }
    } catch (e) {
      setError(typeof e === "string" ? e : String(e));
    } finally {
      setTestingIds((prev) => {
        const next = new Set(prev);
        next.delete(id);
        return next;
      });
    }
  }

  /** Per-group header test buttons (right edge of the band): real latency /
   *  TCP ping scoped to this group's nodes only. stopPropagation keeps the
   *  header's collapse toggle from firing; hidden in custom runtime where
   *  extracted nodes can't be addressed by id. */
  function renderGroupActions(item: GroupHeaderItem) {
    if (customRuntime || item.nodes.length === 0) return null;
    const groupTesting = testing && testingGroupKey === item.key;
    return (
      <span className="node-group-actions">
        <button
          type="button"
          className="node-group-test-btn"
          disabled={testing}
          title={
              t("nodes.groupTestRealHint")
          }
          aria-label={t("nodes.groupTestRealHint")}
          onClick={(e) => {
            e.stopPropagation();
            void onTestGroup("real", item);
          }}
        >
          {groupTesting && testKind === "real" ? (
            <span className="lat-spinner" aria-hidden />
          ) : (
            "◉"
          )}
        </button>
        <button
          type="button"
          className="node-group-test-btn"
          disabled={testing}
          title={t("nodes.groupTestPingHint")}
          aria-label={t("nodes.groupTestPingHint")}
          onClick={(e) => {
            e.stopPropagation();
            void onTestGroup("ping", item);
          }}
        >
          {groupTesting && testKind === "ping" ? (
            <span className="lat-spinner" aria-hidden />
          ) : (
            "∿"
          )}
        </button>
      </span>
    );
  }

  /** Slim collapsible group header row (list). Plain div, not a table row —
   *  spans the full row width so it can grow past a single line later
   *  without fighting native <table> row-height rules. */
  function renderGroupRow(item: Extract<ListItem, { type: "group" }>) {
    const open = !collapsedGroups.has(item.key);
    return (
      <div
        key={item.key}
        className="node-list-group-row"
        style={{ height: NODE_GROUP_H }}
        onClick={() => toggleGroup(item.key)}
        title={t("nodes.groupToggleHint")}
      >
        {/* CSS-drawn caret — the ▾ glyph renders off-center in Segoe UI. */}
        <span className={`node-group-caret${open ? "" : " closed"}`} />
        <span className="node-group-label">
          {item.flag ? <span className="node-group-flag">{item.flag}</span> : null}
          {item.label}
        </span>
        <span className="node-group-count mono">{item.count}</span>
        {renderGroupActions(item)}
      </div>
    );
  }

  /** Slim collapsible group header band (grid), spans all columns. */
  function renderGroupHead(item: Extract<GridItem, { type: "group" }>) {
    const open = !collapsedGroups.has(item.key);
    return (
      <div
        key={item.key}
        className="node-group-head"
        style={{ height: NODE_GROUP_H }}
        onClick={() => toggleGroup(item.key)}
        title={t("nodes.groupToggleHint")}
      >
        <span className={`node-group-caret${open ? "" : " closed"}`} />
        <span className="node-group-label">
          {item.flag ? <span className="node-group-flag">{item.flag}</span> : null}
          {item.label}
        </span>
        <span className="node-group-count mono">{item.count}</span>
        {renderGroupActions(item)}
      </div>
    );
  }

  function renderNodeRow(n: ProxyNode) {
                const active = n.id === currentId;
                const isTesting = testingIds.has(n.id);
                return (
                  <div
                    key={n.id}
                    data-node-id={n.id}
                    className={`node-list-row node-virtual-row ${active ? "row-active" : ""}`}
                    style={{
                      gridTemplateColumns: NODE_LIST_COLS,
                      cursor: customRuntime ? "default" : "pointer",
                    }}
                    onContextMenu={customRuntime || isChainId(n.id) ? undefined : e => {
                      e.preventDefault();
                      setContextPoint({ x: e.clientX, y: e.clientY });
                      setMenuId(n.id);
                    }}
                    data-ruleset-id={dragSortable && !isChainId(n.id) ? n.id : undefined}
                    {...(() => {
                      // Keep the original hover card; when rows can be
                      // dragged, append that hint to it instead of replacing it.
                      const tip = nodeTip(n, t);
                      return dragSortable
                        ? { ...tip, title: `${tip.title}\n${t("nodes.dragSortHint")}` }
                        : tip;
                    })()}
                    onClick={customRuntime ? undefined : () => void onSelect(n.id)}
                    onPointerDown={dragSortable && !isChainId(n.id) ? (e) => onItemPointerDown(n.id, e) : undefined}
                    onKeyDown={
                      dragSortable && !isChainId(n.id)
                        ? (e) => {
                            if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
                            e.preventDefault();
                            void moveNodeBy(n.id, e.key === "ArrowUp" ? -1 : 1);
                          }
                        : undefined
                    }
                    tabIndex={dragSortable && !isChainId(n.id) ? 0 : undefined}
                  >
                    <span className="node-list-lead">
                      {!customRuntime && !isChainId(n.id) && (
                        <button
                          type="button"
                          className={`node-fav-btn${n.favorite ? " on" : ""}`}
                          title={t("nodes.favoriteToggleHint")}
                          onClick={(e) => {
                            e.stopPropagation();
                            void toggleFavorite(n.id);
                          }}
                        >
                          {n.favorite ? "♥" : "♡"}
                        </button>
                      )}
                      <span>{active ? "●" : "○"}</span>
                    </span>
                    <span>
                      <div className="node-list-name">{n.name}</div>
                      <ChainRefBadge count={refs[n.id]?.length} />
                    </span>
                    <span className="node-list-sub">
                      {/* Own ellipsis box — the cell is a flex container, so
                          text-overflow must live on this inner span. */}
                      <span className="node-sub-label">
                        {n.subscription_name}
                      </span>
                    </span>
                    <span>
                      {/* No title anywhere inside the row: the whole row is
                          covered by the single node hover card on the row
                          root (see nodeHoverTitle). */}
                      <span className="node-proto-tags">
                        <code>{isChainId(n.id) ? t("nodes.chainProto") : n.protocol}</code>
                        {nodeFeatureBadges(n).map((b) => (
                          <span key={b} className="node-proto-feat">
                            {b}
                          </span>
                        ))}
                        {effectiveSidecar(n) ? (
                          <span className="sidecar-tag">
                            {effectiveSidecar(n) === "xray" ? "Xray" : "mihomo"}
                          </span>
                        ) : null}
                      </span>
                    </span>
                    <span>{n.server}</span>
                    <span>{n.port}</span>
                    <span className="node-list-latency">
                      <LatencyDisplay
                        ms={n.latency_ms}
                        failure={n.latency_error}
                        latencyAt={n.latency_at}
                        testing={isTesting}
                        unsupported={n.latency_method === "unsupported" || (!n.latency_method && unsupportedIds.has(n.id))}
                        unsupportedLabel={pingNote}
                      />
                    </span>
                  </div>
                );
  }

  function renderNodeCard(n: ProxyNode) {
              const active = n.id === currentId;
              const isTesting = testingIds.has(n.id);
              const disabled = customRuntime || busyId === n.id;
              return (
                <div
                  key={n.id}
                  role="button"
                  tabIndex={disabled ? -1 : 0}
                  aria-disabled={disabled}
                  data-node-id={n.id}
                  className={`node-card ${active ? "active" : ""}${disabled ? " disabled" : ""}`}
                  {...nodeTip(n, t)}
                  onClick={disabled ? undefined : () => void onSelect(n.id)}
                  onKeyDown={
                    disabled
                      ? undefined
                      : (e) => {
                          if (e.key === "Enter" || e.key === " ") {
                            e.preventDefault();
                            void onSelect(n.id);
                          }
                        }
                  }
                >
                  <div className="node-card-top">
                    <span className="node-dot">{active ? "●" : "○"}</span>
                    <div className="node-card-meta">
                      {/* No title anywhere inside the card: the whole card is
                          covered by the single node hover card on the card
                          root (see nodeHoverTitle). */}
                      <div className="node-proto-tags">
                        <ChainRefBadge count={refs[n.id]?.length} />
                        <code>{isChainId(n.id) ? t("nodes.chainProto") : n.protocol}</code>
                        {nodeFeatureBadges(n).map((b) => (
                          <span key={b} className="node-proto-feat">
                            {b}
                          </span>
                        ))}
                        {effectiveSidecar(n) ? (
                          <span className="sidecar-tag">
                            {effectiveSidecar(n) === "xray" ? "Xray" : "mihomo"}
                          </span>
                        ) : null}
                      </div>
                    </div>
                    {!customRuntime && !isChainId(n.id) && (
                      <div className="node-card-corner">
                        <span
                          role="button"
                          tabIndex={0}
                          className={`node-fav-btn${n.favorite ? " on" : ""}`}
                          title={t("nodes.favoriteToggleHint")}
                          onClick={(e) => {
                            e.stopPropagation();
                            void toggleFavorite(n.id);
                          }}
                        >
                          {n.favorite ? "♥" : "♡"}
                        </span>
                        {isChainId(n.id) ? null : renderNodeMenu(n)}
                      </div>
                    )}
                  </div>
                  <div className="node-card-name">{n.name}</div>
                  <div className="node-card-footer">
                    <span className="node-sub-label">
                      {n.subscription_name}
                    </span>
                    <span className="node-card-latency">
                      <LatencyDisplay
                        ms={n.latency_ms}
                        failure={n.latency_error}
                        latencyAt={n.latency_at}
                        testing={isTesting}
                        unsupported={n.latency_method === "unsupported" || (!n.latency_method && unsupportedIds.has(n.id))}
                        unsupportedLabel={pingNote}
                      />
                    </span>
                  </div>
                </div>
              );
  }

  return (

    <div className="page nodes-page" ref={pageRef}>
      {customRuntime && (
        <div className="banner" role="status">
          {t("nodes.customReadOnly")}
        </div>
      )}
      <header className="page-header">
        <div>
          <h1>{t("nodes.title")}</h1>
          <p className="page-desc">
            {t("nodes.desc")}
            {" · "}
            <span className="mono">
              {query.trim()
                ? t("nodes.countFiltered", {
                    shown: displayed.length,
                    total,
                  })
                : t("nodes.count", { n: total })}
            </span>
          </p>
        </div>
        <div className="header-actions nodes-toolbar">
          <input
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
            className="search"
            placeholder={t("nodes.search")}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />

          {/* Hidden in custom mode: its extracted nodes aren't the ones the
              core selects between, so there is no "current" row to find. */}
          {!customRuntime && (
            <GlassButton
              icon="⌖"
              disabled={loading || switching}
              onClick={() => void onLocateCurrent()}
              title={t("nodes.locateCurrentHint")}
            >
              {t("nodes.locateCurrent")}
            </GlassButton>
          )}

          <GlassSeg
            value={sortMode}
            ariaLabel="sort"
            onChange={(v) => setSortMode(v as SortMode)}
            options={[
              { value: "default", label: t("nodes.sortDefault") },
              { value: "name", label: t("nodes.sortName") },
              { value: "latency", label: t("nodes.sortLatency") },
            ]}
          />

          {/* Monochrome text glyphs (same family as ↻ / + elsewhere) — they
              follow the button color instead of rendering as color emoji. */}
          <GlassButton
            icon="◉"
            disabled={testing || displayed.length === 0}
            onClick={() => void onTest("real")}
            title={t("nodes.testRealLatencyHint")}
          >
            {testing && testKind === "real" ? t("nodes.testing") : t("nodes.testRealLatency")}
          </GlassButton>
          {/* Hidden in custom mode — there both probes take the same
              direct-TCP path (extracted nodes have no kernel mapping). */}
          {!customRuntime && (
            <GlassButton
              icon="∿"
              disabled={testing || displayed.length === 0}
              onClick={() => void onTest("ping")}
              title={t("nodes.pingTestHint")}
            >
              {testing && testKind === "ping" ? t("nodes.pinging") : t("nodes.pingTest")}
            </GlassButton>
          )}

          {/* Grouping + view segs glue together on one wrapped row. */}
          <div className="nodes-view-segs">
            {!customRuntime && !testing && testingIds.size === 0 && (timedOutIds.length > 0 || failedIds.length > 0) && (
              <div className="nodes-delete-actions">
                {timedOutIds.length > 0 && <GlassButton className="nodes-timeout-action" onClick={() => setBatchTarget({ ids: timedOutIds, kind: "timeout" })}>
                  {t("nodes.deleteTimedOut", { n: timedOutIds.length })}
                </GlassButton>}
                {failedIds.length > 0 && <GlassButton className="nodes-failure-action" onClick={() => setBatchTarget({ ids: failedIds, kind: "failure", unknown: unknownCount })}>
                  {t("nodes.deleteFailures", { n: failedIds.length })}
                </GlassButton>}
              </div>
            )}
            <GlassSwitch
              checked={showFavoritesOnly}
              onChange={setShowFavoritesOnly}
              label={`♥ ${t("nodes.favoritesOnly")}`}
              title={t("nodes.favoritesOnlyHint")}
              capsule
            />
            <GlassSeg
              value={groupBy}
              ariaLabel={t("nodes.groupBy")}
              onChange={(v) => setGroupBy(v as GroupBy)}
              options={[
                { value: "none", label: t("nodes.groupDefault") },
                { value: "sub", label: t("nodes.groupSub") },
                { value: "proto", label: t("nodes.groupProto") },
                { value: "country", label: t("nodes.groupCountry") },
              ]}
            />
            <div className="node-group-fold" role="group" aria-label={t("nodes.groupBy")}>
              {/* CSS-drawn ⊖/⊕ — Unicode math glyphs sit off-center in
                  Segoe UI Symbol on Windows (fine on macOS SF Pro). */}
              <span
                className={`node-group-fold-label minus${groupBy === "none" ? " disabled" : ""}`}
                onClick={groupBy === "none" ? undefined : collapseAll}
                title={t("nodes.collapseAll")}
              />
              <span
                className={`node-group-fold-label plus${groupBy === "none" ? " disabled" : ""}`}
                onClick={groupBy === "none" ? undefined : expandAll}
                title={t("nodes.expandAll")}
              />
            </div>
            <GlassSeg
              value={viewMode}
              ariaLabel={t("nodes.viewAria")}
              onChange={(v) => setViewMode(v as ViewMode)}
              options={[
                { value: "list", label: t("nodes.viewList") },
                { value: "grid", label: t("nodes.viewGrid") },
              ]}
            />
          </div>

          {/* ⋮ — the extra node operations live here so the original
              buttons (and their wrapping at the design width) stay as they
              are: paste nodes, delete timed-out / searched nodes, restore
              deleted nodes. Same menu pattern as the row's ⋮ (.sub-menu). */}
          {!customRuntime && (
            <div className="sub-menu" data-node-toolbar-menu>
              <button
                type="button"
                className="sub-menu-trigger"
                aria-label={t("common.actions")}
                aria-haspopup="menu"
                aria-expanded={toolMenu}
                disabled={loading}
                onClick={() => setToolMenu((v) => !v)}
              >
                ⋮
              </button>
              {toolMenu && (
                <div className="sub-menu-pop" role="menu">
                  <button
                    type="button"
                    role="menuitem"
                    className="sub-menu-item"
                    onClick={() => {
                      setToolMenu(false);
                      void onPasteNodes();
                    }}
                  >
                    {t("nodes.pasteNodes")}
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    className="sub-menu-item"
                    disabled={deletedCount === 0}
                    onClick={() => {
                      setToolMenu(false);
                      setRestoreOpen(true);
                    }}
                  >
                    {deletedCount > 0
                      ? t("nodes.restoreDeletedCount", { n: deletedCount })
                      : t("nodes.restoreDeleted")}
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    className="sub-menu-item danger"
                    disabled={timedOutIds.length === 0 || testing}
                    onClick={() => {
                      setToolMenu(false);
                      setBatchTarget({ ids: timedOutIds, kind: "timeout" });
                    }}
                  >
                    {t("nodes.deleteTimedOut", { n: timedOutIds.length })}
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    className="sub-menu-item danger"
                    disabled={searchedIds.length === 0}
                    title={query.trim() ? undefined : t("nodes.deleteSearchedHint")}
                    onClick={() => {
                      setToolMenu(false);
                      setBatchTarget({ ids: searchedIds, kind: "search" });
                    }}
                  >
                    {t("nodes.deleteSearched", { n: searchedIds.length })}
                  </button>
                </div>
              )}
            </div>
          )}
        </div>
      </header>

      {error && (
        <ErrorModal message={error} onClose={() => setError(null)} />
      )}

      {contextNode && createPortal(renderNodeMenu(contextNode, true), document.body)}
      {notice && (
        <div className="banner ok" role="status">
          {notice}
        </div>
      )}
      {switching && (
        <div className="banner busy" role="status">
          <span className="lat-spinner" aria-hidden />
          {t("nodes.switchingManual")}
        </div>
      )}

      {loading ? (
        <div className="empty">{t("common.loading")}</div>
      ) : displayed.length === 0 ? (
        <div className="empty card muted">
          {nodes.length === 0
            ? customRuntime
              ? t("nodes.customEmpty")
              : t("nodes.empty")
            : "—"}
        </div>
      ) : viewMode === "list" ? (
        <div className="card table-wrap">
          <div className="node-list">
            <div className="node-list-head" style={{ gridTemplateColumns: NODE_LIST_COLS }}>
              <span></span>
              <span>{t("nodes.sortName")}</span>
              <span>{t("nodes.groupSub")}</span>
              <span>proto</span>
              <span>host</span>
              <span>port</span>
              <span>{t("nodes.sortLatency")}</span>
            </div>
            <div data-ruleset-list="" ref={listPx.containerRef as React.RefObject<HTMLDivElement>}>
              {listWin.top > 0 && (
                <div className="node-virtual-spacer" aria-hidden="true" style={{ height: listWin.top }} />
              )}
              {(() => {
                // With an active drag the dragged row is hidden and a gap
                // marks the live slot among the remaining rendered rows.
                const rows: ReactNode[] = [];
                let seen = 0;
                for (const item of listItems.slice(listWin.first, listWin.last)) {
                  if (item.type === "group") {
                    rows.push(renderGroupRow(item));
                    continue;
                  }
                  if (drag && drag.id === item.n.id) continue;
                  if (drag && seen === drag.insertIndex) {
                    rows.push(
                      <div
                        key="nodes-drop-gap"
                        className="ruleset-drop-gap"
                        style={{ height: drag.height }}
                        aria-hidden="true"
                      />,
                    );
                  }
                  seen += 1;
                  rows.push(renderNodeRow(item.n));
                }
                if (drag && seen === drag.insertIndex) {
                  rows.push(
                    <div
                      key="nodes-drop-gap-end"
                      className="ruleset-drop-gap"
                      style={{ height: drag.height }}
                      aria-hidden="true"
                    />,
                  );
                }
                return rows;
              })()}
              {listWin.bottom < (listOffsets[listOffsets.length - 1] ?? 0) && (
                <div
                  className="node-virtual-spacer"
                  aria-hidden="true"
                  style={{ height: listWin.bottomPad }}
                />
              )}
            </div>
          </div>
        </div>
      ) : (
        <div
          className={virtualized ? "node-grid-window" : undefined}
          ref={gridPx.containerRef as React.RefObject<HTMLDivElement>}
        >
          {gridWin.top > 0 && (
            <div style={{ height: gridWin.top }} aria-hidden="true" />
          )}
          <div
            className={`node-grid ${virtualized ? "node-grid-virtual" : ""}`}
          >
            {gridItems
              .slice(gridWin.first, gridWin.last)
              .map((item) =>
                item.type === "group"
                  ? renderGroupHead(item)
                  : item.nodes.map((n) => renderNodeCard(n)),
              )}
          </div>
          {gridWin.bottom < (gridOffsets[gridOffsets.length - 1] ?? 0) && (
            <div style={{ height: gridWin.bottomPad }} aria-hidden="true" />
          )}
        </div>
      )}

      {detailNode && (
        <NodeDetailModal node={detailNode} onClose={() => setDetailNode(null)} />
      )}
      {deleteTarget && (
        <ConfirmModal
          title={t("nodes.deleteTitle")}
          message={t("nodes.deleteConfirm", { name: deleteTarget.name }) + warning([deleteTarget.id])}
          confirmLabel={t("common.delete")}
          danger
          onClose={() => setDeleteTarget(null)}
          onConfirm={() => {
            const target = deleteTarget;
            setDeleteTarget(null);
            void (async () => {
              try {
                await deleteNode(target.id, affected([target.id]));
                await reload();
              } catch (e) {
                setError(t("nodes.deleteFailed") + ": " + String(e));
              }
            })();
          }}
        />
      )}
      {shareNode && (
        <NodeShareModal
          nodeId={shareNode.id}
          nodeName={shareNode.name}
          onClose={() => setShareNode(null)}
        />
      )}
      {batchTarget && (
        <ConfirmModal
          title={t("nodes.deleteBatchTitle")}
          message={
            (batchTarget.kind === "failure"
              ? t("nodes.deleteFailuresConfirm", { n: batchTarget.ids.length, unknown: batchTarget.unknown ?? 0 })
              : batchTarget.kind === "timeout"
              ? t("nodes.deleteTimedOutConfirm", { n: batchTarget.ids.length })
              : t("nodes.deleteSearchedConfirm", { n: batchTarget.ids.length, q: query.trim() })) + warning(batchTarget.ids)
          }
          confirmLabel={t("common.delete")}
          danger
          onClose={() => setBatchTarget(null)}
          onConfirm={() => {
            const ids = batchTarget.ids;
            setBatchTarget(null);
            void onDeleteBatch(ids, batchTarget.kind);
          }}
        />
      )}
      {restoreOpen && (
        <RestoreDeletedNodesModal
          onClose={() => setRestoreOpen(false)}
          onRestored={() => {
            setRestoreOpen(false);
            void reload();
          }}
        />
      )}
      {editNode && (
        <EditNodeModal
          node={editNode}
          onClose={() => setEditNode(null)}
          onSaved={() => {
            setEditNode(null);
            void reload();
          }}
        />
      )}
    </div>
  );
}

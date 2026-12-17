import type { LatencyResult, ProxyNode } from "./types";

const realMethods = new Set(["clash_api", "xray_http", "singbox_http", "mihomo_http"]);

export function explicitTimeout(n: ProxyNode) {
  return n.latency_at != null && n.latency_ms == null && n.latency_error === "timeout" &&
    (n.latency_method === "tcp" || realMethods.has(n.latency_method ?? ""));
}

// Match storage/store.rs::excluded_probe_error, including legacy records
// whose only failure evidence is a completed test without a latency value.
const excluded = ["unsupported", "not supported", "not support", "不支持", "不受 xray 支持", "config", "配置", "tls", "ssl", "certificate", "cert_", "x509", "证书", "invalid url", "invalid input", "invalid port", "invalid address", "测速网址", "测速进程", "测速入口", "测速端口", "本机测速", "core not running", "probe client:", "probe proxy:", "lane refused", "join error:", "join:", "missing probe result"];

export function failureKind(n: ProxyNode) {
  if (n.latency_at == null || n.latency_ms != null) return null;
  if (n.latency_method && n.latency_method !== "tcp" && !realMethods.has(n.latency_method)) return null;
  const error = (n.latency_error ?? "").trim().toLowerCase();
  if (error === "timeout" || excluded.some(s => error.includes(s))) return null;
  return ["connection_failed", "connection", "http"].includes(error) ? "known" : "unknown";
}

export function applyProbe(n: ProxyNode, r: LatencyResult): ProxyNode {
  if ((n.latency_at ?? 0) > r.tested_at || (realMethods.has(n.latency_method ?? "") && !realMethods.has(r.method ?? ""))) return n;
  return { ...n, latency_ms: r.latency_ms ?? null, latency_at: r.tested_at,
    latency_method: r.method, latency_error: r.latency_ms != null ? null : r.error };
}

/** Buffer per-node results from a streaming batch latency test and apply
 * them once per animation frame — each node's cell still flips to its value
 * the moment its probe completes (≤1 frame later), but a fast run collapses
 * dozens of channel messages into one state churn instead of one per probe.
 * The backend pushes results over a Tauri IPC channel (`api.ts` latency
 * wrappers' `onResult`); feed {@link buffer.push} into it and call
 * {@link buffer.flushNow} once the invoke resolves to apply any straggler. */
export function createLatencyResultBuffer(
  apply: (batch: Map<string, LatencyResult>) => void,
) {
  const pending = new Map<string, LatencyResult>();
  let raf = 0;
  function flush() {
    raf = 0;
    if (pending.size === 0) return;
    const batch = new Map(pending);
    pending.clear();
    apply(batch);
  }
  return {
    push(r: LatencyResult) {
      pending.set(r.id, r);
      if (!raf) raf = window.requestAnimationFrame(flush);
    },
    /** Cancel the scheduled frame and apply whatever is still buffered. */
    flushNow() {
      if (raf) {
        window.cancelAnimationFrame(raf);
        raf = 0;
      }
      flush();
    },
    /** Cancel a scheduled flush without applying (unmount cleanup). */
    stop() {
      if (raf) {
        window.cancelAnimationFrame(raf);
        raf = 0;
      }
    },
  };
}

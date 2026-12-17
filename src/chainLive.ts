import type { ExitIpInfo } from "./types";

/** Exit + whole-chain latency the dashboard measured for the *current*
 *  selection, keyed by the chain member set that was live at the time. Other
 *  pages (Proxy Chain) read it instead of sending the same public-IP probes
 *  again; a member switch invalidates the entry because the exit changed. */
export interface ChainLiveSample {
  selection: string;
  /** Hash of `[pool, member]` pairs, so a failover drops the stale IP. */
  members: string;
  exit: ExitIpInfo | null;
  ms: number | null;
}

let sample: ChainLiveSample | null = null;
const readers = new Set<() => void>();

export function rememberChainSample(next: ChainLiveSample | null) {
  const before = JSON.stringify(sample);
  sample = next;
  if (before !== JSON.stringify(sample)) for (const notify of readers) notify();
}

export function readChainSample(selection: string, members: string): ChainLiveSample | null {
  return sample && sample.selection === selection && sample.members === members ? sample : null;
}

export function onChainSample(reader: () => void): () => void {
  readers.add(reader);
  return () => { readers.delete(reader); };
}

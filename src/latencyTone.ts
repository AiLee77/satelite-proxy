/** Latency colors, shared by the node list, the home page, the simple-mode
 *  server list and the chain card: green <200 ms · yellow <300 ms · red
 *  ≥300 ms, grey when there is no value. Thresholds match the `.lat-*`
 *  rules in App.css and are deliberately fixed (see the note there). */
export function latencyClass(ms?: number | null): string {
  if (ms == null || ms < 0) return "lat-none";
  if (ms < 200) return "lat-good";
  if (ms < 300) return "lat-ok";
  return "lat-slow";
}

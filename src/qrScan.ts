import { parseImportDeepLink } from "./deepLink";

/**
 * QR recognition for "Add config" (subscription URL, a deep link, or a
 * node-share text). Recognition only: nothing is fetched, opened or
 * imported until the user submits the form.
 */

export const MAX_QR_PIXELS = 32_000_000;

export type QrScanResult =
  | { kind: "url"; url: string; name?: string }
  | { kind: "text"; content: string };

export const QR_DATA_URL = /^data:(image\/(?:png|jpeg|webp|bmp|gif));base64,([A-Za-z0-9+/=]+)$/;

/** Decode a raster image (data URL from the backend) in a worker. */
export async function decodeQrImage(
  dataUrl: string,
  signal: AbortSignal,
): Promise<string | null> {
  const match = QR_DATA_URL.exec(dataUrl);
  if (!match || match[2].length > 23_000_000 || signal.aborted) throw new Error("image");
  const bytes = Uint8Array.from(atob(match[2]), (c) => c.charCodeAt(0));
  const blob = new Blob([bytes], { type: match[1] });
  const bitmap = await createImageBitmap(blob);
  const { width, height } = bitmap;
  const canvas = document.createElement("canvas");
  let pixels: Uint8ClampedArray;
  try {
    if (width <= 0 || height <= 0 || width * height > MAX_QR_PIXELS) throw new Error("size");
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext("2d", { willReadFrequently: true });
    if (!context) throw new Error("canvas");
    context.drawImage(bitmap, 0, 0);
    pixels = context.getImageData(0, 0, width, height).data;
  } finally {
    bitmap.close();
    canvas.width = canvas.height = 0;
  }
  return new Promise((resolve, reject) => {
    const worker = new Worker(new URL("./qrDecode.worker.ts", import.meta.url), { type: "module" });
    const clean = () => {
      worker.terminate();
      clearTimeout(timer);
      signal.removeEventListener("abort", abort);
    };
    const abort = () => {
      clean();
      reject(new Error("cancelled"));
    };
    const timer = setTimeout(() => {
      clean();
      reject(new Error("timeout"));
    }, 30_000);
    signal.addEventListener("abort", abort, { once: true });
    if (signal.aborted) {
      abort();
      return;
    }
    worker.onmessage = (event) => {
      clean();
      if (event.data.error) reject(new Error("decode"));
      else resolve(event.data.text);
    };
    worker.onerror = () => {
      clean();
      reject(new Error("decode"));
    };
    worker.postMessage({ pixels: pixels.buffer, width, height }, [pixels.buffer]);
  });
}

/** Bounded image pyramid plus overlapping tiles; small codes on large
 *  screenshots still decode. */
export { scanQrPixels } from "./qrDecode";

/** Classify decoded text. A deep link or an http(s) URL prefills the
 *  subscription form; anything non-empty else is offered as pasted text
 *  (node share links or a config body). */
export function classifyQrText(raw: string): QrScanResult | null {
  if (raw.length > 256 * 1024) return null;
  const text = raw.trim();
  if (!text) return null;
  const deepLink = parseImportDeepLink(text);
  if (deepLink?.url) return { kind: "url", url: deepLink.url, name: deepLink.name };
  if (/^https?:\/\//i.test(text) && !/\s/.test(text)) {
    try {
      const u = new URL(text);
      if (u.hostname && !u.username && !u.password) return { kind: "url", url: text };
    } catch {
      // fall through to text
    }
  }
  return { kind: "text", content: text };
}

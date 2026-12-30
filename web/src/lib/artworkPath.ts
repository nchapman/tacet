/** Preserve the content hint in image, palette and OS media keys. Only Tacet
 * artwork routes accept width buckets; OS metadata keeps original local art. */
export function artworkPath(url?: string, size: "sm" | "lg" | "media" = "media"): string {
  if (!url) return "";
  if (!url.startsWith("/media/art/")) {
    // External renderer artwork is supported, but never use a legacy CDN URL.
    try {
      const parsed = new URL(url, "https://tacet.invalid");
      if (/(^|\.)qobuz\.com\.?$/i.test(parsed.hostname)) return "";
    } catch {
      return "";
    }
    return url;
  }
  if (/^\/media\/art\/remote(?:\?|$)/.test(url)) return "";
  if (size === "media" && !url.startsWith("/media/art/qobuz/")) return url;
  if (/[?&]w=/.test(url)) return url;
  return `${url}${url.includes("?") ? "&" : "?"}w=${size === "lg" ? 1000 : 400}`;
}

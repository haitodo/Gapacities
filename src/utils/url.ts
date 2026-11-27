/** URL detection & domain formatting utilities for Weblink & Editor paste flows. */

const STRICT_URL_RE = /^https?:\/\/[^\s<>"'`]+$/i;
const BARE_DOMAIN_RE = /^(?:www\.)?[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*\.[a-z]{2,}(?:\/[^\s<>"'`]*)?$/i;

export function looksLikeUrl(input: string): boolean {
  const s = input.trim();
  if (!s || s.includes("\n") || s.includes(" ")) return false;
  return STRICT_URL_RE.test(s) || BARE_DOMAIN_RE.test(s);
}

export function looksLikeStrictHttpUrl(input: string): boolean {
  const s = input.trim();
  if (!s || s.includes("\n") || s.includes(" ")) return false;
  return STRICT_URL_RE.test(s);
}

export function normalizeDisplayUrl(input: string): string {
  const s = input.trim();
  if (!s) return "";
  if (/^https?:\/\//i.test(s)) return s;
  if (BARE_DOMAIN_RE.test(s)) return `https://${s}`;
  return s;
}

export function extractHostname(rawUrl: string): string {
  const { url } = parseLabeledUrl(rawUrl);
  try {
    const u = new URL(normalizeDisplayUrl(url));
    return u.hostname.replace(/^www\./i, "");
  } catch {
    return url;
  }
}

/**
 * Parses a URL property value that may either be a bare URL (`https://example.com`)
 * or a Markdown labeled link (`[公式サイト](https://example.com/)`, as exported by Capacities).
 */
export function parseLabeledUrl(raw: string): { label: string | null; url: string } {
  const s = raw.trim();
  if (s.startsWith("[") && s.endsWith(")")) {
    const closeBracket = s.indexOf("](");
    if (closeBracket > 0) {
      const label = s.slice(1, closeBracket).trim();
      const innerUrl = s.slice(closeBracket + 2, -1).trim();
      if (looksLikeUrl(innerUrl)) {
        return { label: label || null, url: innerUrl };
      }
    }
  }
  return { label: null, url: s };
}

/** Default-OFF opt-in privacy setting: external metadata fetch never triggers unless explicitly enabled. */
export function isWeblinkAutoFetchEnabled(): boolean {
  const v = localStorage.getItem("gapacities_weblink_autofetch");
  return v === "true";
}

export function setWeblinkAutoFetchEnabled(enabled: boolean): void {
  localStorage.setItem("gapacities_weblink_autofetch", enabled ? "true" : "false");
}

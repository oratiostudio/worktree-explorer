export function timeAgo(ts: number, now = Math.floor(Date.now() / 1000)): string {
  if (!ts) return "never";
  const s = Math.max(0, now - ts);
  if (s < 90) return "just now";
  const m = Math.round(s / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.round(m / 60);
  if (h < 36) return `${h}h ago`;
  const d = Math.round(h / 24);
  if (d < 60) return `${d}d ago`;
  const mo = Math.round(d / 30);
  if (mo < 18) return `${mo}mo ago`;
  return `${Math.round(d / 365)}y ago`;
}

export const shortPath = (p: string, home: string) => (home && home !== "~" && p.startsWith(home) ? "~" + p.slice(home.length) : p);

export const size = (n: number) => (n >= 1e9 ? `${(n / 1e9).toFixed(1)} GB` : n >= 1e6 ? `${(n / 1e6).toFixed(0)} MB` : `${Math.ceil(n / 1e3)} KB`);

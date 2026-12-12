import type { Snapshot } from "./types";
import type { Loaded } from "./cli";

export function esc(s: unknown): string {
  return String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c] as string);
}

/** Worktrees the page may ask to open, in the order their buttons are numbered. The
 *  page only sends a number back; the path never round-trips through the webview. */
export function openable(snaps: Snapshot[]): string[] {
  return snaps.flatMap((s) => s.worktrees.filter((w) => !w.missing).map((w) => w.path));
}

const badge = (status: string) => {
  const tone = status === "SAFE" ? "ok" : status === "ABANDONED" || status === "CONFLICTED" ? "bad" : "warn";
  return `<span class="badge ${tone}">${esc(status)}</span>`;
};

export function render(data: Loaded, nonce: string, cspSource: string, at = new Date()): string {
  const paths = openable(data.snapshots);
  const repoHtml = data.snapshots.map((s) => {
    const rows = s.worktrees.map((w) => {
      const i = w.missing ? -1 : paths.indexOf(w.path);
      const open = i >= 0 ? `<button data-open="${i}">Open</button>` : "";
      return `<tr><td>${esc(w.name)}${w.isMain ? " <em>(main)</em>" : ""}<div class="dim">${esc(w.path)}</div></td>
<td>${esc(w.branch ?? "(detached)")}</td><td>${badge(w.status)}</td>
<td>${esc(w.owner.kind)}</td><td class="dim">${esc(w.reasons.join("; "))}</td><td>${open}</td></tr>`;
    }).join("");
    const branches = s.branches.filter((b) => !b.isDefault).map((b) =>
      `<tr><td>${esc(b.name)}</td><td>${esc(b.status)}</td><td>${esc(b.action)}</td><td class="dim">${esc(b.rationale)}</td></tr>`).join("");
    return `<section><h2>${esc(s.name)} <span class="score">health ${esc(s.health.score)}</span></h2>
<div class="dim">${esc(s.path)} · default branch ${esc(s.defaultBranch)}</div>
<h3>Worktrees (${s.worktrees.length})</h3>
<table><thead><tr><th>Worktree</th><th>Branch</th><th>Status</th><th>Owner</th><th>Why</th><th></th></tr></thead><tbody>${rows}</tbody></table>
<h3>Branches (${s.branches.filter((b) => !b.isDefault).length})</h3>
${branches ? `<table><thead><tr><th>Branch</th><th>State</th><th>Suggested</th><th>Why</th></tr></thead><tbody>${branches}</tbody></table>` : `<p class="dim">No other branches.</p>`}</section>`;
  }).join("");
  const errs = data.errors.length ? `<div class="err">${data.errors.map(esc).join("<br>")}</div>` : "";
  return `<!doctype html><html><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src ${esc(cspSource)} 'nonce-${nonce}'; script-src 'nonce-${nonce}';">
<style nonce="${nonce}">
body{font-family:var(--vscode-font-family);color:var(--vscode-foreground);padding:0 16px 32px}
table{border-collapse:collapse;width:100%;margin-bottom:8px}th,td{text-align:left;padding:4px 8px;border-bottom:1px solid var(--vscode-panel-border);vertical-align:top}
.dim{color:var(--vscode-descriptionForeground);font-size:.9em}.score{font-size:.6em;color:var(--vscode-descriptionForeground)}
.badge{padding:1px 8px;border-radius:10px;font-size:.85em;border:1px solid}.ok{color:var(--vscode-testing-iconPassed)}.warn{color:var(--vscode-editorWarning-foreground)}.bad{color:var(--vscode-errorForeground)}
.err{border:1px solid var(--vscode-errorForeground);padding:8px;margin:12px 0;color:var(--vscode-errorForeground)}
button{background:var(--vscode-button-secondaryBackground);color:var(--vscode-button-secondaryForeground);border:0;padding:2px 10px;cursor:pointer}
</style></head><body>
<h1>Worktree Explorer <button id="refresh">Refresh</button></h1>
<div class="dim">${data.snapshots.length} repos · updated ${esc(at.toLocaleTimeString())} · read-only prototype</div>
${errs}${repoHtml || `<p>No repositories found in the folders being scanned.</p>`}
<script nonce="${nonce}">
const vscode=acquireVsCodeApi();
document.getElementById('refresh').onclick=()=>vscode.postMessage({type:'refresh'});
document.addEventListener('click',e=>{const b=e.target.closest('[data-open]');if(b)vscode.postMessage({type:'open',index:Number(b.dataset.open)});});
</script></body></html>`;
}

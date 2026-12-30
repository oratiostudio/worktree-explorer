import { agentChoice } from "./agent";
import type { ActionResult, AgentFound, ClaudeLaunch, CliCheck, McpStatus, CompareSource, Comparison, Diff, EditorStatus, FileList, Similar, Proc, RepoRef, ResetPlan, ResetReport, ResetTarget, Snapshot, AgentItem, Evidence, AskAnswer, AskTurn } from "./types";

const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(cmd, args);
}

// Outside Tauri (plain `npm run dev` in a browser) fall back to JSON dumps in
// public/mock/, so the UI can be developed and screenshotted without the shell.
async function mock<T>(file: string): Promise<T> {
  const r = await fetch(`/mock/${file}`);
  if (!r.ok) throw new Error(`mock ${file} not found — run scripts/dump-mocks.sh`);
  return r.json();
}

export const isDesktop = inTauri;

const refuseInBrowser = (): Promise<ActionResult> =>
  Promise.resolve({ ok: false, message: "Cleanup actions need the desktop app (npm run tauri dev).", undo: null });

const needsDesktop = <T>(): Promise<T> => Promise.reject(new Error("The Compare view needs the desktop app (npm run tauri dev)."));

const needsDesktopSettings = <T>(): Promise<T> => Promise.reject(new Error("Registering the MCP server needs the desktop app (npm run tauri dev)."));

export const api = {
  editorStatus: (openTemplate: string | null, diffTemplate: string | null) =>
    inTauri ? invoke<EditorStatus>("editor_status", { openTemplate, diffTemplate }) : Promise.resolve({ open: false, diff: false }),
  openInEditor: (repo: string, worktree: string, path: string, template: string | null) =>
    inTauri ? invoke<void>("open_in_editor", { repo, worktree, path, template }) : needsDesktop<void>(),
  openDiffInEditor: (repo: string, worktreeA: string, worktreeB: string, path: string, template: string | null) =>
    inTauri ? invoke<void>("open_diff_in_editor", { repo, worktreeA, worktreeB, path, template }) : needsDesktop<void>(),
  compareFiles: (repo: string, subject: string, path: string, source: CompareSource) =>
    inTauri ? invoke<Comparison>("compare_files", { repo, subject, path, source }) : needsDesktop<Comparison>(),
  compareListFiles: (repo: string, worktree: string, source: CompareSource, query: string) =>
    inTauri ? invoke<FileList>("compare_list_files", { repo, worktree, source, query: query || null }) : needsDesktop<FileList>(),
  compareSimilar: (repo: string, subject: string, path: string, inWorktree: string, source: CompareSource) =>
    inTauri ? invoke<Similar>("compare_similar", { repo, subject, path, inWorktree, source }) : needsDesktop<Similar>(),
  comparePair: (repo: string, subject: string, subjectPath: string, other: string, otherPath: string, source: CompareSource) =>
    inTauri ? invoke<Comparison>("compare_pair", { repo, subject, subjectPath, other, otherPath, source }) : needsDesktop<Comparison>(),
  compareDiff: (a: string, b: string, aLabel: string, bLabel: string, ignoreWhitespace: boolean) =>
    inTauri ? invoke<Diff>("compare_diff", { a, b, aLabel, bLabel, ignoreWhitespace }) : needsDesktop<Diff>(),
  activeProcesses: (paths: string[]) =>
    inTauri
      ? invoke<Proc[]>("active_processes", { paths })
      : mock<Proc[]>("procs.json").catch(() => [] as Proc[]),
  removeWorktree: (repo: string, path: string, ackNoProcessCheck = false) =>
    inTauri ? invoke<ActionResult>("remove_worktree", { repo, path, ackNoProcessCheck }) : refuseInBrowser(),
  processCheckAvailable: () => (inTauri ? invoke<boolean>("process_check_available") : Promise.resolve(true)),
  deleteBranch: (repo: string, name: string) => (inTauri ? invoke<ActionResult>("delete_branch", { repo, name }) : refuseInBrowser()),
  deleteGoneBranch: (repo: string, name: string, acknowledged: boolean) =>
    inTauri ? invoke<ActionResult>("delete_gone_branch", { repo, name, acknowledged }) : refuseInBrowser(),
  checkArchived: (repo: string) =>
    inTauri ? invoke<{ archived: boolean; defaultBranch: string | null }>("check_archived", { repo }) : Promise.reject(new Error("Checking GitHub needs the desktop app (npm run tauri dev).")),
  archivedCleanup: (repo: string, backupDir: string, acknowledged: boolean, ackNoProcessCheck = false) =>
    inTauri ? invoke<ActionResult>("archived_cleanup", { repo, backupDir, acknowledged, ackNoProcessCheck }) : refuseInBrowser(),
  resetPlan: (repo: string, ackNoProcessCheck = false) =>
    inTauri ? invoke<ResetPlan>("reset_plan", { repo, ackNoProcessCheck }) : Promise.reject(new Error("Verifying needs the desktop app (npm run tauri dev).")),
  resetToMain: (repo: string, worktrees: ResetTarget[], branches: ResetTarget[], backupDir: string, ackNoProcessCheck = false) =>
    inTauri ? invoke<ResetReport>("reset_to_main", { repo, worktrees, branches, backupDir, ackNoProcessCheck }) : Promise.reject(new Error("Cleanup actions need the desktop app (npm run tauri dev).")),
  fixWithClaude: (repo: string, items?: AgentItem[], scannedAt?: number) => (inTauri ? invoke<ClaudeLaunch>("fix_with_claude", { repo, items, scannedAt, agent: agentChoice() }) : Promise.reject(new Error("Opening an agent needs the desktop app (npm run tauri dev)."))),
  askClaude: (question: string, screen: unknown, history: AskTurn[], repos: string[]) => (inTauri ? invoke<AskAnswer>("ask_claude", { question, screen, history, repos, agent: agentChoice() }) : Promise.reject<AskAnswer>(new Error("Asking needs the desktop app (npm run tauri dev)."))),
  worktreeEvidence: (repo: string, path: string) => (inTauri ? invoke<Evidence>("worktree_evidence", { repo, path }) : needsDesktop<Evidence>()),
  branchEvidence: (repo: string, branch: string) => (inTauri ? invoke<Evidence>("branch_evidence", { repo, branch }) : needsDesktop<Evidence>()),
  mcpStatus: (root: string, repos: string[]) => (inTauri ? invoke<McpStatus>("mcp_status", { root, repos, agent: agentChoice().kind }) : Promise.resolve<McpStatus>({ claudeFound: false, registered: false, command: null, root: null, allowWrites: false })),
  agentsFound: () => (inTauri ? invoke<AgentFound[]>("agents_found") : Promise.resolve<AgentFound[]>([])),
  mcpCliCheck: () => (inTauri ? invoke<CliCheck>("mcp_cli_check") : Promise.resolve<CliCheck>({ ok: false, path: null, version: null, problem: "Checking the command-line tool needs the desktop app." })),
  mcpPreview: (cli: string, root: string, allowWrites: boolean, repos: string[]) => (inTauri ? invoke<string>("mcp_preview", { cli, root, allowWrites, repos, agent: agentChoice().kind }) : needsDesktopSettings<string>()),
  mcpRegister: (cli: string, root: string, allowWrites: boolean, replace: boolean, repos: string[]) =>
    inTauri ? invoke<string>("mcp_register", { cli, root, allowWrites, replace, repos, agent: agentChoice().kind }) : needsDesktopSettings<string>(),
  pruneWorktrees: (repo: string) => (inTauri ? invoke<ActionResult>("prune_worktrees", { repo }) : refuseInBrowser()),
  fetchRepo: (repo: string) => (inTauri ? invoke<ActionResult>("fetch_repo", { repo }) : refuseInBrowser()),
  pullWorktree: (repo: string, path: string, ackNoProcessCheck = false) =>
    inTauri ? invoke<ActionResult>("pull_worktree", { repo, path, ackNoProcessCheck }) : refuseInBrowser(),
  homeDir: () => (inTauri ? invoke<string>("home_dir") : Promise.resolve("~")),
  discover: (root: string) => (inTauri ? invoke<RepoRef[]>("discover_repos", { root }) : mock<RepoRef[]>("repos.json")),
  snapshot: (path: string) =>
    inTauri ? invoke<Snapshot>("repo_snapshot", { path }) : mock<Snapshot>(`${path.split(/[\\/]/).pop()}.json`),
  pickFile: async (): Promise<string | null> => {
    if (!inTauri) return null;
    const { open } = await import("@tauri-apps/plugin-dialog");
    const r = await open({ directory: false, multiple: false });
    return typeof r === "string" ? r : null;
  },
  pickFolder: async (): Promise<string | null> => {
    if (!inTauri) return null;
    const { open } = await import("@tauri-apps/plugin-dialog");
    const r = await open({ directory: true, multiple: false });
    return typeof r === "string" ? r : null;
  },
};

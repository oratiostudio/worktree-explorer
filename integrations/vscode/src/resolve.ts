import type { Asset } from "./release";

export const DEFAULT_CLI = "worktree-explorer-cli";

export type Resolution = { kind: "program"; program: string } | { kind: "missing" };

export interface Probe {
  /** The `worktreeExplorer.cliPath` setting. */
  configured: string;
  /** Where the downloaded copy would be, and whether it is there and runs as the pinned version. */
  managedFile: string;
  managedWorks: (file: string) => Promise<boolean>;
  /** Whether a program of this name on the PATH runs. */
  pathWorks: (name: string) => Promise<boolean>;
}

/** Which CLI to run: one the person chose, else our own pinned download, else one on the PATH. */
export async function resolveCli(p: Probe): Promise<Resolution> {
  if (p.configured !== DEFAULT_CLI) return { kind: "program", program: p.configured };
  if (await p.managedWorks(p.managedFile)) return { kind: "program", program: p.managedFile };
  if (await p.pathWorks(DEFAULT_CLI)) return { kind: "program", program: DEFAULT_CLI };
  return { kind: "missing" };
}

export function unsupportedMessage(platform: string, arch: string): string {
  return `There is no prebuilt worktree-explorer-cli for ${platform}/${arch}. Build it from source (cargo build --release -p worktree-cli) and set worktreeExplorer.cliPath.`;
}

export const missingMessage = (asset: Asset | undefined, platform: string, arch: string): string =>
  asset ? "The Worktree Explorer command-line tool is not installed. Run “Worktree Explorer: Download Command-Line Tool”." : unsupportedMessage(platform, arch);

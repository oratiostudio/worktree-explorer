// The command-line tool this extension downloads when it is not already installed. The version and
// every file's SHA-256 are pinned here, taken from the matching GitHub release's `.sha256` files, so a
// downloaded file is accepted only if it is byte-for-byte the one published for that version.
// When the CLI is released again: bump CLI_VERSION and replace the hashes from the new release.
export const REPO = "oratiostudio/worktree-explorer";
export const CLI_VERSION = "0.2.0";

export interface Asset {
  /** Rust target triple, as it appears in the archive name. */
  target: string;
  ext: "tar.gz" | "zip";
  sha256: string;
  /** The program's file name inside the archive. */
  bin: string;
}

const ASSETS: Record<string, Asset> = {
  "darwin-arm64": { target: "aarch64-apple-darwin", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "a8a177bed00db27f233a0fb7c70459cca733a1111fc3c3e4b4e8a206a12dc5d1" },
  "darwin-x64": { target: "x86_64-apple-darwin", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "5320f288b74e183d41318a8b92bb5e46480cfd70a211b1b05572e45f86c67575" },
  "linux-x64": { target: "x86_64-unknown-linux-gnu", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "84e587b185539af8c0fdd1778861a33fc9bccfcac639bcb4212cff72379c37a6" },
  "win32-x64": { target: "x86_64-pc-windows-msvc", ext: "zip", bin: "worktree-explorer-cli.exe", sha256: "b0e38a7f7f4e23e1c1eb1739a22d021b3f5253a88d154133d7e3d479d801f49b" },
};

export function assetFor(platform: string, arch: string): Asset | undefined {
  return ASSETS[`${platform}-${arch}`];
}

/** Archive name and the folder inside it, which is the same name without the extension. */
export function names(a: Asset, version = CLI_VERSION): { archive: string; dir: string } {
  const dir = `worktree-explorer-cli-v${version}-${a.target}`;
  return { archive: `${dir}.${a.ext}`, dir };
}

export function urlFor(a: Asset, base = `https://github.com/${REPO}/releases/download/v${CLI_VERSION}`): string {
  return `${base}/${names(a).archive}`;
}

export const allAssets = (): Asset[] => Object.values(ASSETS);

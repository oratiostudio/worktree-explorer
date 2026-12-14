// The command-line tool this extension downloads when it is not already installed. The version and
// every file's SHA-256 are pinned here, taken from the matching GitHub release's `.sha256` files, so a
// downloaded file is accepted only if it is byte-for-byte the one published for that version.
// When the CLI is released again: bump CLI_VERSION and replace the hashes from the new release.
export const REPO = "oratiostudio/worktree-explorer";
export const CLI_VERSION = "0.1.0";

export interface Asset {
  /** Rust target triple, as it appears in the archive name. */
  target: string;
  ext: "tar.gz" | "zip";
  sha256: string;
  /** The program's file name inside the archive. */
  bin: string;
}

const ASSETS: Record<string, Asset> = {
  "darwin-arm64": { target: "aarch64-apple-darwin", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "c4301ae572a4a8356980f255e16b871c884a337e72c1e06c557fab0db2130ad5" },
  "darwin-x64": { target: "x86_64-apple-darwin", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "72d51c85bc8f7964fb617b10f67f363e43045c6a0146654c530fd16f795495ec" },
  "linux-x64": { target: "x86_64-unknown-linux-gnu", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "13071977443f94e943bc5ca92930d0462456defc0d85d5aa4813dd7f56b4d4ee" },
  "win32-x64": { target: "x86_64-pc-windows-msvc", ext: "zip", bin: "worktree-explorer-cli.exe", sha256: "8887985c08c541ccbac8a98a822f1b089223827f77cba4b67458cdff7e9c0d83" },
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

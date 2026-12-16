// The command-line tool this extension downloads when it is not already installed. The version and
// every file's SHA-256 are pinned here, taken from the matching GitHub release's `.sha256` files, so a
// downloaded file is accepted only if it is byte-for-byte the one published for that version.
// When the CLI is released again: bump CLI_VERSION and replace the hashes from the new release.
export const REPO = "oratiostudio/worktree-explorer";
export const CLI_VERSION = "0.3.0";

export interface Asset {
  /** Rust target triple, as it appears in the archive name. */
  target: string;
  ext: "tar.gz" | "zip";
  sha256: string;
  /** The program's file name inside the archive. */
  bin: string;
}

const ASSETS: Record<string, Asset> = {
  "darwin-arm64": { target: "aarch64-apple-darwin", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "4f7da490dc006755c36f887819274a443e704e32959a7956e1b91c095b50bd1d" },
  "darwin-x64": { target: "x86_64-apple-darwin", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "8c9d8571c947cf3c4c6fd1f8c0857a35e1e9285fb3c92d67214edb76eabc3f28" },
  "linux-x64": { target: "x86_64-unknown-linux-gnu", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "10bee23f798880f5b10b64aea9bc950e9f931041f98deda7191949d26fc7653e" },
  "win32-x64": { target: "x86_64-pc-windows-msvc", ext: "zip", bin: "worktree-explorer-cli.exe", sha256: "6db6eca69ae99ee1c9349841d17c4fb2e99b97056ecde85f53b12f427030e101" },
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

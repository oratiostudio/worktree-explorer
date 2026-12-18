// The command-line tool this extension downloads when it is not already installed. The version and
// every file's SHA-256 are pinned here, taken from the matching GitHub release's `.sha256` files, so a
// downloaded file is accepted only if it is byte-for-byte the one published for that version.
// When the CLI is released again: bump CLI_VERSION and replace the hashes from the new release.
export const REPO = "oratiostudio/worktree-explorer";
export const CLI_VERSION = "0.3.1";

export interface Asset {
  /** Rust target triple, as it appears in the archive name. */
  target: string;
  ext: "tar.gz" | "zip";
  sha256: string;
  /** The program's file name inside the archive. */
  bin: string;
}

const ASSETS: Record<string, Asset> = {
  "darwin-arm64": { target: "aarch64-apple-darwin", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "70af823ac1f5d5cebc58e3d1904bb9e44e9e8c9ada2e4747cbfd0fdd5cfb37ae" },
  "darwin-x64": { target: "x86_64-apple-darwin", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "d67b0ded70e36b29864ce2b9910d4a57ba95c23106e5e610c7ce303e7c83586a" },
  "linux-x64": { target: "x86_64-unknown-linux-gnu", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "a4a98a9832dab7b3b052456075a12eaf2271c42830a66575f5c68cd702754e1d" },
  "win32-x64": { target: "x86_64-pc-windows-msvc", ext: "zip", bin: "worktree-explorer-cli.exe", sha256: "0a856b11a1a71db570233c71aca4554d8702f2be2240b5edc2459c92c8814857" },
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

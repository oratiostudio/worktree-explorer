// The command-line tool this extension downloads when it is not already installed. The version and
// every file's SHA-256 are pinned here, taken from the matching GitHub release's `.sha256` files, so a
// downloaded file is accepted only if it is byte-for-byte the one published for that version.
// When the CLI is released again: bump CLI_VERSION and replace the hashes from the new release.
export const REPO = "oratiostudio/worktree-explorer";
export const CLI_VERSION = "0.5.0";

export interface Asset {
  /** Rust target triple, as it appears in the archive name. */
  target: string;
  ext: "tar.gz" | "zip";
  sha256: string;
  /** The program's file name inside the archive. */
  bin: string;
}

const ASSETS: Record<string, Asset> = {
  "darwin-arm64": { target: "aarch64-apple-darwin", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "1fbd101b1e1a7ce66455b18abef4691587167053d08f78c1f6cf86d526cb6ac4" },
  "darwin-x64": { target: "x86_64-apple-darwin", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "ad2b83a7c823a198e4251ca00c3a526912e307998df25b07fa45b9f4952cc414" },
  "linux-x64": { target: "x86_64-unknown-linux-gnu", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "c57db3f1d6f75a4fc352277c946f16550979e300053b5311db651c9664c0c652" },
  "win32-x64": { target: "x86_64-pc-windows-msvc", ext: "zip", bin: "worktree-explorer-cli.exe", sha256: "8925c36a8f917a7f33483324d86d0f49c721888ae18080aeacee29957360cdf6" },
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

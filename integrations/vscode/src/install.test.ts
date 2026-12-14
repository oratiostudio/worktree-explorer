import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as http from "node:http";
import * as os from "node:os";
import * as path from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { downloadVerified, installCli, reportsVersion, sha256Hex, type FetchLike } from "./install";
import { names, type Asset } from "./release";

const fake = (over: { ok?: boolean; status?: number; body?: Buffer; length?: string }): FetchLike => async () => ({
  ok: over.ok ?? true,
  status: over.status ?? 200,
  headers: { get: (n) => (n.toLowerCase() === "content-length" ? (over.length ?? null) : null) },
  arrayBuffer: async () => {
    const b = over.body ?? Buffer.from("");
    return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength) as ArrayBuffer;
  },
});

describe("sha256Hex", () => {
  it("matches the standard test vector", () => {
    expect(sha256Hex(Buffer.from("abc"))).toBe("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
  });
});

describe("downloadVerified", () => {
  const body = Buffer.from("hello");
  const good = sha256Hex(body);
  it("returns the bytes when the checksum matches", async () => {
    expect((await downloadVerified("https://x/y", good, fake({ body }))).toString()).toBe("hello");
  });
  it("rejects a file whose checksum differs", async () => {
    await expect(downloadVerified("https://x/y", "0".repeat(64), fake({ body }))).rejects.toThrow(/checksum/);
  });
  it("rejects an HTTP error and an oversize file", async () => {
    await expect(downloadVerified("https://x/y", good, fake({ ok: false, status: 404 }))).rejects.toThrow(/HTTP 404/);
    await expect(downloadVerified("https://x/y", good, fake({ body, length: String(100 * 1024 * 1024) }))).rejects.toThrow(/larger/);
  });
});

describe.skipIf(process.platform === "win32")("installCli", () => {
  let dir = "";
  let server: http.Server;
  let base = "";
  let asset: Asset;
  beforeAll(async () => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "wte-test-"));
    asset = { target: "test-target", ext: "tar.gz", bin: "worktree-explorer-cli", sha256: "" };
    const { archive, dir: inner } = names(asset);
    fs.mkdirSync(path.join(dir, "src", inner), { recursive: true });
    fs.writeFileSync(path.join(dir, "src", inner, asset.bin), "#!/bin/sh\necho 'worktree-explorer-cli 0.1.0'\n");
    fs.chmodSync(path.join(dir, "src", inner, asset.bin), 0o644); // proves the installer sets the executable bit
    execFileSync("tar", ["-czf", path.join(dir, archive), "-C", path.join(dir, "src"), inner]);
    asset.sha256 = sha256Hex(fs.readFileSync(path.join(dir, archive)));
    server = http.createServer((req, res) => {
      if (req.url === `/${archive}`) res.end(fs.readFileSync(path.join(dir, archive)));
      else {
        res.statusCode = 404;
        res.end();
      }
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    base = `http://127.0.0.1:${(server.address() as { port: number }).port}`;
  });
  afterAll(() => {
    server.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it("downloads, verifies, unpacks, makes it executable and runs", async () => {
    const dest = path.join(dir, "installed");
    const file = await installCli(dest, asset, { baseUrl: base });
    expect(file).toBe(path.join(dest, asset.bin));
    expect(fs.statSync(file).mode & 0o111).not.toBe(0);
    expect(await reportsVersion(file, "0.1.0")).toBe(true);
    expect(await reportsVersion(file, "9.9.9")).toBe(false);
  });
  it("installs nothing when the checksum is wrong", async () => {
    const dest = path.join(dir, "bad");
    await expect(installCli(dest, { ...asset, sha256: "0".repeat(64) }, { baseUrl: base })).rejects.toThrow(/checksum/);
    expect(fs.existsSync(dest)).toBe(false);
  });
  it("fails clearly when the file is not there", async () => {
    await expect(installCli(path.join(dir, "none"), asset, { baseUrl: `${base}/missing` })).rejects.toThrow(/HTTP 404/);
  });
});

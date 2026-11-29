#!/usr/bin/env -S deno run --allow-net --allow-read --allow-write
// Copyright 2026 the Denext authors. MIT license.
// deno-lint-ignore-file no-console

// denext: regenerate cli/laufey_sums.lock from a Brainwires/laufey release's
// SHA256SUMS, checking every digest out of band by downloading the archive and
// hashing it here, so the unsigned SHA256SUMS is never trusted on its own.
// The lock records the release (`# version:`) and the tag's commit
// (`# commit:`); cli/build.rs requires both to match the laufey pin in the
// workspace Cargo.lock. See tools/README.md ("denext/update_laufey_sums.ts").
//
// No imports beyond node:crypto: it runs on whatever Deno a host has.

import { createHash } from "node:crypto";

const USAGE = `\
Usage: deno run -A tools/denext/update_laufey_sums.ts [options] <tag>

Resolves <tag> (e.g. v0.9.1) of the laufey release repository to its commit,
fetches the release's SHA256SUMS, downloads every laufey-* archive it lists,
checks each archive's SHA-256 against it, and writes cli/laufey_sums.lock.
Refuses when the workspace Cargo.lock's laufey pin is not that release (crate
version <tag> at the tag's commit), since cli/build.rs would then fail.

Options:
  --repo <o/n>     the laufey repository (default Brainwires/laufey)
  --lock <path>    the lock to write (default cli/laufey_sums.lock)
  --no-pin-check   skip the Cargo.lock comparison (preparing a lock ahead of
                   the pin move)
  --check          verify the existing lock against the release, write nothing
  -h, --help       this text`;

const ROOT = new URL("../../", import.meta.url);
const ARCHIVE = /^laufey-[a-z0-9]+-[a-z0-9_]+-[a-z0-9_-]+\.(tar\.gz|zip)$/;

interface Options {
  tag: string;
  repo: string;
  lock: string;
  pinCheck: boolean;
  check: boolean;
}

function parseArgs(args: string[]): Options {
  const opts: Partial<Options> = {
    repo: "Brainwires/laufey",
    lock: new URL("cli/laufey_sums.lock", ROOT).pathname,
    pinCheck: true,
    check: false,
  };
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    const value = () => {
      const v = args[++i];
      if (v === undefined) fail(`${a} needs a value\n\n${USAGE}`);
      return v;
    };
    if (a === "-h" || a === "--help") {
      console.log(USAGE);
      Deno.exit(0);
    } else if (a === "--repo") opts.repo = value();
    else if (a === "--lock") opts.lock = value();
    else if (a === "--no-pin-check") opts.pinCheck = false;
    else if (a === "--check") opts.check = true;
    else if (a.startsWith("-")) fail(`unknown option ${a}\n\n${USAGE}`);
    else if (opts.tag) fail(`one tag only\n\n${USAGE}`);
    else opts.tag = a;
  }
  if (!opts.tag || !/^v\d+\.\d+\.\d+$/.test(opts.tag)) {
    fail(`a release tag like v0.9.1 is required\n\n${USAGE}`);
  }
  if (!/^[\w.-]+\/[\w.-]+$/.test(opts.repo!)) fail(`bad --repo ${opts.repo}`);
  return opts as Options;
}

function fail(message: string): never {
  console.error(`update_laufey_sums: ${message}`);
  Deno.exit(1);
}

async function get(url: string, accept?: string): Promise<Response> {
  const headers: Record<string, string> = { "user-agent": "denext-tools" };
  if (accept) headers.accept = accept;
  for (let attempt = 1;; attempt++) {
    try {
      const res = await fetch(url, { headers });
      if (res.ok) return res;
      await res.body?.cancel();
      if (res.status === 404 || attempt === 3) {
        fail(`GET ${url}: HTTP ${res.status}`);
      }
    } catch (e) {
      if (attempt === 3) fail(`GET ${url}: ${e}`);
    }
    await new Promise((r) => setTimeout(r, 3000 * attempt));
  }
}

/** The commit a tag points at (annotated tags are peeled by the API). */
async function tagCommit(repo: string, tag: string): Promise<string> {
  const res = await get(
    `https://api.github.com/repos/${repo}/commits/${tag}`,
    "application/vnd.github.sha",
  );
  const sha = (await res.text()).trim();
  if (!/^[0-9a-f]{40}$/.test(sha)) fail(`${repo}@${tag}: no commit (${sha})`);
  return sha;
}

/** `<file> -> <hex>` for every laufey archive a SHA256SUMS lists. */
export function parseSums(text: string): Map<string, string> {
  const out = new Map<string, string>();
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (!line || line.startsWith("#")) continue;
    const m = /^([0-9a-fA-F]{64})\s+\*?(\S+)$/.exec(line);
    if (!m) fail(`unreadable SHA256SUMS line: ${line}`);
    const file = m[2].replace(/^.*\//, "");
    if (!ARCHIVE.test(file)) continue;
    if (out.has(file)) fail(`SHA256SUMS lists ${file} twice`);
    out.set(file, m[1].toLowerCase());
  }
  return out;
}

/** The laufey pin of the workspace Cargo.lock: crate version and git rev. */
export function lockPin(
  cargoLock: string,
): { version: string; rev?: string } | undefined {
  const block =
    /\nname = "laufey"\nversion = "([^"]+)"\n(?:source = "([^"]*)"\n)?/
      .exec(cargoLock);
  if (!block) return undefined;
  const rev = /^git\+https:\/\/github\.com\/[^?]+\?rev=([0-9a-f]{40})#/.exec(
    block[2] ?? "",
  )?.[1];
  return { version: block[1], rev };
}

async function sha256Of(url: string): Promise<string> {
  const res = await get(url);
  const hash = createHash("sha256");
  for await (const chunk of res.body!) hash.update(chunk);
  return hash.digest("hex");
}

export function renderLock(
  repo: string,
  tag: string,
  commit: string,
  sums: Map<string, string>,
): string {
  const lines = [...sums].sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0)
    .map(([file, hex]) => `${hex}  ${file}`);
  return `# Pinned SHA-256 digests for Laufey backend archives.
#
# This file is the trust anchor for \`deno desktop\` backend downloads. Each
# entry pins the digest of an archive published at:
#   https://github.com/${repo}/releases/download/v<LAUFEY_VERSION>/<file>
# \`LAUFEY_VERSION\` comes from the workspace \`Cargo.lock\` (the \`laufey\` crate,
# pinned to the release tag's commit in cli/rt_desktop/Cargo.toml).
# Generated by tools/denext/update_laufey_sums.ts from the release's
# SHA256SUMS, each digest checked by downloading the archive and hashing it,
# which removes the TOFU on the unsigned SHA256SUMS. Regenerate it with that
# script whenever the laufey pin moves; never edit the digests by hand.
#
# Format: GNU \`sha256sum\` style, one \`<hex>  <filename>\` per line.
# The version directive below must equal LAUFEY_VERSION, and the commit
# directive the laufey rev in Cargo.lock; cli/build.rs fails the build on
# either mismatch, so a stale lock is a compile error.
#
# version: ${tag}
# commit: ${commit}

${lines.join("\n")}
`;
}

async function main() {
  const opts = parseArgs(Deno.args);
  const { repo, tag } = opts;

  const commit = await tagCommit(repo, tag);
  console.log(`${repo} ${tag} is ${commit}`);

  if (opts.pinCheck) {
    const pin = lockPin(
      await Deno.readTextFile(new URL("Cargo.lock", ROOT)),
    );
    if (!pin) fail("no laufey package in Cargo.lock");
    if (`v${pin.version}` !== tag || pin.rev !== commit) {
      fail(
        `Cargo.lock pins laufey ${pin.version} at ${
          pin.rev ?? "(no git rev)"
        }, ` +
          `not ${tag} at ${commit}: move cli/rt_desktop/Cargo.toml's rev to ` +
          `${commit} and run \`cargo update -p laufey\` first (or pass --no-pin-check)`,
      );
    }
  }

  const base = `https://github.com/${repo}/releases/download/${tag}`;
  const sums = parseSums(await (await get(`${base}/SHA256SUMS`)).text());
  if (sums.size === 0) fail(`${base}/SHA256SUMS lists no laufey archives`);

  let bad = 0;
  for (const [file, want] of sums) {
    const got = await sha256Of(`${base}/${file}`);
    const ok = got === want;
    console.log(`${ok ? "ok  " : "FAIL"} ${file} ${got}`);
    if (!ok) {
      console.error(`  SHA256SUMS says ${want}`);
      bad++;
    }
  }
  if (bad) fail(`${bad} archive(s) do not match the release's SHA256SUMS`);

  const text = renderLock(repo, tag, commit, sums);
  if (opts.check) {
    const current = await Deno.readTextFile(opts.lock);
    if (current !== text) fail(`${opts.lock} is not the lock for ${tag}`);
    console.log(`${opts.lock} matches ${tag}`);
    return;
  }
  await Deno.writeTextFile(opts.lock, text);
  console.log(`wrote ${opts.lock}: ${sums.size} archives of ${tag}`);
}

if (import.meta.main) await main();

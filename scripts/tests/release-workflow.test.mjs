import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import test from "node:test";

// This fork keeps one workflow: the Windows release. Everything else (checks,
// nightly runs, unsigned test packages, website, WinGet, SignPath) is upstream's
// and is not part of this repository.
const workflows = readdirSync(new URL("../../.github/workflows/", import.meta.url));
const workflow = readFileSync(new URL("../../.github/workflows/release.yml", import.meta.url), "utf8");

const UPDATE_SIGNING_SECRETS = ["TAURI_SIGNING_PRIVATE_KEY", "TAURI_SIGNING_PRIVATE_KEY_PASSWORD", "ARGUS_PQ_SIGNING_KEY"];

test("the only workflow is the release, and only a version tag starts it", () => {
  assert.deepEqual(workflows, ["release.yml"], "本仓库只保留 Windows 发版工作流");
  const events = /^on:\r?\n((?:[ \t]+\S.*\r?\n)*)/m.exec(workflow)?.[1] ?? "";
  assert.deepEqual([...events.matchAll(/^ {2}([A-Za-z_]+):/gm)].map((match) => match[1]), ["push"], "只应由 push 触发");
  assert.match(events, /tags: \["v\*"\]/, "只应由版本标签触发");
});

test("every action is pinned to a commit SHA", () => {
  for (const [, ref] of workflow.matchAll(/\buses:\s*([^\s#]+)/g))
    assert.match(ref, /@[0-9a-f]{40}$/, `动作没有固定到提交 SHA：${ref}`);
});

test("the release needs no update signing keys", () => {
  const names = [...workflow.matchAll(/\bsecrets\s*(?:\.\s*(\w+)|\[\s*['"]([^'"]+)['"]\s*\])/g)].map((match) =>
    (match[1] ?? match[2]).toUpperCase(),
  );
  for (const name of UPDATE_SIGNING_SECRETS) assert(!names.includes(name), `发布工作流仍引用 ${name}`);
});

test("the x64 build publishes the installer, the portable executable and their checksums", () => {
  assert.match(workflow, /runs-on: windows-latest/);
  assert.match(workflow, /node scripts\/build\.mjs --installer --arch x64/);
  assert.match(workflow, /Argus_\$\{VERSION\}_x64-setup\.exe/);
  assert.match(workflow, /staged\/Argus_\$\{VERSION\}_x64\.exe/);
  assert.match(workflow, /sha256sum -- \* > SHA256SUMS\.txt/);
  assert.match(workflow, /node scripts\/uninstall-smoke\.mjs/);

  // Publishing waits for the build and keeps the tag it verified.
  assert.match(workflow, /^ {2}publish:\r?\n(?: {4}.*\r?\n)*? {4}needs: build$/m);
  assert.match(workflow, /gh release create "\$GITHUB_REF_NAME" assets\/\* --verify-tag/);
});

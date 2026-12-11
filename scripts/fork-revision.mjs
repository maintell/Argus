// This fork's own revision after the upstream version: 0.8.0.1, 0.8.0.2 and so
// on. `resources/app.json` holds it (`revision`); the build shows it in the
// About page and the file version, while version comparisons keep using the
// upstream version alone.
//
//   node scripts/fork-revision.mjs          what this build shows
//   node scripts/fork-revision.mjs bump     the next build's number
import { readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { t } from "./lib/console-language.mjs";

const root = resolve(import.meta.dirname, "..");
const manifest = join(root, "resources/app.json");

/** The version this build shows: `0.8.0.1`. */
export function shown() {
  const app = JSON.parse(readFileSync(manifest, "utf8"));
  return `${app.version}.${app.revision ?? 0}`;
}

/** Adds one to the revision and writes it back, keeping the file's layout. */
export function bump() {
  const text = readFileSync(manifest, "utf8");
  const app = JSON.parse(text);
  const next = (app.revision ?? 0) + 1;
  // Rewrite only the number: the manifest's formatting is hand-kept.
  const replaced = text.replace(/("revision"\s*:\s*)(\d+)/, `$1${next}`);
  if (replaced === text && !/"revision"\s*:/.test(text)) {
    console.error(t("resources/app.json 里没有 revision 字段", "resources/app.json has no revision field"));
    process.exit(1);
  }
  writeFileSync(manifest, replaced);
  return `${app.version}.${next}`;
}

const [command] = process.argv.slice(2);
if (command === "bump") {
  const version = bump();
  console.log(t(`版本号已增至 ${version}`, `version is now ${version}`));
} else if (command === undefined || command === "show") {
  console.log(t(`当前版本号 ${shown()}`, `current version ${shown()}`));
} else {
  console.error(t("用法：node scripts/fork-revision.mjs [show|bump]", "usage: node scripts/fork-revision.mjs [show|bump]"));
  process.exit(2);
}
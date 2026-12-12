// The minisign (Ed25519) signatures the updater checks: an installer or the
// release notes sign the file's bytes, and the trusted comment names the
// version, so a signature cannot be moved to another release. The app decodes
// both texts with `minisign-verify`; Tauri stores them base64-encoded in
// `resources/app.json` (public key) and in the manifest (signature).
import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, sign, verify } from "node:crypto";

const ALGORITHM = Buffer.from("Ed");
const KEY_ID_BYTES = 8;
const SEED_BYTES = 32;
const SIGNATURE_BYTES = 64;
// PKCS#8 / SubjectPublicKeyInfo wrappers for a raw Ed25519 key.
const PKCS8_PREFIX = Buffer.from("302e020100300506032b657004220420", "hex");
const SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

/** A fresh signing key: its secret seed and the id both texts carry. */
export function generateKey() {
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  return {
    seed: Buffer.from(privateKey.export({ format: "der", type: "pkcs8" })).subarray(PKCS8_PREFIX.length),
    publicKey: Buffer.from(publicKey.export({ format: "der", type: "spki" })).subarray(SPKI_PREFIX.length),
    keyId: createHash("sha256").update(publicKey.export({ format: "der", type: "spki" })).digest().subarray(0, KEY_ID_BYTES),
  };
}

const privateKeyOf = (seed) => createPrivateKey({ format: "der", type: "pkcs8", key: Buffer.concat([PKCS8_PREFIX, seed]) });
const publicKeyOf = (raw) => createPublicKey({ format: "der", type: "spki", key: Buffer.concat([SPKI_PREFIX, raw]) });

/**
 * The secret the release workflow keeps: `keyId` and `seed` as one base64
 * string. Never write it into the repository.
 */
export function encodeSecret({ seed, keyId }) {
  return Buffer.concat([keyId, seed]).toString("base64");
}

export function decodeSecret(text) {
  const raw = Buffer.from(text.trim(), "base64");
  if (raw.length !== KEY_ID_BYTES + SEED_BYTES) throw new Error("the signing key is not a key id and a 32-byte seed");
  return { keyId: raw.subarray(0, KEY_ID_BYTES), seed: raw.subarray(KEY_ID_BYTES) };
}

/** The minisign public key file, as minisign-verify reads it back. */
export function publicKeyText({ publicKey, keyId }) {
  const body = Buffer.concat([ALGORITHM, keyId, publicKey]).toString("base64");
  return `untrusted comment: argus release key\n${body}\n`;
}

/** What `resources/app.json` stores: base64 of the public key file, as Tauri writes it. */
export function embeddedPubkey(key) {
  return Buffer.from(publicKeyText(key)).toString("base64");
}

/** The signature of `data`, base64 of the minisign signature file. */
export function signFile(data, { seed, keyId }, version) {
  const signature = sign(null, data, privateKeyOf(seed));
  if (signature.length !== SIGNATURE_BYTES) throw new Error("unexpected Ed25519 signature length");
  const trusted = `timestamp:${Math.floor(Date.now() / 1000)}\tversion:${version.replace(/^v/, "")}`;
  const global = sign(null, Buffer.concat([signature, Buffer.from(trusted)]), privateKeyOf(seed));
  const text = [
    "untrusted comment: signature from argus release key",
    Buffer.concat([ALGORITHM, keyId, signature]).toString("base64"),
    `trusted comment: ${trusted}`,
    global.toString("base64"),
    "",
  ].join("\n");
  return Buffer.from(text).toString("base64");
}

/** Whether `data` carries `signature` from `key` (the check the app makes), for tests. */
export function verifyFile(data, signature, key) {
  const lines = Buffer.from(signature, "base64").toString("utf8").split("\n");
  const raw = Buffer.from(lines[1] ?? "", "base64");
  if (raw.length !== ALGORITHM.length + KEY_ID_BYTES + SIGNATURE_BYTES) return false;
  if (!raw.subarray(2, 2 + KEY_ID_BYTES).equals(key.keyId)) return false;
  return verify(null, data, publicKeyOf(key.publicKey), raw.subarray(2 + KEY_ID_BYTES));
}
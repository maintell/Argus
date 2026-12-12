// The updater takes only releases signed with the key in resources/app.json,
// so the signing code is what makes a published release installable at all.
import assert from "node:assert/strict";
import { test } from "node:test";
import { decodeSecret, embeddedPubkey, encodeSecret, generateKey, signFile, verifyFile } from "../lib/minisign.mjs";

test("a signature covers the file and the version it names", () => {
  const key = generateKey();
  const data = Buffer.from("installer bytes");
  const signature = signFile(data, key, "0.8.0.2");
  assert.ok(verifyFile(data, signature, key));
  // Another file, another key, another version: all rejected, the last of them
  // by the trusted comment the app reads back.
  assert.equal(verifyFile(Buffer.from("other bytes"), signature, key), false);
  assert.equal(verifyFile(data, signature, generateKey()), false);
  const text = Buffer.from(signature, "base64").toString("utf8");
  assert.ok(text.includes("version:0.8.0.2"));
  assert.ok(text.split("\n")[0].startsWith("untrusted comment: signature from argus release key"));
});

test("the stored secret and the embedded public key round-trip", () => {
  const key = generateKey();
  const restored = decodeSecret(encodeSecret(key));
  assert.deepEqual(restored.keyId, key.keyId);
  assert.deepEqual(restored.seed, key.seed);
  // The app base64-decodes the text again (update_signature.rs).
  const text = Buffer.from(embeddedPubkey(key), "base64").toString("utf8");
  const [comment, body] = text.trimEnd().split("\n");
  assert.ok(comment.startsWith("untrusted comment:"));
  const raw = Buffer.from(body, "base64");
  assert.equal(raw.length, 2 + 8 + 32);
  assert.equal(raw.subarray(0, 2).toString(), "Ed");
  assert.deepEqual(raw.subarray(2, 10), key.keyId);
  assert.deepEqual(raw.subarray(10), key.publicKey);
});

test("a secret of the wrong length is not a key", () => {
  assert.throws(() => decodeSecret(Buffer.alloc(8).toString("base64")));
});
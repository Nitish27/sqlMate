import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import { verifyUpdaterSignature } from "./verify-updater-signature.mjs";

// Made once with a throwaway key: `tauri signer generate --ci -p fixture`, then `tauri signer sign -p fixture`.
const fixture = (name) => readFileSync(new URL(`./fixtures/updater-signature/${name}`, import.meta.url));
const file = fixture("sample.txt");
const signature = fixture("sample.txt.sig").toString("utf8");
const publicKey = fixture("sample.pub").toString("utf8");
const config = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"));
const appPublicKey = config.plugins.updater.pubkey;

const editSignature = (edit) => {
  const lines = Buffer.from(signature, "base64").toString("utf8").split("\n");
  edit(lines);
  return Buffer.from(lines.join("\n"), "utf8").toString("base64");
};

test("accepts the signature the Tauri CLI made for this file", () => {
  assert.equal(verifyUpdaterSignature(file, signature, publicKey), true);
});

test("rejects the file with one byte changed", () => {
  const changed = Buffer.from(file);
  changed[0] ^= 1;
  assert.equal(verifyUpdaterSignature(changed, signature, publicKey), false);
});

test("rejects a signature made with another key (the app's own key here)", () => {
  assert.equal(verifyUpdaterSignature(file, signature, appPublicKey), false);
});

test("rejects a changed trusted comment", () => {
  const changed = editSignature((lines) => {
    lines[2] = lines[2].replace("timestamp:", "timestamp:1");
  });
  assert.equal(verifyUpdaterSignature(file, changed, publicKey), false);
});

test("throws on text that is not a minisign signature", () => {
  const notASignature = Buffer.from("hello\n").toString("base64");
  assert.throws(() => verifyUpdaterSignature(file, notASignature, publicKey), /Not a minisign signature/);
});

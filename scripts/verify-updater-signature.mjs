import { createHash, createPublicKey, verify } from "node:crypto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

// Tauri's updater keys and signatures are minisign text, base64-encoded once more.
const lines = (encoded) => Buffer.from(encoded.trim(), "base64").toString("utf8").split("\n").map((line) => line.trimEnd());

const ed25519 = (raw) =>
  createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: raw.toString("base64url") }, format: "jwk" });

export function parsePublicKey(encoded) {
  const [comment, body] = lines(encoded);
  if (!comment?.startsWith("untrusted comment:") || !body) throw new Error("Not a minisign public key");
  const bytes = Buffer.from(body, "base64");
  if (bytes.length !== 42 || bytes.subarray(0, 2).toString("latin1") !== "Ed") throw new Error("Not an Ed25519 minisign public key");
  return { keyId: bytes.subarray(2, 10), key: ed25519(bytes.subarray(10)) };
}

/** True when `signature` (the contents of a .sig file) was made for exactly these bytes with this public key. */
export function verifyUpdaterSignature(fileBytes, signature, publicKey) {
  const { keyId, key } = parsePublicKey(publicKey);
  const [untrusted, body, trusted, global] = lines(signature);
  if (!untrusted?.startsWith("untrusted comment:") || !body || !trusted?.startsWith("trusted comment: ") || !global) {
    throw new Error("Not a minisign signature");
  }
  const bytes = Buffer.from(body, "base64");
  if (bytes.length !== 74) throw new Error("Not a minisign signature");
  const algorithm = bytes.subarray(0, 2).toString("latin1");
  if (algorithm !== "Ed" && algorithm !== "ED") throw new Error(`Unknown signature algorithm ${algorithm}`);
  if (!bytes.subarray(2, 10).equals(keyId)) return false;
  const sig = bytes.subarray(10);
  // "ED" signs the BLAKE2b-512 hash of the file; legacy "Ed" signs the file itself.
  const message = algorithm === "ED" ? createHash("blake2b512").update(fileBytes).digest() : fileBytes;
  if (!verify(null, message, key, sig)) return false;
  // The trusted comment (timestamp and file name) is covered by a second signature.
  const trustedComment = Buffer.from(trusted.slice("trusted comment: ".length), "utf8");
  return verify(null, Buffer.concat([sig, trustedComment]), key, Buffer.from(global, "base64"));
}

// node scripts/verify-updater-signature.mjs <file> [<file>...]
// Checks <file>.sig against the updater public key in src-tauri/tauri.conf.json.
if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  const files = process.argv.slice(2);
  if (files.length === 0) {
    console.error("Usage: node scripts/verify-updater-signature.mjs <file> [<file>...]");
    process.exit(2);
  }
  const config = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"));
  const publicKey = config.plugins.updater.pubkey;
  let failed = false;
  for (const file of files) {
    const ok = verifyUpdaterSignature(readFileSync(file), readFileSync(`${file}.sig`, "utf8"), publicKey);
    console.log(`${ok ? "ok  " : "FAIL"} ${file}`);
    failed ||= !ok;
  }
  process.exit(failed ? 1 : 0);
}

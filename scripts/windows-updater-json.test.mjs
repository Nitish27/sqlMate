import assert from "node:assert/strict";
import test from "node:test";

import { WINDOWS_KEYS, assetUrl, withWindowsEntries } from "./windows-updater-json.mjs";

const api = (id) => `https://api.github.com/repos/Nitish27/sqlMate/releases/assets/${id}`;
const nsis = { url: api(11), signature: "c2lnLW5zaXM=\n" };
const msi = { url: api(12), signature: "c2lnLW1zaQ==" };
const input = {
  version: "0.25.0",
  notes: "Windows installers and signed updater artifacts for SqlMate.",
  pubDate: "2027-01-05T10:00:00.000Z",
  nsis,
  msi,
};

test("without a draft latest.json, writes the three Windows entries, NSIS for older apps", () => {
  const latest = withWindowsEntries(null, input);
  assert.deepEqual(latest, {
    version: "0.25.0",
    notes: input.notes,
    pub_date: input.pubDate,
    platforms: {
      "windows-x86_64": { signature: "c2lnLW5zaXM=", url: api(11) },
      "windows-x86_64-nsis": { signature: "c2lnLW5zaXM=", url: api(11) },
      "windows-x86_64-msi": { signature: "c2lnLW1zaQ==", url: api(12) },
    },
  });
  assert.deepEqual(Object.keys(latest.platforms), WINDOWS_KEYS);
});

test("keeps what release-macos already wrote and replaces old Windows entries", () => {
  const mac = { signature: "bWFj", url: api(5) };
  const existing = {
    version: "0.25.0",
    notes: "Notes from the macOS run",
    pub_date: "2027-01-05T09:00:00.000Z",
    platforms: { "darwin-universal": mac, "windows-x86_64": { signature: "b2xk", url: api(1) } },
  };
  const latest = withWindowsEntries(existing, input);
  assert.equal(latest.notes, "Notes from the macOS run");
  assert.equal(latest.pub_date, "2027-01-05T09:00:00.000Z");
  assert.deepEqual(Object.keys(latest.platforms), [...WINDOWS_KEYS, "darwin-universal"]);
  assert.deepEqual(latest.platforms["darwin-universal"], mac);
  assert.equal(latest.platforms["windows-x86_64"].url, api(11));
});

test("refuses a draft latest.json for another version", () => {
  assert.throws(() => withWindowsEntries({ version: "0.24.2", platforms: {} }, input), /is for 0\.24\.2, not 0\.25\.0/);
});

test("refuses an empty signature or a URL that is not a release asset", () => {
  assert.throws(() => withWindowsEntries(null, { ...input, msi: { ...msi, signature: " \n" } }), /Missing updater signature/);
  const pageUrl = "https://github.com/Nitish27/sqlMate/releases/download/v0.25.0/SqlMate_0.25.0_x64-setup.exe";
  assert.throws(() => withWindowsEntries(null, { ...input, nsis: { ...nsis, url: pageUrl } }), /Unexpected asset URL/);
});

test("finds the uploaded installer's API URL and checks its size", () => {
  const release = { assets: [{ name: "SqlMate_0.25.0_x64-setup.exe", size: 2048, url: api(11) }] };
  assert.equal(assetUrl(release, "SqlMate_0.25.0_x64-setup.exe", 2048), api(11));
  assert.throws(() => assetUrl(release, "SqlMate_0.25.0_x64-setup.exe", 4096), /is 2048 bytes, the local file is 4096/);
  assert.throws(() => assetUrl(release, "SqlMate_0.25.0_x64_en-US.msi", 1), /Missing release asset/);
});

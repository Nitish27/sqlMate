import { readFileSync, statSync, writeFileSync } from "node:fs";
import { basename, resolve } from "node:path";
import { pathToFileURL } from "node:url";

/** The keys this workflow owns in latest.json. "windows-x86_64" is what older apps ask for; it gets the NSIS installer. */
export const WINDOWS_KEYS = ["windows-x86_64", "windows-x86_64-nsis", "windows-x86_64-msi"];

const API_ASSET_URL = /^https:\/\/api\.github\.com\/repos\/[^/]+\/[^/]+\/releases\/assets\/\d+$/;

/**
 * The API URL of an uploaded installer. The updater downloads it with `Accept: application/octet-stream`, which works
 * while the release is still a draft (tauri-action wrote the same URLs). The size check catches a stale upload.
 */
export function assetUrl(release, name, size) {
  const asset = release.assets?.find((item) => item.name === name);
  if (!asset) throw new Error(`Missing release asset: ${name}`);
  if (asset.size !== size) throw new Error(`Release asset ${name} is ${asset.size} bytes, the local file is ${size}`);
  if (!API_ASSET_URL.test(asset.url)) throw new Error(`Unexpected asset URL for ${name}: ${asset.url}`);
  return asset.url;
}

const entry = ({ url, signature }) => {
  if (!API_ASSET_URL.test(url)) throw new Error(`Unexpected asset URL: ${url}`);
  if (typeof signature !== "string" || signature.trim() === "") throw new Error("Missing updater signature");
  return { signature: signature.trim(), url };
};

/**
 * latest.json with this release's Windows entries. Whatever else the draft's latest.json already holds (the macOS
 * entries, the notes and the date, when release-macos ran first) is kept as it is.
 */
export function withWindowsEntries(existing, { version, notes, pubDate, nsis, msi }) {
  if (existing && existing.version !== version) {
    throw new Error(`The draft's latest.json is for ${existing.version}, not ${version}`);
  }
  const others = Object.entries(existing?.platforms ?? {}).filter(([key]) => !WINDOWS_KEYS.includes(key));
  return {
    version,
    notes: existing?.notes ?? notes,
    pub_date: existing?.pub_date ?? pubDate,
    platforms: {
      "windows-x86_64": entry(nsis),
      "windows-x86_64-nsis": entry(nsis),
      "windows-x86_64-msi": entry(msi),
      ...Object.fromEntries(others),
    },
  };
}

// node scripts/windows-updater-json.mjs <release.json> <draft latest.json, or -> <setup.exe> <.msi> <output>
// release.json is `gh api repos/<owner>/<repo>/releases/<id>` after the installers were uploaded; each installer's
// updater signature is read from <installer>.sig next to it.
if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  const [releasePath, existingPath, nsisPath, msiPath, outputPath] = process.argv.slice(2);
  if (!outputPath) {
    console.error("Usage: node scripts/windows-updater-json.mjs <release.json> <latest.json|-> <setup.exe> <.msi> <output>");
    process.exit(2);
  }
  const release = JSON.parse(readFileSync(releasePath, "utf8"));
  if (typeof release.tag_name !== "string" || !/^v\d+\.\d+\.\d+$/.test(release.tag_name)) {
    throw new Error(`Invalid version tag: ${release.tag_name}`);
  }
  const existing = existingPath === "-" ? null : JSON.parse(readFileSync(existingPath, "utf8"));
  const installer = (path) => ({
    url: assetUrl(release, basename(path), statSync(path).size),
    signature: readFileSync(`${path}.sig`, "utf8"),
  });
  const latest = withWindowsEntries(existing, {
    version: release.tag_name.slice(1),
    notes: release.body ?? "",
    pubDate: new Date().toISOString(),
    nsis: installer(nsisPath),
    msi: installer(msiPath),
  });
  writeFileSync(outputPath, `${JSON.stringify(latest, null, 2)}\n`);
}

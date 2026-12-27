// Writes the update manifest (latest.json) for a release. It pairs the
// installer with the contents of its detached `.sig` file, which the app checks
// against the public key in src/updater.rs.
//
// Env:
//   ARTIFACTS_DIR  directory holding the collected release files (+ .sig)
//   REPO           owner/name, e.g. Skeptic-systems/Orion
//   TAG            release tag used in the download URL, e.g. v0.7.0
//   VERSION        plain semver written into the manifest, e.g. 0.7.0
//   NOTES          optional release notes string
//   OUT            output path for latest.json

import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const artifactsDir = process.env.ARTIFACTS_DIR;
const repo = process.env.REPO;
const tag = process.env.TAG;
const version = (process.env.VERSION || "").replace(/^v/, "");
const notes = process.env.NOTES || `Update to version ${version}.`;
const out = process.env.OUT || "latest.json";

if (!artifactsDir || !repo || !tag || !version) {
  console.error("Missing required env: ARTIFACTS_DIR, REPO, TAG, VERSION");
  process.exit(1);
}

const files = readdirSync(artifactsDir);
const installer = files.find((file) => file.endsWith("-setup.exe"));

if (!installer || !files.includes(`${installer}.sig`)) {
  console.error("No signed installer found; refusing to write an empty manifest.");
  process.exit(1);
}

const manifest = {
  version,
  notes,
  pub_date: new Date().toISOString(),
  platforms: {
    "windows-x86_64": {
      signature: readFileSync(join(artifactsDir, `${installer}.sig`), "utf8").trim(),
      url: `https://github.com/${repo}/releases/download/${tag}/${encodeURIComponent(installer)}`,
      // Needed by cargo-packager-updater; versions up to 0.9.1 ignore it.
      format: "nsis",
    },
  },
};

writeFileSync(out, `${JSON.stringify(manifest, null, 2)}\n`);
console.log(`Wrote ${out} for ${version}: ${installer}`);

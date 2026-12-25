// Builds the signed installer and latest.json for a release.
//
//   node installer/release.cjs             build into Z:/build/clipforge-installer, publish nothing
//   node installer/release.cjs --publish   and also create the GitHub release v<version>
//   node installer/release.cjs --url http://127.0.0.1:8765/   installer URL for a local test server
//
// Version comes from Cargo.toml, release notes from ../release-notes/<version>.md.
// Signing key: ~/.tauri/clipforge.key (or TAURI_SIGNING_PRIVATE_KEY), the same one as for earlier
// versions, otherwise they refuse the update.
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const HERE = __dirname;
const ROOT = path.join(HERE, "..");
const APP = ROOT;
const REPO = "BeanDx/FragLight";
const BUILD = process.env.CLIPFORGE_BUILD || "Z:/build/clipforge-native";
const OUTDIR = process.env.CLIPFORGE_INSTALLER_OUT || "Z:/build/clipforge-installer";
const publish = process.argv.includes("--publish");
const urlArg = process.argv.indexOf("--url");
const baseUrl = urlArg > 0 ? process.argv[urlArg + 1] : null;

const fail = (msg) => {
  console.error(`\nerror: ${msg}\n`);
  process.exit(1);
};
const run = (cmd, args, opts = {}) => {
  const r = spawnSync(cmd, args, { stdio: "inherit", ...opts });
  if (r.status !== 0) fail(`${cmd} ${args.join(" ")} failed`);
};

const version = fs.readFileSync(path.join(APP, "Cargo.toml"), "utf8").match(/^version\s*=\s*"([^"]+)"/m)[1];
const tag = `v${version}`;
const notesFile = path.join(ROOT, "release-notes", `${version}.md`);
if (!fs.existsSync(notesFile)) fail(`no release notes: ${notesFile}`);
const key = process.env.TAURI_SIGNING_PRIVATE_KEY ? null : path.join(os.homedir(), ".tauri", "clipforge.key");
if (key && !fs.existsSync(key)) fail(`no signing key: ${key}`);
const nsis = [process.env.MAKENSIS, path.join(process.env.LOCALAPPDATA || "", "tauri", "NSIS", "makensis.exe")].find((p) => p && fs.existsSync(p));
if (!nsis) fail("makensis.exe not found (set MAKENSIS)");

// 1. the app
console.log(`\n> FragLight ${version}: release build\n`);
run("cargo", ["build", "--release"], { cwd: APP });
const exe = path.join(BUILD, "release", "clipforge-native.exe");
if (!fs.existsSync(exe)) fail(`no ${exe}`);

// 2. staging: the exe and the resources it looks for next to itself.
// The scripts for the demos are collected anew every time: an old folder would miss the new ones
run(process.execPath, [path.join(ROOT, "scripts", "bundle-parser.cjs")], { cwd: ROOT });
const stage = path.join(OUTDIR, "stage");
fs.rmSync(stage, { recursive: true, force: true });
fs.mkdirSync(stage, { recursive: true });
fs.copyFileSync(exe, path.join(stage, "FragLight.exe"));
for (const [from, to] of [
  [path.join(ROOT, "res", "parser"), "parser"],
  [path.join(ROOT, "res", "sky"), "sky"],
  [path.join(ROOT, "res", "pixel"), "pixel"],
  [path.join(ROOT, "res", "pov"), "pov"],
  [path.join(ROOT, "ue", "CS2Cine"), path.join("ue", "CS2Cine")],
  [path.join(ROOT, "csgo"), "csgo"],
]) {
  if (!fs.existsSync(from)) fail(`no resource folder ${from}`);
  fs.cpSync(from, path.join(stage, to), { recursive: true });
}

// 3. installer
const setupName = `FragLight_${version}_x64-setup.exe`;
const setup = path.join(OUTDIR, setupName);
console.log(`\n> installer ${setupName}\n`);
run(nsis, [`/DVERSION=${version}`, `/DSTAGE=${stage}`, `/DOUT=${setup}`, path.join(HERE, "fraglight.nsi")]);

// 4. signature
console.log("\n> signing\n");
// the signer is the same CLI tool that signed earlier versions (same key format); npx needs a shell, so every argument is quoted
const q = (a) => `"${a}"`;
const signArgs = ["--yes", "@tauri-apps/cli@2", "signer", "sign", "-p", q(process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD || "")];
if (key) signArgs.push("-f", q(key));
signArgs.push(q(setup));
run("npx", signArgs, { cwd: ROOT, shell: true, stdio: ["ignore", "inherit", "inherit"] });
const sig = `${setup}.sig`;
if (!fs.existsSync(sig)) fail(`no ${sig}`);

// 5. latest.json: what installed copies read to find the update
const notes = fs.readFileSync(notesFile, "utf8").trim();
const url = baseUrl ? `${baseUrl.replace(/\/$/, "")}/${setupName}` : `https://github.com/${REPO}/releases/download/${tag}/${setupName}`;
const latest = {
  version,
  notes,
  pub_date: new Date().toISOString(),
  platforms: { "windows-x86_64": { signature: fs.readFileSync(sig, "utf8").trim(), url } },
};
const latestFile = path.join(OUTDIR, "latest.json");
fs.writeFileSync(latestFile, JSON.stringify(latest, null, 2));
const mb = (fs.statSync(setup).size / 1048576).toFixed(1);
console.log(`\nready: ${setup} (${mb} MB), .sig, latest.json`);

if (!publish) {
  console.log("not published (add --publish to create the GitHub release)\n");
  process.exit(0);
}
if (baseUrl) fail("--url is for local tests, not for a published release");
run("gh", ["release", "create", tag, setup, sig, latestFile, "--repo", REPO, "--title", `FragLight ${version}`, "--notes-file", notesFile], { cwd: ROOT });
console.log(`\nreleased ${tag}\n`);

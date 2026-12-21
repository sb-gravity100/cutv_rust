// Builds, signs and publishes a release from this PC (same flow as nyaa-stream).
//
//   npm run release -- --notes-file notes.md [--dry-run] [--skip-build]
//   npm run release -- --notes "<one-line notes>" [--dry-run] [--skip-build]
//
// Expects HEAD to be the `chore: release vX.Y.Z` commit tagged vX.Y.Z (npm run bump).
// Output goes to target/installer: cutv-setup-X.Y.Z.exe, its .sig, and
// latest.json (what src/updater.rs reads). --dry-run builds and stages without
// pushing or publishing; --skip-build reuses the existing installer.
import { spawnSync } from "node:child_process";
import { createPrivateKey, sign } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

const REPO = "sb-gravity100/cutv_rust";
const OUT = "target/installer";
// FFmpeg + codec DLLs bundled next to the exe (19a). vcpkg's dynamic x64
// triplet; override with VCPKG_BIN. Staged here, picked up by cutv.iss.
const VCPKG_BIN = process.env.VCPKG_BIN ?? "C:\\vcpkg\\installed\\x64-windows\\bin";
const RUNTIME_DIR = `${OUT}/runtime`;
const EXE = "target/release/cutv_rust.exe";
// The MSVC C++ runtime the exe and the vcpkg DLLs import. Microsoft allows
// app-local deployment of these, so a PC without the VC++ redist still starts.
const VC_RUNTIME = /^(vcruntime140(_1)?|msvcp140(_1|_2|_atomic_wait|_codecvt_ids)?|concrt140|vcomp140)\.dll$/i;
const SYSTEM32 = join(process.env.SystemRoot ?? "C:\\Windows", "System32");
const KEY_PATH = join(homedir(), ".cutv", "update-signing.pem");
const ISCC_CANDIDATES = [
  join(process.env.LOCALAPPDATA ?? "", "Programs", "Inno Setup 6", "ISCC.exe"),
  "C:\\Program Files (x86)\\Inno Setup 6\\ISCC.exe",
];

const log = (msg, extra) => console.log(`[release] ${msg}${extra ? " " + JSON.stringify(extra) : ""}`);
const fail = (msg) => { console.error(`[release] error: ${msg}`); process.exit(1); };

function parseArgs(argv) {
  const args = { notes: null, dryRun: false, skipBuild: false };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--dry-run") args.dryRun = true;
    else if (a === "--skip-build") args.skipBuild = true;
    else if (a === "--notes") args.notes = argv[++i] ?? null;
    else if (a === "--notes-file") {
      const file = argv[++i];
      if (!file || !existsSync(file)) fail(`notes file not found: ${file}`);
      args.notes = readFileSync(file, "utf8").trim();
      log("notes from file", { file, lines: args.notes.split(/\r?\n/).length });
    } else fail(`unknown argument: ${a}`);
  }
  if (!args.notes) fail('usage: npm run release -- --notes-file <file> | --notes "<text>" [--dry-run] [--skip-build]');
  return args;
}

/** Runs a command without a shell (args stay intact); exits on failure unless `allowFail`. */
function run(cmd, cmdArgs, { allowFail = false, inherit = false } = {}) {
  log("run", { cmd: [cmd, ...cmdArgs].join(" ") });
  const res = spawnSync(cmd, cmdArgs, { encoding: "utf8", stdio: inherit ? "inherit" : ["ignore", "pipe", "pipe"] });
  if (res.status !== 0 && !allowFail) {
    if (!inherit) console.error(res.stderr);
    fail(`command failed (${res.status}): ${cmd} ${cmdArgs[0] ?? ""}`);
  }
  return { ok: res.status === 0, out: (res.stdout ?? "").trim() };
}

function preflight(args) {
  log("preflight");
  const version = readFileSync("Cargo.toml", "utf8").match(/^version\s*=\s*"([^"]+)"/m)?.[1];
  if (!version) fail("no version in Cargo.toml");
  const tag = `v${version}`;

  if (run("git", ["status", "--porcelain"]).out) fail("working tree is not clean");
  // Third-party notices must match Cargo.lock (19b).
  run("node", ["scripts/gen-notices.mjs"]);
  if (run("git", ["status", "--porcelain"]).out) fail("THIRD_PARTY_NOTICES.md / THIRD_PARTY_LICENSES.txt were out of date: review and commit the regenerated files");
  const headTags = run("git", ["tag", "--points-at", "HEAD"]).out.split(/\s+/);
  if (!headTags.includes(tag)) {
    const msg = `HEAD is not tagged ${tag} (run npm run bump)`;
    if (args.dryRun) log(`warning: ${msg} - fine for a dry run, required to publish`);
    else fail(msg);
  }
  const iscc = ISCC_CANDIDATES.find(existsSync);
  if (!args.skipBuild && !iscc) fail("Inno Setup not found (winget install JRSoftware.InnoSetup)");
  if (!existsSync(KEY_PATH)) fail(`signing key not found at ${KEY_PATH}`);
  if (!run("gh", ["auth", "status"], { allowFail: true }).ok) fail("gh is not logged in (gh auth login)");
  if (!args.dryRun && run("gh", ["release", "view", tag, "--repo", REPO], { allowFail: true }).ok) {
    fail(`release ${tag} is already published`);
  }
  log("preflight ok", { version, tag });
  return { version, tag, iscc };
}

/** DLL names a PE file imports (normal + delay-load import tables), lowercase. */
function peImports(file) {
  const b = readFileSync(file);
  const pe = b.readUInt32LE(0x3c);
  if (b.toString("latin1", pe, pe + 4) !== "PE\0\0") throw new Error(`not a PE file: ${file}`);
  const nSections = b.readUInt16LE(pe + 6);
  const optSize = b.readUInt16LE(pe + 20);
  const opt = pe + 24;
  const magic = b.readUInt16LE(opt);
  const dirs = opt + (magic === 0x20b ? 112 : 96); // PE32+ : PE32
  const secs = [];
  for (let i = 0; i < nSections; i++) {
    const s = opt + optSize + i * 40;
    secs.push({ va: b.readUInt32LE(s + 12), vsize: Math.max(b.readUInt32LE(s + 8), b.readUInt32LE(s + 16)), raw: b.readUInt32LE(s + 20) });
  }
  const off = (rva) => {
    const s = secs.find((x) => rva >= x.va && rva < x.va + x.vsize);
    return s ? rva - s.va + s.raw : -1;
  };
  const cstr = (o) => b.toString("latin1", o, b.indexOf(0, o));
  const names = new Set();
  const walk = (dirIndex, descSize, nameField) => {
    const rva = b.readUInt32LE(dirs + dirIndex * 8);
    if (!rva) return;
    for (let o = off(rva); o >= 0 && o + descSize <= b.length; o += descSize) {
      if (b.subarray(o, o + descSize).every((x) => x === 0)) break;
      const nameOff = off(b.readUInt32LE(o + nameField));
      if (nameOff >= 0) names.add(cstr(nameOff).toLowerCase());
    }
  };
  walk(1, 20, 12); // IMAGE_DIRECTORY_ENTRY_IMPORT
  walk(13, 32, 4); // IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT
  return [...names];
}

/** Copies every DLL the exe needs from vcpkg (recursively) plus the VC++ runtime into RUNTIME_DIR. */
function stageRuntime() {
  if (!existsSync(EXE)) fail(`missing build output: ${EXE}`);
  if (!existsSync(VCPKG_BIN)) fail(`vcpkg bin dir not found: ${VCPKG_BIN} (set VCPKG_BIN)`);
  const vcpkg = new Map(readdirSync(VCPKG_BIN).filter((f) => /\.dll$/i.test(f)).map((f) => [f.toLowerCase(), join(VCPKG_BIN, f)]));
  const found = new Map(); // lowercase name -> source path
  const missing = new Set();
  const queue = [EXE];
  while (queue.length) {
    const file = queue.shift();
    for (const dll of peImports(file)) {
      if (found.has(dll)) continue;
      const src = vcpkg.get(dll) ?? (VC_RUNTIME.test(dll) && existsSync(join(SYSTEM32, dll)) ? join(SYSTEM32, dll) : null);
      if (src) { found.set(dll, src); queue.push(src); }
      else if (VC_RUNTIME.test(dll)) missing.add(dll);
      // anything else is a Windows system DLL (kernel32, d3d11, api-ms-win-*, ...)
    }
  }
  if (missing.size) fail(`VC++ runtime DLLs not found in ${SYSTEM32}: ${[...missing].join(", ")}`);
  rmSync(RUNTIME_DIR, { recursive: true, force: true });
  mkdirSync(RUNTIME_DIR, { recursive: true });
  let bytes = 0;
  for (const [name, src] of [...found].sort()) {
    copyFileSync(src, join(RUNTIME_DIR, name));
    bytes += statSync(src).size;
    log("bundle", { dll: name, from: src });
  }
  if (![...found.keys()].some((n) => n.startsWith("avcodec"))) fail("no avcodec DLL found: is the exe linked against vcpkg's FFmpeg?");
  log("runtime staged", { dlls: found.size, mb: +(bytes / 1048576).toFixed(1), dir: RUNTIME_DIR });
}

function build({ version, iscc }) {
  log("building exe (cargo build --release)");
  run("cargo", ["build", "--release"], { inherit: true });
  log("staging FFmpeg/VC++ runtime DLLs");
  stageRuntime();
  log("building installer (ISCC)");
  run(iscc, ["/Q", `/DAppVersion=${version}`, "installer\\cutv.iss"], { inherit: true });
  log("build finished");
}

function stage({ version, tag }, notes) {
  const setup = `${OUT}/cutv-setup-${version}.exe`;
  if (!existsSync(setup)) fail(`missing build output: ${setup}`);
  // Ed25519 over the raw installer bytes; the key is never logged.
  const signature = sign(null, readFileSync(setup), createPrivateKey(readFileSync(KEY_PATH))).toString("base64");
  writeFileSync(`${setup}.sig`, signature + "\n");
  const latest = {
    version,
    notes,
    pub_date: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
    url: `https://github.com/${REPO}/releases/download/${tag}/cutv-setup-${version}.exe`,
    signature,
  };
  writeFileSync(`${OUT}/latest.json`, JSON.stringify(latest, null, 2) + "\n");
  const assets = [setup, `${setup}.sig`, `${OUT}/latest.json`];
  log("staged", { assets });
  return assets;
}

function publish({ tag }, notes, assets) {
  log("pushing main and the release tag", { tag });
  run("git", ["push", "origin", "HEAD:main"], { inherit: true });
  run("git", ["push", "origin", `refs/tags/${tag}`], { inherit: true });
  log("creating GitHub release", { tag });
  run("gh", ["release", "create", tag, "--repo", REPO, "--verify-tag", "--title", `CutV ${tag}`, "--notes", notes, ...assets], { inherit: true });
  log("published", { url: `https://github.com/${REPO}/releases/tag/${tag}` });
}

const args = parseArgs(process.argv.slice(2));
log("start", { dryRun: args.dryRun, skipBuild: args.skipBuild });
const release = preflight(args);
if (args.skipBuild) log("skipping build, reusing installer");
else build(release);
const assets = stage(release, args.notes);
if (args.dryRun) log("dry run: not pushing or publishing");
else publish(release, args.notes, assets);

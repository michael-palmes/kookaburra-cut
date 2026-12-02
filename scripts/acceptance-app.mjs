#!/usr/bin/env node
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";

export const PRODUCTION_PRODUCT_NAME = "Kookaburra Cut";
export const PRODUCTION_BUNDLE_IDENTIFIER = "com.mpalmes.kookaburracut";
export const PRODUCTION_APP_PATH = "/Applications/Kookaburra Cut.app";
export const ACCEPTANCE_PRODUCT_PREFIX = "Kookaburra Cut Acceptance ";
export const ACCEPTANCE_BUNDLE_PREFIX = "com.mpalmes.kookaburracut.acceptance.";
const SLUG_MAX = 40;
const TITLE_BRANCH_MAX = 80;

export function acceptanceBuildEnvironment(environment, developmentAuthoring) {
  return { ...environment, NODE_ENV: developmentAuthoring ? "development" : "production" };
}

function canonicalPath(path) {
  try {
    return realpathSync.native(path);
  } catch {
    return resolve(path);
  }
}

export function branchSlug(branch) {
  if (!branch) return "";
  const slug = branch
    .replace(/^[^/]*\//, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return slug.slice(0, SLUG_MAX).replace(/-+$/, "");
}

export function createAcceptanceIdentity(worktree, { branch, head }, taken = () => false) {
  if (!isAbsolute(worktree)) throw new Error("acceptance-app: worktree path must be absolute");
  if (!/^[0-9a-f]{7,}$/.test(head ?? ""))
    throw new Error("acceptance-app: head must be a commit SHA");
  const token = createHash("sha256").update(worktree).digest("hex").slice(0, 8);
  const shortHead = head.slice(0, 7);
  const bundleIdentifier = `${ACCEPTANCE_BUNDLE_PREFIX}${token}`;
  const readable = `${ACCEPTANCE_PRODUCT_PREFIX}${branchSlug(branch) || shortHead}`;
  const shownBranch = branch
    ? branch.replace(/[\p{Cc}\p{Cf}]/gu, "").slice(0, TITLE_BRANCH_MAX)
    : "detached";
  return {
    token,
    productName: taken(readable, bundleIdentifier) ? `${readable} ${token}` : readable,
    bundleIdentifier,
    windowTitle: `Acceptance: ${shownBranch} @ ${shortHead}`,
  };
}

/** The `app.windows` override that retitles the main window; JSON merge patch replaces arrays whole, so every other window field is copied. */
export function acceptanceWindows(windows, title) {
  return windows.map((window) => (window.label === "main" ? { ...window, title } : window));
}

export function bundlesOf(bundleDir, bundleIdentifier, readIdentifier) {
  let entries;
  try {
    entries = readdirSync(bundleDir);
  } catch {
    return [];
  }
  return entries
    .filter((name) => name.startsWith(ACCEPTANCE_PRODUCT_PREFIX) && name.endsWith(".app"))
    .map((name) => join(bundleDir, name))
    .filter((path) => readIdentifier(path) === bundleIdentifier);
}

export function assertSafeTarget({ productName, bundleIdentifier, bundlePath }) {
  if (
    productName === PRODUCTION_PRODUCT_NAME ||
    !productName.startsWith(ACCEPTANCE_PRODUCT_PREFIX)
  ) {
    throw new Error("acceptance-app: refusing a product name outside the acceptance prefix");
  }
  if (
    bundleIdentifier === PRODUCTION_BUNDLE_IDENTIFIER ||
    !bundleIdentifier.startsWith(ACCEPTANCE_BUNDLE_PREFIX)
  ) {
    throw new Error("acceptance-app: refusing a bundle identifier outside the acceptance prefix");
  }
  if (
    basename(bundlePath) === `${PRODUCTION_PRODUCT_NAME}.app` ||
    canonicalPath(bundlePath) === canonicalPath(PRODUCTION_APP_PATH)
  ) {
    throw new Error("acceptance-app: refusing the production application path");
  }
}

export function assertCheckoutMatches(expected, actual) {
  for (const key of ["worktree", "branch", "head"]) {
    if (expected[key] !== actual[key]) {
      throw new Error(`acceptance-app: checkout ${key} changed during the build`);
    }
  }
}

/** The beat-this model the bundle carries: the worktree's own pinned copy, else the main checkout's copied in (never a download). Returns the folder `bundle.resources` reads. */
export function provisionModels(worktree, primaryRoot, run = execFileSync) {
  const script = join(worktree, "scripts", "setup-models.sh");
  const pinned = (dir) => {
    try {
      run("bash", [script, "--check", dir], { stdio: "ignore" });
      return true;
    } catch {
      return false;
    }
  };
  const local = join(worktree, "src-tauri", "resources", "models");
  if (pinned(local)) return local;
  const primary = join(primaryRoot, "src-tauri", "resources", "models");
  if (primary !== local && pinned(primary)) {
    run("bash", [script, "--from", primary], { stdio: "inherit" });
    if (pinned(local)) return local;
  }
  throw new Error(
    "acceptance-app: the beat-this model is missing or not the pinned build; run pnpm setup:models",
  );
}

/** True when the built bundle's `Contents/Resources/models` matches the pins. */
export function bundledModelsPinned(worktree, bundlePath, run = execFileSync) {
  try {
    run(
      "bash",
      [
        join(worktree, "scripts", "setup-models.sh"),
        "--check",
        join(bundlePath, "Contents", "Resources", "models"),
      ],
      { stdio: "ignore" },
    );
    return true;
  } catch {
    return false;
  }
}

function git(worktree, ...args) {
  return execFileSync("git", args, {
    cwd: worktree,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "ignore"],
  }).trim();
}

function captureCheckout(worktree) {
  const root = realpathSync.native(git(worktree, "rev-parse", "--show-toplevel"));
  let branch = null;
  try {
    branch = git(root, "symbolic-ref", "--quiet", "--short", "HEAD");
  } catch {
    branch = null;
  }
  if (git(root, "status", "--porcelain", "--untracked-files=all")) {
    throw new Error("acceptance-app: commit or remove worktree changes before verification");
  }
  return { worktree: root, branch, head: git(root, "rev-parse", "HEAD") };
}

function runningProcesses() {
  return execFileSync("ps", ["-axo", "pid=,comm="], { encoding: "utf8" })
    .split("\n")
    .map((line) => line.trim())
    .filter((line) =>
      /\/kookaburra-cut(?:\s|$)|Kookaburra Cut\.app\/Contents\/MacOS\//i.test(line),
    );
}

function plistValue(plist, key) {
  return execFileSync("plutil", ["-extract", key, "raw", plist], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "ignore"],
  }).trim();
}

function bundleIdentifierOf(bundlePath) {
  try {
    return plistValue(join(bundlePath, "Contents", "Info.plist"), "CFBundleIdentifier");
  } catch {
    return null;
  }
}

function run() {
  const before = captureCheckout(process.cwd());
  const commonDir = canonicalPath(
    resolve(before.worktree, git(before.worktree, "rev-parse", "--git-common-dir")),
  );
  const primaryRoot = dirname(commonDir);
  const targetDir = join(primaryRoot, "src-tauri", "target");
  const bundleDir = join(targetDir, "debug", "bundle", "macos");
  const bundleAt = (productName) => join(bundleDir, `${productName}.app`);
  const identity = createAcceptanceIdentity(before.worktree, before, (productName, own) => {
    const existing = bundleIdentifierOf(bundleAt(productName));
    return existing !== null && existing !== own;
  });
  const bundlePath = bundleAt(identity.productName);
  const executablePath = join(bundlePath, "Contents", "MacOS", "kookaburra-cut");
  const resultRoot = join(targetDir, "native-acceptance", identity.token);
  const workspaceRoot = join(resultRoot, "workspace");
  const resultPath = join(resultRoot, "last-result.json");
  const processesBefore = runningProcesses();

  assertSafeTarget({ ...identity, bundlePath });
  const ownBundles = bundlesOf(bundleDir, identity.bundleIdentifier, bundleIdentifierOf);
  const running = [bundlePath, ...ownBundles].find((path) =>
    processesBefore.some((line) => line.includes(`${path}/Contents/MacOS/`)),
  );
  if (running) {
    throw new Error(
      `acceptance-app: this worktree's acceptance app is already running: ${running}`,
    );
  }

  provisionModels(before.worktree, primaryRoot);
  const tauriRoot = join(before.worktree, "src-tauri");
  const primaryBin = join(primaryRoot, "src-tauri", "bin");
  const baseConfig = JSON.parse(readFileSync(join(tauriRoot, "tauri.conf.json"), "utf8"));
  const override = {
    productName: identity.productName,
    identifier: identity.bundleIdentifier,
    app: { windows: acceptanceWindows(baseConfig.app.windows, identity.windowTitle) },
    bundle: {
      fileAssociations: [],
      externalBin: ["ffmpeg", "ffprobe"].map((name) =>
        relative(tauriRoot, join(primaryBin, name)).split(sep).join("/"),
      ),
    },
  };

  execFileSync(
    "pnpm",
    [
      "tauri",
      "build",
      "--debug",
      "--bundles",
      "app",
      "--no-sign",
      "--config",
      JSON.stringify(override),
    ],
    {
      cwd: before.worktree,
      env: acceptanceBuildEnvironment(
        { ...process.env, CARGO_TARGET_DIR: targetDir },
        process.argv.includes("--dev-authoring"),
      ),
      stdio: "inherit",
    },
  );

  const after = captureCheckout(before.worktree);
  assertCheckoutMatches(before, after);
  const plist = join(bundlePath, "Contents", "Info.plist");
  if (plistValue(plist, "CFBundleName") !== identity.productName) {
    throw new Error("acceptance-app: built product name does not match");
  }
  if (plistValue(plist, "CFBundleIdentifier") !== identity.bundleIdentifier) {
    throw new Error("acceptance-app: built bundle identifier does not match");
  }
  if (!existsSync(executablePath)) throw new Error("acceptance-app: built executable is missing");
  if (!bundledModelsPinned(before.worktree, bundlePath)) {
    throw new Error("acceptance-app: the bundle's beat-this model does not match the pins");
  }
  for (const stale of ownBundles) {
    if (stale !== bundlePath) rmSync(stale, { recursive: true, force: true });
  }

  mkdirSync(workspaceRoot, { recursive: true });
  const result = {
    ...after,
    developmentAuthoring: process.argv.includes("--dev-authoring"),
    productName: identity.productName,
    bundleIdentifier: identity.bundleIdentifier,
    windowTitle: identity.windowTitle,
    bundlePath: canonicalPath(bundlePath),
    executablePath: canonicalPath(executablePath),
    workspaceRoot,
    processesBefore,
  };
  writeFileSync(resultPath, `${JSON.stringify(result, null, 2)}\n`);

  const child = spawn(result.executablePath, [], {
    cwd: before.worktree,
    detached: true,
    env: { ...process.env, KOOKABURRA_WORKSPACE_ROOT: workspaceRoot },
    stdio: "ignore",
  });
  child.unref();
  process.stdout.write(
    `Acceptance app "${identity.productName}": ${after.branch ?? "detached HEAD"} @ ${after.head.slice(0, 7)}, ${result.bundlePath}\n` +
      `Computer Use app: ${result.bundlePath}\nResult: ${resultPath}\n`,
  );
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    run();
  } catch (error) {
    process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
    process.exitCode = 1;
  }
}

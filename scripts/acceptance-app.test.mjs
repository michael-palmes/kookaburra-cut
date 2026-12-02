import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, test } from "node:test";
import {
  acceptanceBuildEnvironment,
  acceptanceWindows,
  assertCheckoutMatches,
  assertSafeTarget,
  branchSlug,
  bundledModelsPinned,
  bundlesOf,
  createAcceptanceIdentity,
  PRODUCTION_APP_PATH,
  PRODUCTION_BUNDLE_IDENTIFIER,
  PRODUCTION_PRODUCT_NAME,
  provisionModels,
} from "./acceptance-app.mjs";

test("development authoring is explicit and recorded separately from normal acceptance", () => {
  assert.equal(acceptanceBuildEnvironment({}, false).NODE_ENV, "production");
  assert.deepEqual(acceptanceBuildEnvironment({ CARGO_TARGET_DIR: "/target" }, true), {
    CARGO_TARGET_DIR: "/target",
    NODE_ENV: "development",
  });
});

describe("acceptance app identity", () => {
  const head = "f11e018c0ffee5ed";
  const checkout = { branch: "feat/many-scenes-navigation", head };

  test("names the app after its branch and keeps the bundle id per worktree", () => {
    const identity = createAcceptanceIdentity("/private/tmp/worktree-a", checkout);
    assert.equal(identity.productName, "Kookaburra Cut Acceptance many-scenes-navigation");
    assert.match(
      identity.bundleIdentifier,
      /^com\.mpalmes\.kookaburracut\.acceptance\.[0-9a-f]{8}$/,
    );
    assert.ok(identity.bundleIdentifier.endsWith(identity.token));
    assert.equal(identity.windowTitle, "Acceptance: feat/many-scenes-navigation @ f11e018");
  });

  test("is stable per worktree and unique between worktrees", () => {
    const first = createAcceptanceIdentity("/private/tmp/worktree-a", checkout);
    const same = createAcceptanceIdentity("/private/tmp/worktree-a", checkout);
    const other = createAcceptanceIdentity("/private/tmp/worktree-b", checkout);

    assert.deepEqual(first, same);
    assert.notEqual(first.bundleIdentifier, other.bundleIdentifier);
    assert.notEqual(first.token, other.token);
  });

  test("a branch switch renames the app but keeps the bundle id and token", () => {
    const before = createAcceptanceIdentity("/private/tmp/worktree-a", checkout);
    const after = createAcceptanceIdentity("/private/tmp/worktree-a", {
      branch: "fix/tap-offset",
      head,
    });
    assert.equal(after.productName, "Kookaburra Cut Acceptance tap-offset");
    assert.equal(after.bundleIdentifier, before.bundleIdentifier);
    assert.equal(after.token, before.token);
  });

  test("adds the worktree token when another worktree's bundle holds the name", () => {
    const seen = [];
    const identity = createAcceptanceIdentity("/private/tmp/worktree-b", checkout, (name, own) => {
      seen.push([name, own]);
      return true;
    });
    assert.equal(
      identity.productName,
      `Kookaburra Cut Acceptance many-scenes-navigation ${identity.token}`,
    );
    assert.deepEqual(seen, [
      ["Kookaburra Cut Acceptance many-scenes-navigation", identity.bundleIdentifier],
    ]);
  });

  test("a detached head falls back to the short SHA", () => {
    const identity = createAcceptanceIdentity("/private/tmp/worktree-a", { branch: null, head });
    assert.equal(identity.productName, "Kookaburra Cut Acceptance f11e018");
    assert.equal(identity.windowTitle, "Acceptance: detached @ f11e018");
  });

  test("refuses a relative worktree or a head that is not a SHA", () => {
    assert.throws(() => createAcceptanceIdentity("worktree", checkout), /absolute/);
    assert.throws(
      () => createAcceptanceIdentity("/private/tmp/w", { branch: "main", head: "HEAD" }),
      /SHA/,
    );
  });

  test("slugs drop the type prefix and keep a safe charset and length", () => {
    assert.equal(branchSlug("chore/acceptance-app-names-branch"), "acceptance-app-names-branch");
    assert.equal(branchSlug("main"), "main");
    assert.equal(branchSlug("feat/ui/Big_Thing.v2"), "ui-big-thing-v2");
    assert.equal(branchSlug(null), "");
    const long = branchSlug(`feat/${"a".repeat(39)}-bcdef`);
    assert.equal(long, "a".repeat(39));
    assert.ok(long.length <= 40);
  });

  test("hostile branch names never reach the name unsanitised", () => {
    for (const branch of [
      "feat/../../Applications/Kookaburra Cut",
      'feat/$(rm -rf ~);`id`|"x"',
      "feat/\u202eppa.exe",
      "feat/日本語",
      "feat/.hidden",
      "feat/-",
    ]) {
      const identity = createAcceptanceIdentity("/private/tmp/w", { branch, head });
      const suffix = identity.productName.slice("Kookaburra Cut Acceptance ".length);
      assert.match(suffix, /^[a-z0-9](?:[a-z0-9-]{0,38}[a-z0-9])?$/, branch);
      assert.doesNotMatch(identity.windowTitle, /[\p{Cc}\p{Cf}]/u, branch);
      assert.doesNotThrow(() =>
        assertSafeTarget({ ...identity, bundlePath: `/tmp/${identity.productName}.app` }),
      );
    }
    assert.equal(
      createAcceptanceIdentity("/private/tmp/w", { branch: "feat/日本語", head }).productName,
      "Kookaburra Cut Acceptance f11e018",
    );
  });

  test("retitles only the main window and keeps its other fields", () => {
    const windows = [
      { label: "main", title: "Kookaburra Cut", hiddenTitle: true },
      { label: "other", title: "Other" },
    ];
    assert.deepEqual(acceptanceWindows(windows, "Acceptance: main @ f11e018"), [
      { label: "main", title: "Acceptance: main @ f11e018", hiddenTitle: true },
      { label: "other", title: "Other" },
    ]);
  });
});

describe("acceptance app bundles of one worktree", () => {
  test("finds every name the worktree built under, and nothing else", () => {
    const dir = mkdtempSync(join(tmpdir(), "acceptance-bundles-"));
    try {
      const ids = {
        "Kookaburra Cut Acceptance abc12345.app": "com.mpalmes.kookaburracut.acceptance.abc12345",
        "Kookaburra Cut Acceptance old-branch.app": "com.mpalmes.kookaburracut.acceptance.abc12345",
        "Kookaburra Cut Acceptance other.app": "com.mpalmes.kookaburracut.acceptance.def67890",
        "Kookaburra Cut.app": "com.mpalmes.kookaburracut.acceptance.abc12345",
      };
      for (const name of Object.keys(ids)) mkdirSync(join(dir, name));
      const found = bundlesOf(
        dir,
        "com.mpalmes.kookaburracut.acceptance.abc12345",
        (path) => ids[path.slice(dir.length + 1)],
      ).sort();
      assert.deepEqual(found, [
        join(dir, "Kookaburra Cut Acceptance abc12345.app"),
        join(dir, "Kookaburra Cut Acceptance old-branch.app"),
      ]);
      assert.deepEqual(
        bundlesOf(join(dir, "missing"), "x", () => "x"),
        [],
      );
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("acceptance app target safety", () => {
  const safe = {
    productName: "Kookaburra Cut Acceptance abc12345",
    bundleIdentifier: "com.mpalmes.kookaburracut.acceptance.abc12345",
    bundlePath: "/tmp/Kookaburra Cut Acceptance abc12345.app",
  };

  test("rejects every production target and anything outside the acceptance prefixes", () => {
    assert.throws(() => assertSafeTarget({ ...safe, productName: "Kookaburra Cut Beta" }));
    assert.throws(() => assertSafeTarget({ ...safe, bundleIdentifier: "com.example.app" }));
    assert.throws(() => assertSafeTarget({ ...safe, productName: PRODUCTION_PRODUCT_NAME }));
    assert.throws(() =>
      assertSafeTarget({ ...safe, bundleIdentifier: PRODUCTION_BUNDLE_IDENTIFIER }),
    );
    assert.throws(() => assertSafeTarget({ ...safe, bundlePath: PRODUCTION_APP_PATH }));
  });

  test("accepts a unique absolute app target", () => {
    assert.doesNotThrow(() => assertSafeTarget(safe));
  });
});

describe("acceptance app checkout safety", () => {
  const expected = { worktree: "/tmp/wt", branch: "feat/native", head: "abc" };

  test("rejects worktree, branch and HEAD mismatches", () => {
    for (const [key, value] of [
      ["worktree", "/tmp/other"],
      ["branch", "main"],
      ["head", "def"],
    ]) {
      assert.throws(() => assertCheckoutMatches(expected, { ...expected, [key]: value }));
    }
    assert.doesNotThrow(() => assertCheckoutMatches(expected, { ...expected }));
  });
});

describe("acceptance app beat-this model", () => {
  /** A fake runner: `--check DIR` passes for the folders in `pinned`; `--from` makes the worktree's folder pinned. */
  function fakeRun(pinned) {
    const calls = [];
    const run = (_cmd, args) => {
      calls.push(args.slice(1));
      if (args[1] === "--from") pinned.add("/wt/src-tauri/resources/models");
      if (args[1] === "--check" && !pinned.has(args[2])) throw new Error("mismatch");
    };
    return { run, calls };
  }

  test("uses the worktree's own pinned copy", () => {
    const { run, calls } = fakeRun(new Set(["/wt/src-tauri/resources/models"]));
    assert.equal(provisionModels("/wt", "/main", run), "/wt/src-tauri/resources/models");
    assert.equal(calls.length, 1);
  });

  test("copies the main checkout's pinned copy, never downloading", () => {
    const { run, calls } = fakeRun(new Set(["/main/src-tauri/resources/models"]));
    assert.equal(provisionModels("/wt", "/main", run), "/wt/src-tauri/resources/models");
    assert.deepEqual(calls[2], ["--from", "/main/src-tauri/resources/models"]);
  });

  test("refuses to build without a pinned model anywhere", () => {
    const { run } = fakeRun(new Set());
    assert.throws(() => provisionModels("/wt", "/main", run), /pnpm setup:models/);
  });

  test("checks the bundle's Resources/models", () => {
    const { run, calls } = fakeRun(new Set(["/b/X.app/Contents/Resources/models"]));
    assert.equal(bundledModelsPinned("/wt", "/b/X.app", run), true);
    assert.deepEqual(calls[0], ["--check", "/b/X.app/Contents/Resources/models"]);
    assert.equal(bundledModelsPinned("/wt", "/b/Y.app", run), false);
  });
});

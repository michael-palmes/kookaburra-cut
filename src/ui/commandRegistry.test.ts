import { describe, expect, it } from "vitest";
import {
  buildCommands,
  COMMAND_GROUPS,
  type CommandContext,
  scoreCommand,
  searchCommands,
  subsequenceScore,
} from "./commandRegistry";

const noop = () => {};

function ctx(overrides: Partial<CommandContext> = {}): CommandContext {
  return {
    view: "editor",
    projectId: "ws:my-project",
    projectLoaded: true,
    editable: true,
    hasAudio: true,
    hasChart: false,
    exporting: false,
    hasWorkspaceRoot: true,
    playing: false,
    audioMuted: false,
    claudeAllowed: true,
    claudeOpen: false,
    canAddScenes: true,
    aspect: "16:9",
    projects: [
      { id: "ws:my-project", name: "My Project", source: "workspace" },
      { id: "ws:other", name: "Other Project", source: "workspace" },
      { id: "showcase-tour", name: "showcase-tour", source: "bundled" },
    ],
    actions: {
      backToProjects: noop,
      newProject: noop,
      openProject: noop,
      openMedia: noop,
      openTheme: noop,
      editScreenshotStack: noop,
      addChart: noop,
      editChartData: noop,
      setSoundtrack: noop,
      removeSoundtrack: noop,
      toggleClaude: noop,
      addScene: noop,
      addSceneFromProject: noop,
      editScene: noop,
      setAspect: noop,
      togglePlay: noop,
      toggleMute: noop,
      openExport: noop,
      openStillsExport: noop,
      addStillAtPlayhead: noop,
      verify: noop,
      showShortcuts: noop,
      checkForUpdates: noop,
    },
    ...overrides,
  };
}

describe("buildCommands (the vocabulary pin)", () => {
  it("covers every action the v13 · M2 titlebar strip removal relies on", () => {
    const ids = buildCommands(ctx()).map((c) => c.id);
    // The old center strip's actions (Projects · Claude · Media · Theme · New project · project/aspect select · Verify ×2); Export stays a titlebar CTA too but must be reachable here.
    for (const required of [
      "project.browse",
      "view.claude",
      "project.media",
      "project.theme",
      "project.new",
      "project.open:ws:other",
      "project.open:showcase-tour",
      "view.aspect:16:9",
      "view.aspect:9:16",
      "view.aspect:1:1",
      "view.aspect:4:5",
      "view.aspect:5:4",
      "export.verify",
      "export.open",
      "export.pdf",
      "export.images",
      "scene.still.add",
      // The scene wizards outlived the terminal rail that used to host them.
      "scene.add",
      "scene.addFromProject",
      "scene.edit",
      // Relocated rail Music menu: the inspector and the palette both own it now.
      "project.soundtrack.set",
      "project.soundtrack.remove",
      "playback.toggle",
      "playback.mute",
      "help.shortcuts",
      "help.checkForUpdates",
    ]) {
      expect(ids, `missing command ${required}`).toContain(required);
    }
  });

  it("keeps Add a scene off for scene presets", () => {
    const byId = Object.fromEntries(
      buildCommands(ctx({ canAddScenes: false })).map((c) => [c.id, c.enabled] as const),
    );
    expect(byId["scene.add"]).toBe(false);
    expect(byId["scene.addFromProject"]).toBe(false);
    expect(byId["scene.edit"]).toBe(true);
  });

  it("pairs the chart commands off the scene's chart block", () => {
    const without = Object.fromEntries(buildCommands(ctx()).map((c) => [c.id, c.enabled] as const));
    expect(without["scene.addChart"]).toBe(true);
    expect(without["scene.editChartData"]).toBe(false);
    const with_ = Object.fromEntries(
      buildCommands(ctx({ hasChart: true })).map((c) => [c.id, c.enabled] as const),
    );
    expect(with_["scene.addChart"]).toBe(false);
    expect(with_["scene.editChartData"]).toBe(true);
    // Both are workspace-only edits (bundled projects have no native write path).
    const bundled = Object.fromEntries(
      buildCommands(ctx({ editable: false })).map((c) => [c.id, c.enabled] as const),
    );
    expect(bundled["scene.addChart"]).toBe(false);
  });

  it("opens the export modal on Stills and marks stills only where it can write", () => {
    const opened: string[] = [];
    const cmds = buildCommands(
      ctx({
        actions: { ...ctx().actions, openStillsExport: (format) => opened.push(format) },
      }),
    );
    const byId = Object.fromEntries(cmds.map((c) => [c.id, c] as const));
    expect(byId["export.pdf"].title).toBe("Export PDF…");
    expect(byId["export.images"].title).toBe("Export PNG images…");
    expect(byId["scene.still.add"].title).toBe("Add still at playhead");
    byId["export.pdf"].run();
    byId["export.images"].run();
    expect(opened).toEqual(["pdf", "png-zip"]);
    const bundled = Object.fromEntries(
      buildCommands(ctx({ editable: false })).map((c) => [c.id, c.enabled] as const),
    );
    expect(bundled["scene.still.add"]).toBe(false);
    expect(bundled["export.pdf"]).toBe(true);
    expect(bundled["export.images"]).toBe(true);
  });

  it("never lists the CURRENT project as an open target", () => {
    const ids = buildCommands(ctx()).map((c) => c.id);
    expect(ids).not.toContain("project.open:ws:my-project");
  });

  it("marks the current aspect and only that one", () => {
    const hints = buildCommands(ctx({ aspect: "9:16" }))
      .filter((c) => c.id.startsWith("view.aspect:"))
      .map((c) => [c.id, c.hint]);
    expect(hints).toContainEqual(["view.aspect:9:16", "current"]);
    expect(hints.filter(([, h]) => h === "current")).toHaveLength(1);
  });

  it("every command belongs to a canonical group", () => {
    for (const c of buildCommands(ctx())) {
      expect(COMMAND_GROUPS).toContain(c.group);
    }
  });

  it("gates workspace-only commands off for bundled projects", () => {
    const byId = Object.fromEntries(
      buildCommands(ctx({ editable: false, hasAudio: false })).map((c) => [c.id, c.enabled]),
    );
    expect(byId["project.media"]).toBe(false);
    expect(byId["project.theme"]).toBe(false);
    expect(byId["project.soundtrack.set"]).toBe(false);
    expect(byId["view.claude"]).toBe(false);
    // Aspect/verify/export stay available on bundled projects (dev surface).
    expect(byId["view.aspect:1:1"]).toBe(true);
    expect(byId["export.verify"]).toBe(true);
  });

  it("exporting disables everything that would fight the run (Claude/mute/help stay)", () => {
    // The survivors mirror today's titlebar/scrubber: the Claude button and mute toggle carry no disabled={exporting}, and the shortcuts sheet is inert.
    const cmds = buildCommands(ctx({ exporting: true }));
    const enabled = cmds.filter((c) => c.enabled).map((c) => c.id);
    expect(enabled.sort()).toEqual(["help.shortcuts", "playback.mute", "view.claude"].sort());
  });

  it("drops Edit with Claude where a configuration profile turns Claude off", () => {
    const claude = (allowed: boolean) =>
      buildCommands(ctx({ claudeAllowed: allowed })).find((c) => c.id === "view.claude");
    expect(claude(false)?.enabled).toBe(false);
    expect(claude(true)?.enabled).toBe(true);
  });

  it("titles flip with state (play/pause, mute/unmute, Claude, soundtrack)", () => {
    const on = Object.fromEntries(
      buildCommands(ctx({ playing: true, audioMuted: true, claudeOpen: true })).map((c) => [
        c.id,
        c.title,
      ]),
    );
    expect(on["playback.toggle"]).toBe("Pause");
    expect(on["playback.mute"]).toBe("Unmute soundtrack");
    expect(on["view.claude"]).toBe("Close Edit with Claude");
    expect(on["project.soundtrack.set"]).toBe("Replace soundtrack…");
    const off = Object.fromEntries(
      buildCommands(ctx({ hasAudio: false })).map((c) => [c.id, c.title]),
    );
    expect(off["project.soundtrack.set"]).toBe("Choose soundtrack…");
  });
});

describe("subsequenceScore (the scorer contract)", () => {
  it("requires an in-order subsequence", () => {
    expect(subsequenceScore("np", "New project…")).not.toBeNull();
    expect(subsequenceScore("pn", "New project…")).toBeNull();
    expect(subsequenceScore("xyz", "Export…")).toBeNull();
  });

  it("folds case", () => {
    expect(subsequenceScore("EXPORT", "Export…")).not.toBeNull();
  });

  it("word starts outrank mid-word hits", () => {
    const wordStart = subsequenceScore("p", "project") ?? 0;
    const midWord = subsequenceScore("p", "export") ?? 0;
    expect(wordStart).toBeGreaterThan(midWord);
  });

  it("consecutive runs outrank scattered mid-word matches", () => {
    const run = subsequenceScore("exp", "export") ?? 0;
    const scattered = subsequenceScore("exp", "elixir soap") ?? 0;
    expect(run).toBeGreaterThan(scattered);
  });

  it("acronym-style word-start matches beat buried runs (the ⌘K idiom)", () => {
    const acronym = subsequenceScore("np", "New project…") ?? 0;
    const buried = subsequenceScore("np", "opencanopy") ?? 0;
    expect(acronym).toBeGreaterThan(buried);
  });

  it("is deterministic", () => {
    expect(subsequenceScore("media", "Media library…")).toBe(
      subsequenceScore("media", "Media library…"),
    );
  });
});

describe("scoreCommand", () => {
  it("title matches outrank keyword matches at equal structure", () => {
    const base = { id: "x", group: "Help" as const, enabled: true, run: noop };
    const byTitle = scoreCommand("verify", { ...base, title: "verify", keywords: [] });
    const byKeyword = scoreCommand("verify", { ...base, title: "zzzz", keywords: ["verify"] });
    expect(byTitle ?? 0).toBeGreaterThan(byKeyword ?? 0);
  });

  it("empty query matches everything at score 0", () => {
    const cmd = {
      id: "x",
      title: "Anything",
      group: "Help" as const,
      keywords: [],
      enabled: true,
      run: noop,
    };
    expect(scoreCommand("", cmd)).toBe(0);
    expect(scoreCommand("   ", cmd)).toBe(0);
  });
});

describe("searchCommands", () => {
  it("empty query lists every enabled command, groups in canonical order", () => {
    const groups = searchCommands("", ctx());
    const order = groups.map((g) => g.group);
    expect(order).toEqual([...COMMAND_GROUPS].filter((g) => order.includes(g)));
    const total = groups.reduce((n, g) => n + g.commands.length, 0);
    expect(total).toBe(buildCommands(ctx()).filter((c) => c.enabled).length);
  });

  it("finds commands by keyword, not just title", () => {
    const groups = searchCommands("music", ctx());
    const ids = groups.flatMap((g) => g.commands.map((c) => c.id));
    expect(ids).toContain("playback.mute");
    expect(ids).toContain("project.soundtrack.set");
  });

  it("drops non-matches and disabled commands", () => {
    const groups = searchCommands("verify", ctx({ exporting: true }));
    expect(groups.flatMap((g) => g.commands)).toHaveLength(0);
  });

  it("ranks the obvious target first for a prefix query", () => {
    const groups = searchCommands("exp", ctx());
    const first = groups[0]?.commands[0];
    expect(first?.id).toBe("export.open");
  });

  it("is stable — same input, same output", () => {
    const a = searchCommands("pro", ctx()).flatMap((g) => g.commands.map((c) => c.id));
    const b = searchCommands("pro", ctx()).flatMap((g) => g.commands.map((c) => c.id));
    expect(a).toEqual(b);
  });
});

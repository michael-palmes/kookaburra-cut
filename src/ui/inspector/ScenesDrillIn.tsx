import { memo, useEffect, useLayoutEffect, useRef, useState } from "react";
import { moveSelection, nudgeSelection, planDeletes } from "../../engine/sceneOrder";
import { useUiStore } from "../../store/uiStore";
import { ContextMenu, type ContextMenuState, opensContextMenu } from "../ContextMenu";
import { formatSceneLengthMs, parseSceneLengthMs } from "../durationText";
import { KeptLengthNote, useKeptLength } from "../keptLength";
import { SceneMenuIcon, sceneMenuItems, sceneSelectionLabel } from "../sceneMenu";
import { dragEdgeScroll, revealScrollTop, userScrollHolds } from "../sceneNavigation";
import { canOpenSceneMenu, nextRename, renameCommit, type SceneEdit } from "../sceneRename";
import { useLatestCallbacks } from "../useLatestCallbacks";
import { DrillBack } from "./rows";

/** The Project tab's scene manager: a reorderable multi-select list over the manifest's scenes. macOS list selection (click selects, ⌘ toggles, ⇧ ranges); dragging a selected row moves the whole selection as a block; the footer's Duplicate copies the selection after itself and its Delete removes it behind the armed two-step. Double-click renames in place; right-click opens the shared scene menu (the timeline's). Ops resolve through the host's manifest editors, so this stays presentation + order maths. */

export interface SceneManagerRow {
  index: number;
  name: string;
  durationMs: number;
  /** The scene has a sidecar document (rename writes `doc.name`). */
  hasDoc: boolean;
  /** Left out of stills exports (`stills.exclude`). */
  stillsExcluded?: boolean;
}

interface DragState {
  index: number;
  startY: number;
  /** Insertion point in original-index space (rows.length = the end); null until the drag passes the threshold. */
  insertBefore: number | null;
}

const ROW_DRAG_THRESHOLD_PX = 5;

const scrollerOf = (list: HTMLElement | null) =>
  list?.closest<HTMLElement>(".inspector-drill-body") ?? null;
const BUSY_TITLE = "Wait for the current change to finish";

const sceneOrderKey = (rows: readonly SceneManagerRow[]) =>
  rows.map((row) => `${row.name}\u0000${row.durationMs}`).join("\u0001");

export interface ScenesDrillInProps {
  scenes: SceneManagerRow[];
  /** An op is in flight; interactions disable rather than queue. */
  busy: boolean;
  /** The scene under the playhead, the one the stage shows. */
  viewedIndex?: number;
  canAddScenes?: boolean;
  onBack: () => void;
  onReorder: (desired: number[]) => void;
  onDuplicate: (indices: number[]) => void;
  /** Commit an in-place rename (the host writes `doc.name` + history). */
  onRename: (index: number, name: string) => void;
  /** Commit a scene length in ms (the host writes project.json + the manual-mode flip). */
  onDuration: (index: number, ms: number) => void;
  /** Open the placement dialog for one scene (the host mounts DuplicateSceneDialog). */
  onDuplicateDialog: (index: number) => void;
  /** Snapshot a scene's background + staging onto the shared clipboard (the host owns the docs). */
  onCopyBackground: (index: number) => void;
  onPasteBackground: (index: number) => void;
  /** Trash-recoverable removal of the whole selection (the host reloads once; the last scene is refused before any call). */
  onDelete: (indices: number[]) => void;
  /** Open the copy-to-project drill for the given selection (the host routes the request). */
  onCopyToProject: (indices: number[]) => void;
  /** Open Add a scene on From a project, placed like Add a scene. */
  onCopyFromProject: (position: number) => void;
  /** Open the preset gallery, inserting at this manifest index (the host mounts PresetGalleryModal). */
  onInsertPreset: (position: number) => void;
  /** Save one scene into the preset library (the host mounts SavePresetModal, which owns the write). */
  onSaveAsPreset: (index: number) => void;
  /** Include or leave out the selection from stills (the host writes each scene, one history entry). */
  onStills?: (indices: number[], include: boolean) => void;
}

/** Holds the list's identity across clock ticks: the host re-renders every tick, the rows only when their data or the viewed scene changes. */
export function ScenesDrillIn({
  scenes,
  busy,
  canAddScenes = true,
  viewedIndex,
  onStills,
  ...callbacks
}: ScenesDrillInProps) {
  const stable = useLatestCallbacks({ ...callbacks, onStills: onStills ?? (() => {}) });
  return (
    <ScenesDrillInView
      {...stable}
      onStills={onStills ? stable.onStills : undefined}
      scenes={scenes}
      busy={busy}
      canAddScenes={canAddScenes}
      viewedIndex={viewedIndex}
    />
  );
}

const ScenesDrillInView = memo(function ScenesDrillInView({
  scenes,
  busy,
  canAddScenes = true,
  onBack,
  onReorder,
  onDuplicate,
  onRename,
  onDuration,
  onDuplicateDialog,
  onCopyBackground,
  onPasteBackground,
  onDelete,
  onCopyToProject,
  onCopyFromProject,
  onInsertPreset,
  onSaveAsPreset,
  onStills,
  viewedIndex,
}: ScenesDrillInProps) {
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [anchor, setAnchor] = useState<number | null>(null);
  const [drag, setDrag] = useState<DragState | null>(null);
  const [menu, setMenu] = useState<ContextMenuState | null>(null);
  const [renaming, setRenaming] = useState<SceneEdit | null>(null);
  const [timing, setTiming] = useState<SceneEdit | null>(null);
  const kept = useKeptLength();
  const [confirmDelete, setConfirmDelete] = useState(false);
  const listRef = useRef<HTMLDivElement>(null);
  const lastUserScroll = useRef<number | null>(null);
  const revealedIndex = useRef<number | null>(null);
  const dragY = useRef<number | null>(null);
  const focusAfterMove = useRef<{ at: number; order: string } | null>(null);
  const edits = { busy, renaming, timing };

  const commitReorder = (desired: number[]) => {
    setSelected(new Set());
    setAnchor(null);
    onReorder(desired);
  };

  useEffect(() => {
    const pending = focusAfterMove.current;
    // The host re-renders with the old order while the move is in flight; wait for the new one.
    if (pending === null || sceneOrderKey(scenes) === pending.order) return;
    focusAfterMove.current = null;
    listRef.current?.querySelectorAll<HTMLElement>('[role="option"]')[pending.at]?.focus();
  }, [scenes]);

  const select = (index: number, e: Pick<React.MouseEvent, "shiftKey" | "metaKey" | "ctrlKey">) => {
    if (e.shiftKey && anchor !== null) {
      const [lo, hi] = anchor < index ? [anchor, index] : [index, anchor];
      setSelected(new Set(Array.from({ length: hi - lo + 1 }, (_, i) => lo + i)));
      return;
    }
    setAnchor(index);
    if (e.metaKey || e.ctrlKey) {
      setSelected((prev) => {
        const next = new Set(prev);
        if (next.has(index)) next.delete(index);
        else next.add(index);
        return next;
      });
    } else {
      setSelected(new Set([index]));
    }
  };

  function insertionAt(clientY: number): number {
    const list = listRef.current;
    if (!list) return 0;
    const rect = list.getBoundingClientRect();
    const rowH = rect.height / Math.max(1, scenes.length);
    const at = Math.round((clientY - rect.top) / rowH);
    return Math.min(scenes.length, Math.max(0, at));
  }

  useEffect(() => {
    const body = scrollerOf(listRef.current);
    if (!body) return;
    const mark = () => {
      lastUserScroll.current = performance.now();
    };
    const events = ["wheel", "touchmove", "pointerdown", "keydown"] as const;
    for (const type of events) body.addEventListener(type, mark, { passive: true });
    return () => {
      for (const type of events) body.removeEventListener(type, mark);
    };
  }, []);

  useLayoutEffect(() => {
    if (viewedIndex === undefined || viewedIndex === revealedIndex.current) return;
    const first = revealedIndex.current === null;
    revealedIndex.current = viewedIndex;
    if (
      !first &&
      (dragY.current !== null || userScrollHolds(lastUserScroll.current, performance.now()))
    )
      return;
    const body = scrollerOf(listRef.current);
    const row = listRef.current?.querySelectorAll<HTMLElement>('[role="option"]')[viewedIndex];
    if (!body || !row) return;
    const top = row.getBoundingClientRect().top - body.getBoundingClientRect().top + body.scrollTop;
    const next = revealScrollTop(
      { top, height: row.offsetHeight },
      { scrollTop: body.scrollTop, height: body.clientHeight, scrollHeight: body.scrollHeight },
    );
    if (next !== null) body.scrollTop = next;
  }, [viewedIndex]);

  const insertionAtRef = useRef(insertionAt);
  insertionAtRef.current = insertionAt;
  const dragActive = drag !== null && drag.insertBefore !== null;
  useEffect(() => {
    if (!dragActive) return;
    let frame = 0;
    const step = () => {
      const body = scrollerOf(listRef.current);
      const y = dragY.current;
      if (body && y !== null) {
        const rect = body.getBoundingClientRect();
        const dy = dragEdgeScroll(y, rect.top, rect.bottom);
        const before = body.scrollTop;
        if (dy !== 0) body.scrollTop = before + dy;
        if (body.scrollTop !== before) {
          const at = insertionAtRef.current(y);
          setDrag((d) =>
            d && d.insertBefore !== null && d.insertBefore !== at ? { ...d, insertBefore: at } : d,
          );
        }
      }
      frame = requestAnimationFrame(step);
    };
    frame = requestAnimationFrame(step);
    return () => cancelAnimationFrame(frame);
  }, [dragActive]);

  function onRowPointerDown(e: React.PointerEvent, index: number) {
    if (busy || e.button !== 0 || renaming || timing) return;
    e.preventDefault(); // suppress the compatibility mousedown, else the drag sweeps a text selection across the panel
    // That also cancels click-to-focus, so focus the row here or ⇧F10, Space and Return miss it.
    (e.currentTarget as HTMLElement).focus({ preventScroll: true });
    e.currentTarget.setPointerCapture(e.pointerId);
    dragY.current = e.clientY;
    setDrag({ index, startY: e.clientY, insertBefore: null });
  }

  function onRowPointerMove(e: React.PointerEvent) {
    if (!drag || busy) return;
    dragY.current = e.clientY;
    if (drag.insertBefore === null && Math.abs(e.clientY - drag.startY) < ROW_DRAG_THRESHOLD_PX) {
      return;
    }
    // A drag on an unselected row moves just that row.
    if (drag.insertBefore === null && !selected.has(drag.index)) {
      setSelected(new Set([drag.index]));
      setAnchor(drag.index);
    }
    setDrag({ ...drag, insertBefore: insertionAt(e.clientY) });
  }

  function onRowPointerUp(e: React.PointerEvent, index: number) {
    if (!drag) return;
    const { insertBefore } = drag;
    dragY.current = null;
    setDrag(null);
    if (insertBefore === null) {
      select(index, e);
      return;
    }
    const block = selected.has(drag.index) ? [...selected].sort((a, b) => a - b) : [drag.index];
    const desired = moveSelection(scenes.length, block, insertBefore);
    if (desired.some((original, i) => original !== i)) commitReorder(desired);
  }

  const startRename = (scene: SceneManagerRow) => {
    const next = nextRename(scene, edits);
    if (next) setRenaming(next);
  };

  const finishRename = (commit: boolean) => {
    const write = renameCommit(renaming, scenes, commit);
    setRenaming(null);
    if (write) onRename(write.index, write.name);
  };

  const finishTiming = (commit: boolean) => {
    const t = timing;
    setTiming(null);
    if (!commit || !t) return;
    const ms = parseSceneLengthMs(t.text);
    const current = scenes.find((s) => s.index === t.index);
    if (ms === null) {
      if (current) kept.keep(current.durationMs);
    } else if (ms !== current?.durationMs) onDuration(t.index, ms);
  };

  const openMenu = (
    e: Pick<React.MouseEvent, "preventDefault" | "clientX" | "clientY">,
    scene: SceneManagerRow,
  ) => {
    // Never preventDefault on a row holding a live field, or WKWebView's own text menu is suppressed too.
    if (!canOpenSceneMenu(scene.index, edits)) return;
    e.preventDefault();
    // Right-clicking inside a multi-selection turns Duplicate into the footer button's bulk action.
    const bulk =
      selected.has(scene.index) && selected.size > 1 ? [...selected].sort((a, b) => a - b) : null;
    const deletable = planDeletes(bulk ?? [scene.index], scenes.length);
    const move = (delta: -1 | 1) => {
      const desired = busy ? null : nudgeSelection(scenes.length, bulk ?? [scene.index], delta);
      if (!desired) return null;
      return () => {
        focusAfterMove.current = { at: desired.indexOf(scene.index), order: sceneOrderKey(scenes) };
        commitReorder(desired);
      };
    };
    setMenu({
      x: e.clientX,
      y: e.clientY,
      items: sceneMenuItems({
        canRename: scene.hasDoc,
        canDelete: deletable.length > 0,
        canAddScenes,
        hasClipboard: !!useUiStore.getState().backgroundClipboard,
        selectionCount: bulk?.length,
        onRename: () => startRename(scene),
        onDuplicate: () => {
          if (!bulk) {
            onDuplicateDialog(scene.index);
            return;
          }
          setSelected(new Set());
          setAnchor(null);
          onDuplicate(bulk);
        },
        onDuration: () =>
          setTiming({ index: scene.index, text: formatSceneLengthMs(scene.durationMs) }),
        onCopyBackground: () => onCopyBackground(scene.index),
        onPasteBackground: () => onPasteBackground(scene.index),
        onDelete: () => {
          setSelected(new Set());
          setAnchor(null);
          onDelete(deletable);
        },
        onCopyToProject: () => onCopyToProject(bulk ?? [scene.index]),
        onInsertPreset: () => onInsertPreset(scene.index + 1),
        onSaveAsPreset: () => onSaveAsPreset(scene.index),
        stillsInclude: (bulk ?? [scene.index]).every(
          (i) => scenes.find((row) => row.index === i)?.stillsExcluded === true,
        ),
        onStills: onStills ? (include) => onStills(bulk ?? [scene.index], include) : undefined,
        moves: {
          up: move(-1),
          down: move(1),
          ...(busy ? { upTitle: BUSY_TITLE, downTitle: BUSY_TITLE } : {}),
        },
      }),
    });
  };

  const selection = [...selected].sort((a, b) => a - b);
  const deletableSelection = planDeletes(selection, scenes.length);
  const selectionKey = selection.join(",");

  // The Delete confirmation disarms itself, and on any selection change.
  useEffect(() => {
    if (!confirmDelete) return;
    const t = window.setTimeout(() => setConfirmDelete(false), 3000);
    return () => window.clearTimeout(t);
  }, [confirmDelete]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: deliberate disarm when the selection changes
  useEffect(() => setConfirmDelete(false), [selectionKey]);

  return (
    <div className="inspector-drill">
      <DrillBack label="Project" title="Scenes" onClick={onBack} />
      <div className="inspector-drill-body">
        <div className="scene-manager" ref={listRef} aria-label="Scenes" role="listbox">
          {scenes.map((scene, i) => (
            <div
              key={`${scene.index}:${scene.name}`}
              role="option"
              tabIndex={0}
              aria-selected={selected.has(i)}
              aria-current={i === viewedIndex ? "true" : undefined}
              className={`scene-manager-row${i === viewedIndex ? " viewed" : ""}${selected.has(i) ? " selected" : ""}${
                drag?.insertBefore !== null && drag?.index === i ? " dragging" : ""
              }`}
              onPointerDown={(e) => onRowPointerDown(e, i)}
              onPointerMove={onRowPointerMove}
              onPointerUp={(e) => onRowPointerUp(e, i)}
              onPointerCancel={() => {
                dragY.current = null;
                setDrag(null);
              }}
              onContextMenu={(e) => openMenu(e, scene)}
              onDoubleClick={() => startRename(scene)}
              onKeyDown={(e) => {
                if (e.target !== e.currentTarget || busy || renaming || timing) return;
                if (opensContextMenu(e)) {
                  const r = e.currentTarget.getBoundingClientRect();
                  openMenu(
                    {
                      preventDefault: () => e.preventDefault(),
                      clientX: r.left + 16,
                      clientY: r.bottom,
                    },
                    scene,
                  );
                } else if (e.key === " " || e.key === "Enter") {
                  e.preventDefault();
                  e.stopPropagation();
                  select(i, e);
                }
              }}
            >
              <span className="scene-manager-grip" aria-hidden>
                ⠿
              </span>
              {renaming?.index === scene.index ? (
                <input
                  className="modal-input scene-manager-edit"
                  value={renaming.text}
                  // biome-ignore lint/a11y/noAutofocus: entered by double-click or the menu, so it IS the focus target
                  autoFocus
                  aria-label="Scene name"
                  onPointerDown={(e) => e.stopPropagation()}
                  onDoubleClick={(e) => e.stopPropagation()}
                  onChange={(e) => setRenaming({ index: scene.index, text: e.target.value })}
                  onBlur={() => finishRename(true)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") (e.target as HTMLInputElement).blur();
                    if (e.key === "Escape") finishRename(false);
                  }}
                />
              ) : (
                <span className="scene-manager-name">{scene.name}</span>
              )}
              {timing?.index === scene.index ? (
                <input
                  className="modal-input scene-manager-edit scene-manager-edit-duration"
                  data-space-plays=""
                  value={timing.text}
                  // biome-ignore lint/a11y/noAutofocus: entered from the context menu, so it IS the focus target
                  autoFocus
                  aria-label="Scene length in minutes and seconds"
                  onPointerDown={(e) => e.stopPropagation()}
                  onDoubleClick={(e) => e.stopPropagation()}
                  onChange={(e) => {
                    setTiming({ index: scene.index, text: e.target.value });
                    kept.clear();
                  }}
                  onBlur={() => finishTiming(true)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") (e.target as HTMLInputElement).blur();
                    if (e.key === "Escape") finishTiming(false);
                  }}
                />
              ) : (
                <span className="scene-manager-duration">
                  {formatSceneLengthMs(scene.durationMs)}
                </span>
              )}
            </div>
          ))}
          {drag?.insertBefore !== null && drag && (
            <div
              className="scene-manager-insert"
              style={{ top: `${(drag.insertBefore / Math.max(1, scenes.length)) * 100}%` }}
            />
          )}
        </div>
        <KeptLengthNote note={kept.note} />
        <p className="modal-hint">
          Drag, or use a scene's menu, to reorder. ⌘-click to multi-select, ⇧-click for a range.
          Double-click renames. ⇧F10 opens a scene's menu.
        </p>
      </div>
      <div className="inspector-drill-actions">
        {canAddScenes && (
          <>
            <button
              type="button"
              className="btn btn-left"
              disabled={busy}
              title="Copy scenes from another project"
              onClick={() =>
                onCopyFromProject(
                  selection.length > 0 ? selection[selection.length - 1] + 1 : scenes.length,
                )
              }
            >
              <SceneMenuIcon id="copy-from-project" />
              Copy from…
            </button>
            <button
              type="button"
              className="btn"
              disabled={busy}
              title="Choose a preset to add as a scene"
              onClick={() =>
                onInsertPreset(
                  selection.length > 0 ? selection[selection.length - 1] + 1 : scenes.length,
                )
              }
            >
              <SceneMenuIcon id="insert-preset" />
              Add a scene
            </button>
            <button
              type="button"
              className="btn"
              disabled={busy || selection.length === 0}
              onClick={() => {
                setSelected(new Set());
                setAnchor(null);
                onDuplicate(selection);
              }}
            >
              <SceneMenuIcon id="duplicate" />
              {busy ? "Working…" : sceneSelectionLabel("Duplicate", selection.length)}
            </button>
          </>
        )}
        <button
          type="button"
          className={`btn scene-manager-delete${confirmDelete ? " danger" : ""}`}
          disabled={busy || deletableSelection.length === 0}
          title={
            deletableSelection.length === 0 && selection.length > 0
              ? "A project needs at least one scene"
              : undefined
          }
          onClick={() => {
            if (!confirmDelete) {
              setConfirmDelete(true);
              return;
            }
            setConfirmDelete(false);
            setSelected(new Set());
            setAnchor(null);
            onDelete(deletableSelection);
          }}
        >
          <SceneMenuIcon id="delete" />
          {confirmDelete ? "Really delete?" : sceneSelectionLabel("Delete", selection.length)}
        </button>
      </div>
      {menu && <ContextMenu menu={menu} onClose={() => setMenu(null)} />}
    </div>
  );
});

import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { fsUrl } from "../engine/media";
import {
  listProjectScenes,
  type ProjectSceneListing,
  type SceneListing,
} from "../engine/projectEdit";
import { snapshotUrl, type WorkspaceProjectInfo } from "../engine/workspace";
import { formatSceneLengthMs } from "./durationText";
import {
  filterSceneListing,
  type PickedSource,
  toggleAllPicks,
  togglePick,
} from "./fromProjectModel";
import { useOtherProjects } from "./inspector/ProjectCopyDrill";
import { railIcon } from "./libraryIcons";
import {
  ALL_PROJECTS,
  filterProjectLibrary,
  formatLastOpened,
  formatLastUpdated,
  PlaceholderArt,
} from "./projectLibrary";

export const FROM_PROJECT_ICON = railIcon(
  <>
    <path d="M3.5 7A1.5 1.5 0 015 5.5h4l2 2h8A1.5 1.5 0 0120.5 9v8A1.5 1.5 0 0119 18.5H5A1.5 1.5 0 013.5 17V7z" />
    <path d="M9.5 13h5M12.5 10.5 15 13l-2.5 2.5" />
  </>,
);

const BACK_ICON = railIcon(<path d="M14.5 6 8.5 12l6 6" />);
const CLEAR_ICON = railIcon(<path d="m6 6 12 12M18 6 6 18" />);
const ALL_ICON = railIcon(
  <>
    <rect x="4" y="4" width="16" height="16" rx="2.5" />
    <path d="m8.5 12 2.5 2.5 4.5-5" />
  </>,
);
const RETRY_ICON = railIcon(
  <path d="M20 5v5h-5M4 19v-5h5M6 8a7 7 0 0 1 12-2l2 4M4 14l2 4a7 7 0 0 0 12-2" />,
);

const TICK = (
  <span className="add-scene-card-tick" aria-hidden="true">
    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
      <path
        d="M1.5 5.5 4 8 8.5 2.5"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  </span>
);

function columnsOf(grid: HTMLElement | null): number {
  const cards = Array.from(grid?.children ?? []) as HTMLElement[];
  if (cards.length === 0) return 1;
  const top = cards[0].offsetTop;
  let columns = 0;
  for (const card of cards) {
    if (card.offsetTop !== top) break;
    columns += 1;
  }
  return Math.max(1, columns);
}

const ProjectGrid = memo(function ProjectGrid({
  projects,
  query,
  loadError,
  onOpen,
  onClearQuery,
  onShowPresets,
}: {
  projects: WorkspaceProjectInfo[] | null;
  query: string;
  loadError: string | null;
  onOpen: (project: WorkspaceProjectInfo) => void;
  onClearQuery: () => void;
  onShowPresets: () => void;
}) {
  const visible = useMemo(
    () => (projects ? filterProjectLibrary(projects, ALL_PROJECTS, query) : []),
    [projects, query],
  );
  if (projects === null) return <p className="muted">Reading your workspace…</p>;
  if (projects.length === 0) {
    return (
      <div className="add-scene-empty">
        <span className="add-scene-empty-title">No other projects yet</span>
        <p>
          {loadError ?? "Scenes from your other projects show up here once you have more than one."}
        </p>
        <button type="button" className="btn btn-small" onClick={onShowPresets}>
          {railIcon(
            <>
              <path d="M12 3.5l8 4.5-8 4.5-8-4.5 8-4.5z" />
              <path d="M4.5 12.5L12 16.7l7.5-4.2M4.5 16.5L12 20.7l7.5-4.2" />
            </>,
          )}
          Browse presets
        </button>
      </div>
    );
  }
  if (visible.length === 0) {
    return (
      <div className="add-scene-empty">
        <span className="add-scene-empty-title">No projects match “{query}”</span>
        <p>Try a shorter word.</p>
        <button type="button" className="btn btn-small" onClick={onClearQuery}>
          {CLEAR_ICON}
          Clear search
        </button>
      </div>
    );
  }
  return (
    <ul className="add-scene-grid from-project-list" aria-label="Projects">
      {visible.map((project) => {
        const url = snapshotUrl(project);
        return (
          <li key={project.slug}>
            {/* biome-ignore lint/a11y/useSemanticElements: a real <button> drops the img in WKWebView */}
            <div
              role="button"
              tabIndex={0}
              className="add-scene-card from-project-card"
              title={project.name}
              onClick={() => onOpen(project)}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  onOpen(project);
                }
              }}
            >
              <span className="add-scene-card-thumb">
                {url ? (
                  <img src={url} alt="" loading="lazy" decoding="async" draggable={false} />
                ) : (
                  <span className="from-project-art">
                    <PlaceholderArt />
                  </span>
                )}
              </span>
              <span className="add-scene-card-body from-project-body">
                <span className="add-scene-card-name">{project.name}</span>
                <span className="from-project-meta">
                  {formatLastUpdated(project.contentMtimeMs) ??
                    formatLastOpened(project.lastOpenedMs) ??
                    "Not opened yet"}
                </span>
              </span>
            </div>
          </li>
        );
      })}
    </ul>
  );
});

const SceneCard = memo(function SceneCard({
  scene,
  position,
  picked,
  tabStop,
  onToggle,
}: {
  scene: SceneListing;
  position: number;
  picked: boolean;
  tabStop: boolean;
  onToggle: (index: number, range: boolean) => void;
}) {
  const blocked = !!scene.problem;
  return (
    // biome-ignore lint/a11y/useSemanticElements: a real <input type=checkbox> can't hold the poster, and <button> drops the img in WKWebView
    <div
      role="checkbox"
      aria-checked={picked}
      aria-disabled={blocked || undefined}
      data-scene-index={scene.index}
      tabIndex={tabStop ? 0 : -1}
      className={`add-scene-card from-project-scene${picked ? " selected" : ""}${blocked ? " blocked" : ""}`}
      title={scene.problem ? `Can’t copy: ${scene.problem}` : scene.name}
      onClick={(e) => onToggle(scene.index, e.shiftKey)}
      onKeyDown={(e) => {
        if (e.key === " ") {
          e.preventDefault();
          onToggle(scene.index, e.shiftKey);
        }
      }}
    >
      <div className="add-scene-card-thumb">
        {scene.thumb ? (
          <img src={fsUrl(scene.thumb)} alt="" loading="lazy" decoding="async" draggable={false} />
        ) : (
          <div className="from-project-placeholder" aria-hidden="true">
            <span className="from-project-placeholder-name">{scene.name}</span>
          </div>
        )}
        <span className="from-project-number" aria-hidden="true">
          {position}
        </span>
        {picked && TICK}
      </div>
      <div className="add-scene-card-body">
        <span className="add-scene-card-name">{scene.name}</span>
        <span className="from-project-meta">
          {blocked ? "Can’t copy" : formatSceneLengthMs(scene.durationMs)}
        </span>
      </div>
    </div>
  );
});

const SceneGrid = memo(function SceneGrid({
  listing,
  query,
  picked,
  onToggle,
  onSubmit,
}: {
  listing: ProjectSceneListing;
  query: string;
  picked: readonly number[];
  onToggle: (index: number, range: boolean) => void;
  onSubmit: () => void;
}) {
  const gridRef = useRef<HTMLDivElement>(null);
  const visible = useMemo(() => filterSceneListing(listing.scenes, query), [listing, query]);
  const [focusIndex, setFocusIndex] = useState<number | null>(null);
  const pickedSet = useMemo(() => new Set(picked), [picked]);
  const tabStop = visible.some((s) => s.index === focusIndex) ? focusIndex : visible[0]?.index;

  const moveTo = (position: number) => {
    const scene = visible[Math.min(visible.length - 1, Math.max(0, position))];
    if (!scene) return;
    setFocusIndex(scene.index);
    const el = gridRef.current?.querySelector<HTMLElement>(`[data-scene-index="${scene.index}"]`);
    el?.focus();
    el?.scrollIntoView({ block: "nearest" });
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    const index = Number(
      (e.target as Element).closest("[data-scene-index]")?.getAttribute("data-scene-index"),
    );
    const at = visible.findIndex((s) => s.index === index);
    if (e.key === "Enter") {
      e.preventDefault();
      onSubmit();
      return;
    }
    const columns = columnsOf(gridRef.current);
    if (e.key === "ArrowRight") moveTo(at + 1);
    else if (e.key === "ArrowLeft") moveTo(at - 1);
    else if (e.key === "ArrowDown") moveTo(at + columns);
    else if (e.key === "ArrowUp") moveTo(at - columns);
    else if (e.key === "Home") moveTo(0);
    else if (e.key === "End") moveTo(visible.length - 1);
    else return;
    e.preventDefault();
  };

  const positions = useMemo(
    () => new Map(listing.scenes.map((scene, i) => [scene.index, i + 1])),
    [listing],
  );

  if (visible.length === 0) return null;
  return (
    // biome-ignore lint/a11y/useSemanticElements: a group of custom checkboxes with roving focus
    <div
      ref={gridRef}
      className="add-scene-grid"
      role="group"
      aria-label="Scenes to bring in"
      onKeyDown={onKeyDown}
      onFocus={(e) => {
        const index = Number(
          (e.target as Element).closest("[data-scene-index]")?.getAttribute("data-scene-index"),
        );
        if (Number.isInteger(index)) setFocusIndex(index);
      }}
    >
      {visible.map((scene) => (
        <SceneCard
          key={scene.index}
          scene={scene}
          position={positions.get(scene.index) ?? scene.index + 1}
          picked={pickedSet.has(scene.index)}
          tabStop={tabStop === scene.index}
          onToggle={onToggle}
        />
      ))}
    </div>
  );
});

/** Add a scene's From a project source: a project grid, then that project's scenes as poster cards to tick. Posters are the thumbs that project's own pickers cached; nothing of its scene code runs here. */
export function AddSceneFromProject({
  destSlug,
  query,
  onClearQuery,
  onOpenProject,
  onPickedChange,
  onShowPresets,
  onSubmit,
}: {
  destSlug: string;
  query: string;
  onClearQuery: () => void;
  /** The opened project's name, or null back at the project grid (the header search follows it). */
  onOpenProject: (name: string | null) => void;
  onPickedChange: (source: PickedSource | null) => void;
  onShowPresets: () => void;
  onSubmit: () => void;
}) {
  const { projects, loadError } = useOtherProjects(destSlug);
  const [open, setOpen] = useState<WorkspaceProjectInfo | null>(null);
  const [listing, setListing] = useState<ProjectSceneListing | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const [picked, setPicked] = useState<number[]>([]);
  const [destThemeId, setDestThemeId] = useState<string | null | undefined>(undefined);

  useEffect(() => {
    let cancelled = false;
    listProjectScenes(destSlug)
      .then((own) => {
        if (!cancelled) setDestThemeId(own.themeId);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [destSlug]);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setListing(null);
    setListError(null);
    listProjectScenes(open.slug)
      .then((next) => {
        if (!cancelled) setListing(next);
      })
      .catch((e) => {
        if (!cancelled) setListError(String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [open]);

  useEffect(() => {
    onPickedChange(
      open && listing ? { slug: open.slug, name: open.name, listing, picked, destThemeId } : null,
    );
  }, [open, listing, picked, destThemeId, onPickedChange]);

  const openProject = useCallback(
    (project: WorkspaceProjectInfo | null) => {
      setOpen(project);
      setPicked([]);
      onOpenProject(project?.name ?? null);
    },
    [onOpenProject],
  );

  const visible = useMemo(
    () => (listing ? filterSceneListing(listing.scenes, query) : []),
    [listing, query],
  );
  const visibleRef = useRef(visible);
  visibleRef.current = visible;
  const onToggle = useCallback((index: number, range: boolean) => {
    setPicked((prev) => togglePick(prev, visibleRef.current, index, range));
  }, []);

  if (!open) {
    return (
      <ProjectGrid
        projects={projects}
        query={query}
        loadError={loadError}
        onOpen={openProject}
        onClearQuery={onClearQuery}
        onShowPresets={onShowPresets}
      />
    );
  }

  const selectable = visible.filter((scene) => !scene.problem);
  const allPicked = selectable.length > 0 && selectable.every((s) => picked.includes(s.index));
  return (
    <div className="from-project">
      <div className="from-project-bar">
        <button type="button" className="btn btn-small" onClick={() => openProject(null)}>
          {BACK_ICON}
          All projects
        </button>
        <span className="from-project-title" title={open.name}>
          {open.name}
        </span>
        {listing && listing.scenes.length > 0 && (
          <>
            <span className="from-project-count" role="status">
              {picked.length === 0
                ? `${listing.scenes.length} scene${listing.scenes.length === 1 ? "" : "s"}`
                : `${picked.length} selected`}
            </span>
            <button
              type="button"
              className="btn btn-small"
              disabled={selectable.length === 0}
              onClick={() => setPicked((prev) => toggleAllPicks(prev, visible))}
            >
              {allPicked ? CLEAR_ICON : ALL_ICON}
              {allPicked ? "Clear" : query.trim() ? "Select shown" : "Select all"}
            </button>
          </>
        )}
      </div>
      {listError ? (
        <div className="add-scene-empty">
          <span className="add-scene-empty-title">Couldn’t read “{open.name}”</span>
          <p>{listError}</p>
          <button
            type="button"
            className="btn btn-small"
            onClick={() => setOpen((prev) => (prev ? { ...prev } : prev))}
          >
            {RETRY_ICON}
            Try again
          </button>
        </div>
      ) : listing === null ? (
        <p className="muted">Reading scenes…</p>
      ) : listing.scenes.length === 0 ? (
        <div className="add-scene-empty">
          <span className="add-scene-empty-title">“{open.name}” has no scenes yet</span>
          <button type="button" className="btn btn-small" onClick={() => openProject(null)}>
            {BACK_ICON}
            Choose another project
          </button>
        </div>
      ) : visible.length === 0 ? (
        <div className="add-scene-empty">
          <span className="add-scene-empty-title">No scenes match “{query}”</span>
          <button type="button" className="btn btn-small" onClick={onClearQuery}>
            {CLEAR_ICON}
            Clear search
          </button>
        </div>
      ) : (
        <SceneGrid
          listing={listing}
          query={query}
          picked={picked}
          onToggle={onToggle}
          onSubmit={onSubmit}
        />
      )}
    </div>
  );
}

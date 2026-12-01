import { useEffect, useRef, useState } from "react";

/** Slider that live-updates its label but commits debounced (the ColourInput pattern); a sidecar write per drag tick would thrash the JSON file. Shared with the Background editor's Animated tab. With `onInput`, the debounced ticks are live (history-less) writes and `onCommit` fires once on release, so a drag reads as ONE undo step. */
export function DebouncedRange({
  value,
  min,
  max,
  step,
  label,
  onCommit,
  onInput,
  overflowMax = false,
  overflowMin = false,
  formatValue,
  disabled = false,
}: {
  value: number;
  min: number;
  max: number;
  step: number;
  label: string;
  onCommit: (v: number) => void;
  /** When present, the drag's debounced ticks call this (live, history-less) and `onCommit` fires only on release. */
  onInput?: (v: number) => void;
  /** Soft max: the track still spans min..max, but a typed value past max is kept and the thumb pins at 100%. */
  overflowMax?: boolean;
  /** Soft min: the mirror of `overflowMax`, a typed value below min is kept and the thumb pins at 0%. */
  overflowMin?: boolean;
  /** Spelling of the value button (default `toFixed(2)`); typing edits the plain number. */
  formatValue?: (v: number) => string;
  disabled?: boolean;
}) {
  const [v, setV] = useState(value);
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState("");
  const pending = useRef<number | null>(null);
  const latest = useRef(value);
  const dragValue = useRef(value);
  const dragged = useRef(false);
  const cancel = useRef(false);
  const editRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    setV(value);
    latest.current = value;
  }, [value]);
  useEffect(() => {
    if (editing) {
      editRef.current?.focus();
      editRef.current?.select();
    }
  }, [editing]);
  useEffect(
    () => () => {
      if (pending.current !== null) window.clearTimeout(pending.current);
    },
    [],
  );
  function schedule(next: number) {
    setV(next);
    dragValue.current = next;
    dragged.current = true;
    if (pending.current !== null) window.clearTimeout(pending.current);
    pending.current = window.setTimeout(
      () => {
        pending.current = null;
        if (next !== latest.current) {
          latest.current = next;
          (onInput ?? onCommit)(next);
        }
      },
      onInput ? 120 : 300,
    );
  }
  // Release ends a drag: flush the pending live tick and record ONE history commit.
  function release() {
    if (!dragged.current) return;
    dragged.current = false;
    if (pending.current !== null) {
      window.clearTimeout(pending.current);
      pending.current = null;
    }
    if (onInput || dragValue.current !== latest.current) {
      latest.current = dragValue.current;
      onCommit(dragValue.current);
    }
  }
  // Double-click the number to type a value: clamps to [min, max] but keeps the typed precision (a soft end doesn't clamp its own side).
  function finishEdit(commit: boolean) {
    setEditing(false);
    if (!commit) return;
    const parsed = Number(text);
    if (!Number.isFinite(parsed)) return;
    const clamped = Math.min(
      overflowMax ? Number.POSITIVE_INFINITY : max,
      Math.max(overflowMin ? Number.NEGATIVE_INFINITY : min, parsed),
    );
    if (pending.current !== null) {
      window.clearTimeout(pending.current);
      pending.current = null;
    }
    setV(clamped);
    if (clamped !== latest.current) {
      latest.current = clamped;
      onCommit(clamped);
    }
  }
  return (
    <span className="popover-inline">
      <input
        type="range"
        min={min}
        max={max}
        step={step}
        value={Math.min(overflowMax ? max : v, Math.max(overflowMin ? min : v, v))}
        aria-label={label}
        disabled={disabled}
        onChange={(e) => schedule(Number(e.target.value))}
        onPointerUp={release}
        onKeyUp={release}
        onBlur={release}
      />
      {editing ? (
        <input
          ref={editRef}
          className="range-value range-value-edit"
          value={text}
          inputMode="decimal"
          aria-label={`${label} value`}
          disabled={disabled}
          onChange={(e) => setText(e.target.value)}
          onBlur={() => {
            const commit = !cancel.current;
            cancel.current = false;
            finishEdit(commit);
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              cancel.current = false;
              (e.target as HTMLInputElement).blur();
            } else if (e.key === "Escape") {
              cancel.current = true;
              (e.target as HTMLInputElement).blur();
            }
          }}
        />
      ) : (
        <button
          type="button"
          className="range-value"
          title="Double-click to type a value"
          disabled={disabled}
          onDoubleClick={() => {
            setText(formatValue ? String(Number(v.toFixed(3))) : v.toFixed(2));
            setEditing(true);
          }}
        >
          {formatValue ? formatValue(v) : v.toFixed(2)}
        </button>
      )}
    </span>
  );
}

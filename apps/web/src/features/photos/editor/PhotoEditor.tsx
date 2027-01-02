import { Copy, Redo2, Undo2, X } from "lucide-react";
import { useCallback, useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";

import type { PhotoAsset } from "../../../api/photos";
import { assetDownloadUrl, assetPreviewUrl } from "../../../api/photos";
import { Button } from "../../../components/Button";
import { Dialog } from "../../../components/Dialog";
import { IconButton } from "../../../components/IconButton";
import { Spinner } from "../../../components/Spinner";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import { hasModifier, isEditableTarget } from "../../../lib/shortcuts";
import type { CanvasGesture } from "./EditorCanvas";
import { EditorCanvas, measureText } from "./EditorCanvas";
import type { ToolOptions } from "./EditorToolbar";
import { EditorToolbar, TOOLS } from "./EditorToolbar";
import type { AspectKey, EditorDoc, History, Layer, Point, TextLayer, Tool } from "./editorModel";
import {
  addLayer,
  aspectValue,
  commit,
  cropForAspect,
  EDITOR_COLORS,
  editedFilename,
  flipDoc,
  fontSize,
  isDegenerate,
  isEdited,
  newDoc,
  nextMarkerNumber,
  outputType,
  redo,
  removeLayer,
  replaceLayer,
  rotateDoc,
  startHistory,
  undo,
  workingSize,
} from "./editorModel";
import { exportDoc } from "./renderEdit";

export type LoadedImage = { mime: string; source: CanvasImageSource & { height: number; width: number } };

/** Decodes an image blob upright (EXIF orientation applied). */
async function decode(blob: Blob): Promise<CanvasImageSource & { height: number; width: number }> {
  return createImageBitmap(blob, { imageOrientation: "from-image" });
}

export type LoadOptions = {
  /** Skip the original and edit the 1600 px preview. */
  preview?: boolean;
  signal?: AbortSignal;
};

/**
 * The original when the browser can decode it (JPEG, PNG, WebP, AVIF, GIF), else the 1600 px preview (HEIC and the
 * rest), so every photo opens. An original that can't be fetched rejects: the editor asks before settling for less.
 */
export async function loadEditableImage(
  asset: PhotoAsset,
  { preview = false, signal }: LoadOptions = {},
): Promise<LoadedImage> {
  if (!preview) {
    const response = await fetch(assetDownloadUrl(asset), { signal });
    if (!response.ok) throw new Error(`Download failed: ${response.status}`);
    const blob = await response.blob();
    try {
      return { mime: asset.mime_type, source: await decode(blob) };
    } catch {
      // Not a format the browser decodes: fall through to the preview.
    }
  }
  const response = await fetch(assetPreviewUrl(asset), { signal });
  if (!response.ok) throw new Error(`Preview failed: ${response.status}`);
  return { mime: "image/jpeg", source: await decode(await response.blob()) };
}

/** After this long, the editor says why the original takes time and offers the preview. */
export const SLOW_LOAD_MS = 8000;

export type PhotoEditorProps = {
  asset: PhotoAsset;
  /** Encrypts and stores the saved copy (`PhotosApi.saveEditedCopy`). */
  onSave: (image: Blob, filename: string) => Promise<PhotoAsset>;
  onClose: () => void;
  onSaved: (copy: PhotoAsset) => void;
  loadImage?: (asset: PhotoAsset, options?: LoadOptions) => Promise<LoadedImage>;
  exportImage?: typeof exportDoc;
};

type Typing = { id: string; at: Point; text: string; existing: boolean };

let layerSequence = 0;
function layerId(): string {
  layerSequence += 1;
  return `layer-${Date.now().toString(36)}-${layerSequence}`;
}

const drawingTools = new Set<Tool>(["arrow", "line", "rect", "ellipse", "pen", "highlighter", "redact"]);

/**
 * Full-screen photo editor (`docs/design/photo-editor.md`), modelled on Omarchy's Omasnap: crop and turn, then arrows,
 * lines, boxes, ellipses, freehand, highlighter, text, numbered markers and redaction as movable layers. Saving writes
 * a new photo next to the original; the original never changes.
 */
export function PhotoEditor({
  asset,
  exportImage = exportDoc,
  loadImage = loadEditableImage,
  onClose,
  onSave,
  onSaved,
}: PhotoEditorProps) {
  const titleId = useId();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const [loaded, setLoaded] = useState<LoadedImage | null>(null);
  const [loadState, setLoadState] = useState<"loading" | "slow" | "failed">("loading");
  const [request, setRequest] = useState({ attempt: 0, preview: false });
  const [history, setHistory] = useState<History | null>(null);
  const [preview, setPreview] = useState<EditorDoc | null>(null);
  const [tool, setTool] = useState<Tool>("arrow");
  const [options, setOptions] = useState<ToolOptions>({
    color: EDITOR_COLORS[0],
    filled: false,
    redactStyle: "solid",
    size: 1,
  });
  const [aspect, setAspect] = useState<AspectKey>("free");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [typing, setTyping] = useState<Typing | null>(null);
  const [saving, setSaving] = useState(false);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const initialTurns = Math.round((asset.rotation ?? 0) / 90);

  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    setLoadState("loading");
    const slow = window.setTimeout(() => setLoadState("slow"), SLOW_LOAD_MS);
    loadImage(asset, { preview: request.preview, signal })
      .then((image) => {
        if (signal.aborted) return;
        setLoaded(image);
        // Start as the viewer shows it: the rotation override is baked into the copy.
        setHistory(startHistory(newDoc({ height: image.source.height, width: image.source.width }, initialTurns)));
      })
      .catch(() => {
        if (!signal.aborted) setLoadState("failed");
      })
      .finally(() => window.clearTimeout(slow));
    return () => {
      window.clearTimeout(slow);
      controller.abort();
    };
  }, [asset, initialTurns, loadImage, request]);

  useEffect(() => {
    rootRef.current?.focus();
  }, []);

  const doc = history?.present ?? null;
  const edited = doc ? isEdited(doc, initialTurns) || typing !== null : false;
  const selected = doc?.layers.find((layer) => layer.id === selectedId) ?? null;

  const apply = useCallback((change: (doc: EditorDoc) => EditorDoc) => {
    setHistory((current) => (current ? commit(current, change(current.present)) : current));
  }, []);

  const typingRef = useRef<Typing | null>(null);
  typingRef.current = typing;

  const finishTyping = useCallback(() => {
    const current = typingRef.current;
    if (!current) return;
    typingRef.current = null;
    setTyping(null);
    setHistory((state) => {
      if (!state) return state;
      const present = state.present;
      const existing = present.layers.find((layer) => layer.id === current.id) as TextLayer | undefined;
      if (current.text.trim() === "") {
        return existing ? commit(state, removeLayer(present, current.id)) : state;
      }
      if (existing) {
        return existing.text === current.text
          ? state
          : commit(state, replaceLayer(present, { ...existing, text: current.text }));
      }
      const layer: TextLayer = {
        at: current.at,
        color: options.color,
        id: current.id,
        kind: "text",
        size: options.size,
        text: current.text,
      };
      return commit(state, addLayer(present, layer));
    });
  }, [options.color, options.size]);

  const chooseTool = useCallback(
    (next: Tool) => {
      finishTyping();
      setTool(next);
      if (next !== "select") setSelectedId(null);
    },
    [finishTyping],
  );

  const changeOptions = useCallback(
    (change: Partial<ToolOptions>) => {
      setOptions((current) => ({ ...current, ...change }));
      if (!selected) return;
      const restyled = { ...selected } as Layer & Partial<{ filled: boolean; style: string }>;
      if (change.color !== undefined && selected.kind !== "redact") restyled.color = change.color;
      if (change.size !== undefined) restyled.size = change.size;
      if (change.filled !== undefined && (selected.kind === "rect" || selected.kind === "ellipse")) {
        restyled.filled = change.filled;
      }
      if (change.redactStyle !== undefined && selected.kind === "redact") restyled.style = change.redactStyle;
      apply((current) => replaceLayer(current, restyled as Layer));
    },
    [apply, selected],
  );

  const requestClose = useCallback(() => {
    if (edited) setConfirmDiscard(true);
    else onClose();
  }, [edited, onClose]);

  const save = useCallback(async () => {
    if (!loaded || !history || saving) return;
    finishTyping();
    setSaving(true);
    try {
      const type = outputType(loaded.mime);
      const blob = await exportImage(loaded.source, history.present, type);
      const copy = await onSave(blob, editedFilename(asset.filename, t("editor.filenameSuffix"), type));
      showToast({ message: t("editor.saved"), tone: "success" });
      onSaved(copy);
    } catch {
      showToast({ message: t("editor.saveError"), tone: "danger" });
    } finally {
      setSaving(false);
    }
  }, [asset.filename, exportImage, finishTyping, history, loaded, onSave, onSaved, saving]);

  const copyImage = useCallback(async () => {
    try {
      if (!loaded || !history) return;
      const blob = await exportImage(loaded.source, history.present, "image/png");
      await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
      showToast({ message: t("editor.copied"), tone: "success" });
    } catch {
      showToast({ message: t("editor.copyError"), tone: "danger" });
    }
  }, [exportImage, history, loaded]);

  const keys = useRef({ chooseTool, copyImage, requestClose, save });
  keys.current = { chooseTool, copyImage, requestClose, save };

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (confirmDiscard || isEditableTarget(event.target)) return;
      const modifier = hasModifier(event);
      const key = event.key.toLowerCase();
      if (modifier && key === "z") {
        event.preventDefault();
        setHistory((current) => (current ? (event.shiftKey ? redo(current) : undo(current)) : current));
        setSelectedId(null);
      } else if (modifier && key === "y") {
        event.preventDefault();
        setHistory((current) => (current ? redo(current) : current));
      } else if (modifier && key === "s") {
        event.preventDefault();
        void keys.current.save();
      } else if (modifier && key === "c" && !window.getSelection()?.toString()) {
        event.preventDefault();
        void keys.current.copyImage();
      } else if (event.key === "Escape") {
        event.preventDefault();
        if (selectedId) setSelectedId(null);
        else keys.current.requestClose();
      } else if ((event.key === "Delete" || event.key === "Backspace") && selectedId) {
        event.preventDefault();
        apply((current) => removeLayer(current, selectedId));
        setSelectedId(null);
      } else if (!modifier && !event.altKey) {
        const picked = TOOLS.find((entry) => entry.key === key);
        if (picked) {
          event.preventDefault();
          keys.current.chooseTool(picked.tool);
        } else if (/^[1-7]$/.test(event.key)) {
          event.preventDefault();
          setOptions((current) => ({ ...current, color: EDITOR_COLORS[Number(event.key) - 1] }));
        }
      }
    }
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [apply, confirmDiscard, selectedId]);

  function begin(point: Point, hit: Layer | null): CanvasGesture | null {
    if (!doc) return null;
    finishTyping();
    if (tool === "select") {
      setSelectedId(hit?.id ?? null);
      return hit ? { kind: "move", id: hit.id, layer: hit, start: point } : null;
    }
    if (tool === "text") {
      if (hit?.kind === "text") {
        setTyping({ at: hit.at, existing: true, id: hit.id, text: hit.text });
      } else {
        const size = fontSize(options.size, workingSize(doc));
        setTyping({ at: { x: point.x, y: point.y - size * 0.6 }, existing: false, id: layerId(), text: "" });
      }
      return null;
    }
    if (tool === "marker") {
      const layer: Layer = {
        at: point,
        color: options.color,
        id: layerId(),
        kind: "marker",
        number: nextMarkerNumber(doc.layers),
        size: options.size,
      };
      apply((current) => addLayer(current, layer));
      return null;
    }
    if (!drawingTools.has(tool)) return null;
    const common = { color: options.color, id: layerId(), size: options.size };
    let layer: Layer;
    switch (tool) {
      case "pen":
      case "highlighter":
        layer = { ...common, kind: tool, points: [point] };
        break;
      case "rect":
      case "ellipse":
        layer = { ...common, filled: options.filled, from: point, kind: tool, to: point };
        break;
      case "redact":
        layer = { ...common, color: "#111111", from: point, kind: "redact", style: options.redactStyle, to: point };
        break;
      default:
        layer = { ...common, from: point, kind: tool as "arrow" | "line", to: point };
    }
    setSelectedId(null);
    return { kind: "draw", layer };
  }

  function commitGesture(next: EditorDoc) {
    setPreview(null);
    if (!history) return;
    const added = next.layers.find((layer) => !history.present.layers.some((existing) => existing.id === layer.id));
    if (added && isDegenerate(added)) return;
    apply(() => next);
  }

  function editText(_point: Point, hit: Layer | null) {
    if (hit?.kind === "text") {
      setTool("text");
      setTyping({ at: hit.at, existing: true, id: hit.id, text: hit.text });
    }
  }

  const image = doc ? workingSize(doc) : { height: 1, width: 1 };
  const typingLayer = typing && doc ? doc.layers.find((layer) => layer.id === typing.id) : undefined;
  const typingSize = typingLayer?.size ?? options.size;
  const typingColor = typingLayer?.color ?? options.color;

  return createPortal(
    <div
      aria-labelledby={titleId}
      aria-modal="true"
      className="fixed inset-0 z-[60] flex animate-fade-in flex-col bg-media text-white outline-none [color-scheme:dark]"
      ref={rootRef}
      role="dialog"
      tabIndex={-1}
    >
      <header className="flex h-14 shrink-0 items-center justify-between gap-3 border-b border-white/8 bg-lacquer px-3 sm:px-4">
        <div className="flex min-w-0 items-center gap-2">
          <IconButton
            icon={<X />}
            label={t("editor.cancel")}
            onClick={requestClose}
            tooltipSide="bottom"
            variant="overlay"
          />
          <div className="min-w-0">
            <h2 className="truncate text-base font-semibold" id={titleId}>
              {t("editor.title")}
            </h2>
            <p className="truncate text-xs text-white/55">{asset.filename}</p>
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <IconButton
            disabled={!history?.past.length}
            icon={<Undo2 />}
            label={`${t("editor.undo")} · Ctrl Z`}
            onClick={() => setHistory((current) => (current ? undo(current) : current))}
            tooltipSide="bottom"
            variant="overlay"
          />
          <IconButton
            disabled={!history?.future.length}
            icon={<Redo2 />}
            label={`${t("editor.redo")} · Ctrl Shift Z`}
            onClick={() => setHistory((current) => (current ? redo(current) : current))}
            tooltipSide="bottom"
            variant="overlay"
          />
          <span className="hidden sm:contents">
            <IconButton
              disabled={!doc}
              icon={<Copy />}
              label={`${t("editor.copy")} · Ctrl C`}
              onClick={() => void copyImage()}
              tooltipSide="bottom"
              variant="overlay"
            />
          </span>
          <Button
            className="ml-1.5"
            disabled={!edited || saving}
            loading={saving}
            onClick={() => void save()}
            variant="primary"
          >
            {saving ? t("editor.saving") : t("editor.save")}
          </Button>
        </div>
      </header>

      <div className="relative min-h-0 flex-1 overflow-hidden">
        {loaded && doc ? (
          <EditorCanvas
            aspect={aspectValue(doc, aspect)}
            doc={doc}
            onBegin={begin}
            onChange={setPreview}
            onCommit={commitGesture}
            onDoubleClick={editText}
            preview={preview}
            selectedId={selectedId}
            source={loaded.source}
            tool={tool}
            typingId={typing?.existing ? typing.id : null}
          >
            {({ scale, toScreen }) =>
              typing ? (
                <TextInput
                  at={toScreen(typing.at)}
                  color={typingColor}
                  fontPx={fontSize(typingSize, image) * scale}
                  onCancel={() => setTyping(null)}
                  onChange={(text) => setTyping((current) => (current ? { ...current, text } : current))}
                  onDone={finishTyping}
                  value={typing.text}
                />
              ) : null
            }
          </EditorCanvas>
        ) : (
          <div className="absolute inset-0 grid place-items-center text-sm text-white/70">
            <div className="flex max-w-sm flex-col items-center gap-4 px-6 text-center">
              {loadState === "failed" ? (
                <p role="alert">{t("editor.loadError")}</p>
              ) : (
                <div className="flex flex-col items-center gap-2" role="status">
                  <span className="inline-flex items-center gap-2">
                    <Spinner />
                    {t("editor.loading")}
                  </span>
                  {loadState === "slow" ? <p>{t("editor.loadSlow")}</p> : null}
                </div>
              )}
              {loadState === "loading" ? null : (
                <div className="flex flex-wrap justify-center gap-2">
                  {loadState === "failed" ? (
                    <Button
                      onClick={() => setRequest((current) => ({ ...current, attempt: current.attempt + 1 }))}
                      variant="primary"
                    >
                      {t("editor.loadRetry")}
                    </Button>
                  ) : null}
                  {request.preview ? null : (
                    <Button onClick={() => setRequest((current) => ({ ...current, preview: true }))}>
                      {t("editor.loadPreview")}
                    </Button>
                  )}
                </div>
              )}
            </div>
          </div>
        )}
        {doc ? (
          <EditorToolbar
            aspect={aspect}
            onAspect={(key) => {
              setAspect(key);
              apply((current) => ({ ...current, crop: cropForAspect(current, aspectValue(current, key)) }));
            }}
            onFlip={() => apply(flipDoc)}
            onOptions={changeOptions}
            onResetCrop={() => {
              setAspect("free");
              apply((current) => ({ ...current, crop: cropForAspect(current, null) }));
            }}
            onRotate={(direction) => apply((current) => rotateDoc(current, direction))}
            onTool={chooseTool}
            options={options}
            selectedKind={selected?.kind ?? null}
            tool={tool}
          />
        ) : null}
      </div>

      <Dialog
        actions={
          <>
            <Button onClick={() => setConfirmDiscard(false)}>{t("editor.keepEditing")}</Button>
            <Button
              data-autofocus
              onClick={() => {
                setConfirmDiscard(false);
                onClose();
              }}
              variant="danger"
            >
              {t("editor.discard")}
            </Button>
          </>
        }
        description={t("editor.discardBody")}
        onOpenChange={setConfirmDiscard}
        open={confirmDiscard}
        size="sm"
        title={t("editor.discardTitle")}
        tone="danger"
      >
        {null}
      </Dialog>
    </div>,
    document.body,
  );
}

function TextInput({
  at,
  color,
  fontPx,
  onCancel,
  onChange,
  onDone,
  value,
}: {
  at: Point;
  color: string;
  fontPx: number;
  onCancel: () => void;
  onChange: (text: string) => void;
  onDone: () => void;
  value: string;
}) {
  const ref = useRef<HTMLTextAreaElement | null>(null);
  useEffect(() => {
    ref.current?.focus();
  }, []);
  const lines = value.split("\n");
  const width = Math.max(fontPx * 4, ...lines.map((line) => measureText(line, fontPx) + fontPx));
  return (
    <textarea
      aria-label={t("editor.textLabel")}
      className="absolute resize-none overflow-hidden rounded-sm border border-dashed border-white/80 bg-black/25 p-0 font-semibold leading-[1.2] outline-none"
      onBlur={onDone}
      onChange={(event) => onChange(event.target.value)}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === "Escape") {
          event.preventDefault();
          onCancel();
        } else if (event.key === "Enter" && !event.shiftKey) {
          event.preventDefault();
          onDone();
        }
      }}
      onPointerDown={(event) => event.stopPropagation()}
      placeholder={t("editor.textPlaceholder")}
      ref={ref}
      rows={lines.length}
      style={{ color, fontSize: fontPx, height: lines.length * fontPx * 1.2 + 4, left: at.x, top: at.y, width }}
      value={value}
    />
  );
}

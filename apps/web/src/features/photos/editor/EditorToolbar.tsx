import {
  ArrowUpRight,
  Circle,
  Crop,
  EyeOff,
  FlipHorizontal,
  Hash,
  Highlighter,
  Minus,
  MousePointer2,
  PenLine,
  RotateCcw,
  RotateCw,
  Square,
  Type,
} from "lucide-react";
import type { ReactNode } from "react";

import { Tooltip } from "../../../components/Tooltip";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import type { AspectKey, RedactStyle, StrokeSize, Tool } from "./editorModel";
import { EDITOR_COLORS } from "./editorModel";

/** Tools in toolbar order, with the key that picks each (as in Omasnap). */
export const TOOLS: { icon: ReactNode; key: string; tool: Tool }[] = [
  { icon: <MousePointer2 />, key: "v", tool: "select" },
  { icon: <Crop />, key: "c", tool: "crop" },
  { icon: <ArrowUpRight />, key: "a", tool: "arrow" },
  { icon: <Minus />, key: "l", tool: "line" },
  { icon: <Square />, key: "r", tool: "rect" },
  { icon: <Circle />, key: "o", tool: "ellipse" },
  { icon: <PenLine />, key: "f", tool: "pen" },
  { icon: <Highlighter />, key: "h", tool: "highlighter" },
  { icon: <Type />, key: "t", tool: "text" },
  { icon: <Hash />, key: "n", tool: "marker" },
  { icon: <EyeOff />, key: "x", tool: "redact" },
];

const groupBreaks = new Set<Tool>(["arrow", "pen", "text", "redact"]);

const pill =
  "flex items-center gap-1 rounded-xl border border-white/10 bg-media-raised/95 p-1 shadow-xl backdrop-blur-md";

function ToolButton({
  active,
  children,
  label,
  onClick,
  shortcut,
}: {
  active?: boolean;
  children: ReactNode;
  label: string;
  onClick: () => void;
  shortcut?: string;
}) {
  return (
    <Tooltip label={shortcut ? `${label} · ${shortcut.toUpperCase()}` : label} side="top">
      <button
        aria-label={label}
        aria-pressed={active}
        className={cx(
          "focus-ring inline-flex size-9 items-center justify-center rounded-md transition-colors duration-150 [&_svg]:size-[1.125rem]",
          active ? "bg-accent-soft text-accent-ink" : "text-white/80 hover:bg-white/10 hover:text-white",
        )}
        onClick={onClick}
        type="button"
      >
        {children}
      </button>
    </Tooltip>
  );
}

function Chip({ active, children, onClick }: { active: boolean; children: ReactNode; onClick: () => void }) {
  return (
    <button
      aria-pressed={active}
      className={cx(
        "focus-ring h-8 rounded-md px-2.5 text-sm font-medium transition-colors duration-150",
        active ? "bg-accent-soft text-accent-ink" : "text-white/75 hover:bg-white/10 hover:text-white",
      )}
      onClick={onClick}
      type="button"
    >
      {children}
    </button>
  );
}

function Divider() {
  return <span aria-hidden="true" className="mx-0.5 h-5 w-px bg-white/12" />;
}

export type ToolOptions = {
  color: string;
  filled: boolean;
  redactStyle: RedactStyle;
  size: StrokeSize;
};

export type EditorToolbarProps = {
  aspect: AspectKey;
  onAspect: (aspect: AspectKey) => void;
  onFlip: () => void;
  onOptions: (options: Partial<ToolOptions>) => void;
  onResetCrop: () => void;
  onRotate: (direction: 1 | -1) => void;
  onTool: (tool: Tool) => void;
  options: ToolOptions;
  /** The kind of the selected layer, whose options the bar then shows. */
  selectedKind: Tool | null;
  tool: Tool;
};

const aspectLabels: Record<AspectKey, string> = {
  free: "editor.crop.free",
  original: "editor.crop.original",
  square: "editor.crop.square",
  "4:3": "4:3",
  "16:9": "16:9",
};

/** The floating bars at the bottom of the editor: options of the current tool, then the tools. */
export function EditorToolbar({
  aspect,
  onAspect,
  onFlip,
  onOptions,
  onResetCrop,
  onRotate,
  onTool,
  options,
  selectedKind,
  tool,
}: EditorToolbarProps) {
  const shown = tool === "select" ? selectedKind : tool;
  const drawing = shown !== null && shown !== "select" && shown !== "crop";
  return (
    <div className="pointer-events-none absolute inset-x-0 bottom-4 z-10 flex flex-col items-center gap-2 px-3">
      {tool === "crop" ? (
        <div className={cx(pill, "pointer-events-auto flex-wrap justify-center")}>
          <fieldset aria-label={t("editor.crop.aspect")} className="flex items-center gap-0.5">
            {(Object.keys(aspectLabels) as AspectKey[]).map((key) => (
              <Chip active={aspect === key} key={key} onClick={() => onAspect(key)}>
                {aspectLabels[key].startsWith("editor.")
                  ? t(aspectLabels[key] as "editor.crop.free")
                  : aspectLabels[key]}
              </Chip>
            ))}
          </fieldset>
          <Divider />
          <ToolButton label={t("editor.rotateLeft")} onClick={() => onRotate(-1)}>
            <RotateCcw />
          </ToolButton>
          <ToolButton label={t("editor.rotateRight")} onClick={() => onRotate(1)}>
            <RotateCw />
          </ToolButton>
          <ToolButton label={t("editor.flip")} onClick={onFlip}>
            <FlipHorizontal />
          </ToolButton>
          <Divider />
          <Chip active={false} onClick={onResetCrop}>
            {t("editor.crop.reset")}
          </Chip>
        </div>
      ) : null}
      {drawing ? (
        <div className={cx(pill, "pointer-events-auto flex-wrap justify-center")}>
          {shown === "redact" ? (
            <fieldset aria-label={t("editor.tool.redact")} className="flex items-center gap-0.5">
              <Chip active={options.redactStyle === "solid"} onClick={() => onOptions({ redactStyle: "solid" })}>
                {t("editor.redact.solid")}
              </Chip>
              <Chip active={options.redactStyle === "pixelate"} onClick={() => onOptions({ redactStyle: "pixelate" })}>
                {t("editor.redact.pixelate")}
              </Chip>
            </fieldset>
          ) : (
            <>
              <fieldset aria-label={t("editor.color")} className="flex items-center gap-1 px-1">
                {EDITOR_COLORS.map((color, index) => (
                  <Tooltip
                    key={color}
                    label={`${t(`editor.colorName.${index}` as "editor.colorName.0")} · ${index + 1}`}
                  >
                    <button
                      aria-label={t(`editor.colorName.${index}` as "editor.colorName.0")}
                      aria-pressed={options.color === color}
                      className={cx(
                        "focus-ring size-6 rounded-full border border-white/25 transition-transform duration-150",
                        options.color === color
                          ? "scale-110 ring-2 ring-white ring-offset-2 ring-offset-media-raised"
                          : "hover:scale-110",
                      )}
                      onClick={() => onOptions({ color })}
                      style={{ background: color }}
                      type="button"
                    />
                  </Tooltip>
                ))}
              </fieldset>
              <Divider />
              <fieldset aria-label={t("editor.size")} className="flex items-center gap-0.5">
                {([0, 1, 2] as StrokeSize[]).map((size) => (
                  <ToolButton
                    active={options.size === size}
                    key={size}
                    label={t(`editor.size.${size}` as "editor.size.0")}
                    onClick={() => onOptions({ size })}
                  >
                    <span
                      aria-hidden="true"
                      className="rounded-full bg-current"
                      style={{ height: 2 + size * 3, width: 16 }}
                    />
                  </ToolButton>
                ))}
              </fieldset>
              {shown === "rect" || shown === "ellipse" ? (
                <>
                  <Divider />
                  <Chip active={options.filled} onClick={() => onOptions({ filled: !options.filled })}>
                    {t("editor.fill")}
                  </Chip>
                </>
              ) : null}
            </>
          )}
        </div>
      ) : null}
      <div
        aria-label={t("editor.tools")}
        className={cx(pill, "pointer-events-auto max-w-full overflow-x-auto [scrollbar-width:none]")}
        role="toolbar"
      >
        {TOOLS.map(({ icon, key, tool: item }) => (
          <span className="contents" key={item}>
            {groupBreaks.has(item) ? <Divider /> : null}
            <ToolButton
              active={tool === item}
              label={t(`editor.tool.${item}` as "editor.tool.select")}
              onClick={() => onTool(item)}
              shortcut={key}
            >
              {icon}
            </ToolButton>
          </span>
        ))}
      </div>
    </div>
  );
}

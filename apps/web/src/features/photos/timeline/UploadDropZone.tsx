import { Upload } from "lucide-react";
import type { DragEvent, ReactNode } from "react";
import { useRef, useState } from "react";

import { formatMessage, formatNumber } from "../../../lib/format";

function draggedFileCount(event: DragEvent<HTMLElement>): number {
  const { dataTransfer } = event;
  if (!dataTransfer || !Array.from(dataTransfer.types ?? []).includes("Files")) return 0;
  const items = Array.from(dataTransfer.items ?? []).filter((item) => item.kind === "file");
  return Math.max(1, items.length);
}

/** Drop target over the timeline with the "Suelta para subir 12 fotos" overlay. */
export function UploadDropZone({
  children,
  destination = null,
  disabled = false,
  onFiles,
}: {
  children: ReactNode;
  /** "Se guardará en Familia", under the invitation to drop. */
  destination?: string | null;
  disabled?: boolean;
  onFiles: (files: File[]) => void;
}) {
  const [count, setCount] = useState(0);
  const depth = useRef(0);

  function reset() {
    depth.current = 0;
    setCount(0);
  }

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: pointer-only helper (backdrop/propagation guard); keyboard has its own path
    <div
      className="relative flex min-h-0 flex-1 flex-col"
      onDragEnter={(event) => {
        if (disabled) return;
        const files = draggedFileCount(event);
        if (files === 0) return;
        event.preventDefault();
        depth.current += 1;
        setCount(files);
      }}
      onDragLeave={() => {
        if (depth.current === 0) return;
        depth.current -= 1;
        if (depth.current === 0) setCount(0);
      }}
      onDragOver={(event) => {
        if (disabled || draggedFileCount(event) === 0) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = "copy";
      }}
      onDrop={(event) => {
        if (disabled || count === 0) return;
        event.preventDefault();
        const files = Array.from(event.dataTransfer.files ?? []);
        reset();
        if (files.length > 0) onFiles(files);
      }}
    >
      {children}
      {count > 0 ? (
        <div
          aria-live="polite"
          className="pointer-events-none absolute inset-0 z-40 grid place-items-center rounded-xl border-2 border-dashed border-accent bg-accent-soft/80 backdrop-blur-sm"
        >
          <span className="grid justify-items-center gap-1 text-accent-ink">
            <span className="flex items-center gap-2 text-md font-semibold">
              <Upload aria-hidden="true" className="size-5" />
              {formatMessage("photos.upload.drop", { count: formatNumber(count) })}
            </span>
            {destination ? <span className="text-base">{destination}</span> : null}
          </span>
        </div>
      ) : null}
    </div>
  );
}

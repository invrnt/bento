import type { DragEvent, RefObject } from "react";
import { useRef, useState } from "react";

import type { DriveApi } from "../../api/drive";
import { desktopBridge } from "../../api/settingsDesktop";
import { t } from "../../i18n/dictionary";
import { endDriveDrag, isDriveDragActive } from "./dragMove";
import type { LocalPathOptions, UploadProgress, UploadSelection, UploadSummary } from "./folderUpload";
import { selectionFromDataTransfer, selectionFromFiles, uploadSelection } from "./folderUpload";
import { withoutDeveloperFiles } from "./uploadExclusions";

export type UseDriveUploadOptions = {
  api: DriveApi;
  /** Where uploads land: the open folder. */
  folderId: string | null;
  /** Refreshes the listing after an upload. */
  reload: () => Promise<void>;
};

export type DriveUpload = {
  /** Files from the desktop are over the page (not a drag that moves Drive items). */
  dragActive: boolean;
  /** Hides the finished (or failed) upload panel. */
  dismiss: () => void;
  /** Drag handlers for the whole page: desktop files upload, Drive items only drop on folders. */
  dropZoneProps: {
    onDragEnter: (event: DragEvent<HTMLElement>) => void;
    onDragLeave: (event: DragEvent<HTMLElement>) => void;
    onDragOver: (event: DragEvent<HTMLElement>) => void;
    onDrop: (event: DragEvent<HTMLElement>) => void;
  };
  error: string | null;
  fileInputRef: RefObject<HTMLInputElement | null>;
  folderInputRef: RefObject<HTMLInputElement | null>;
  pickFiles: () => void;
  pickFolder: () => void;
  progress: UploadProgress | null;
  summary: UploadSummary | null;
  /** Uploads what a file or folder input picked. */
  uploadFiles: (files: File[]) => void;
  uploading: boolean;
};

/** Uploads into the open folder from the pickers or a desktop drop, with progress and a summary. */
export function useDriveUpload({ api, folderId, reload }: UseDriveUploadOptions): DriveUpload {
  const [progress, setProgress] = useState<UploadProgress | null>(null);
  const [summary, setSummary] = useState<UploadSummary | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dragActive, setDragActive] = useState(false);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const folderInputRef = useRef<HTMLInputElement | null>(null);
  const dragDepthRef = useRef(0);

  async function startUpload(picked: UploadSelection) {
    if (picked.files.length === 0 && picked.directories.length === 0 && !picked.unreadable?.length) {
      return;
    }

    setSummary(null);
    setError(null);
    setProgress({
      completedFiles: 0,
      currentPath: null,
      phase: "preparing",
      totalDirectories: picked.directories.length,
      totalFiles: picked.files.length,
    });
    try {
      const { selection, skipped } = await withoutDeveloperFiles(api, picked);
      const result = await uploadSelection({
        api,
        destinationFolderId: folderId,
        onProgress: setProgress,
        selection,
      });
      setSummary(skipped.length > 0 ? { ...result, excluded: skipped } : result);
      await reload();
    } catch (uploadError) {
      setError(uploadError instanceof Error ? uploadError.message : t("drive.error.action"));
    } finally {
      setProgress(null);
    }
  }

  async function uploadDropped(event: DragEvent<HTMLElement>) {
    event.preventDefault();
    dragDepthRef.current = 0;
    setDragActive(false);
    setError(null);
    try {
      const selection = await selectionFromDataTransfer(event.dataTransfer, localPathOptions());
      await startUpload(selection);
    } catch (readError) {
      setError(readError instanceof Error ? readError.message : t("drive.upload.readError"));
    }
  }

  return {
    dragActive,
    dismiss: () => {
      setError(null);
      setSummary(null);
    },
    dropZoneProps: {
      onDragEnter: (event) => {
        if (isDriveDragActive()) {
          return;
        }
        event.preventDefault();
        dragDepthRef.current += 1;
        setDragActive(true);
      },
      onDragLeave: (event) => {
        if (isDriveDragActive()) {
          return;
        }
        event.preventDefault();
        dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
        if (dragDepthRef.current === 0) {
          setDragActive(false);
        }
      },
      onDragOver: (event) => {
        if (isDriveDragActive()) {
          // Moving inside Drive: only folders accept the drop.
          event.dataTransfer.dropEffect = "none";
          return;
        }
        event.preventDefault();
        event.dataTransfer.dropEffect = "copy";
      },
      onDrop: (event) => {
        if (isDriveDragActive()) {
          endDriveDrag();
          return;
        }
        void uploadDropped(event);
      },
    },
    error,
    fileInputRef,
    folderInputRef,
    pickFiles: () => fileInputRef.current?.click(),
    pickFolder: () => folderInputRef.current?.click(),
    progress,
    summary,
    uploadFiles: (files) => void startUpload(selectionFromFiles(files, localPathOptions())),
    uploading: progress !== null,
  };
}

/** On the desktop, files carry their local path so the engine can read what the web view can't. */
function localPathOptions(): LocalPathOptions {
  const bridge = desktopBridge();
  const pathForFile = bridge?.pathForFile;
  return pathForFile ? { pathForFile: (file) => pathForFile(file) } : {};
}

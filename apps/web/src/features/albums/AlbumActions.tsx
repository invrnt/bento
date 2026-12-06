import { Copy, FolderOpen, MoreHorizontal, PencilLine, Trash2 } from "lucide-react";
import type { FormEvent, ReactNode } from "react";
import { useState } from "react";

import type { Album, AlbumsApi } from "../../api/albums";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { Input } from "../../components/Input";
import type { MenuItem } from "../../components/Menu";
import { Menu } from "../../components/Menu";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { copyText } from "../../lib/clipboard";
import { formatMessage } from "../../lib/format";

export type AlbumActionHandlers = {
  onCopyName?: () => void;
  onDelete: () => void;
  onOpen?: () => void;
  onRename: () => void;
};

/** One builder for the album card / album page `…` menu and its right-click menu. */
export function getAlbumActions({ onCopyName, onDelete, onOpen, onRename }: AlbumActionHandlers): MenuItem[] {
  const items: MenuItem[] = [];
  if (onOpen) {
    items.push({ icon: <FolderOpen />, id: "open", label: t("drive.action.open"), onSelect: onOpen });
  }
  items.push({ icon: <PencilLine />, id: "rename", label: t("menus.albums.rename"), onSelect: onRename });
  if (onCopyName) {
    items.push({ icon: <Copy />, id: "copy-name", label: t("menus.albums.copyName"), onSelect: onCopyName });
  }
  items.push({
    icon: <Trash2 />,
    id: "delete",
    label: t("menus.albums.delete"),
    onSelect: onDelete,
    separatorBefore: true,
    tone: "danger",
  });
  return items;
}

export function albumMenuLabel(album: Pick<Album, "title">): string {
  return formatMessage("menus.albums.label", { album: album.title });
}

export type AlbumActionsMenuProps = {
  album: Pick<Album, "title">;
  items: MenuItem[];
  triggerClassName?: string;
  triggerVariant?: "secondary" | "ghost";
};

/** The `…` button that lists an album's actions. */
export function AlbumActionsMenu({ album, items, triggerClassName, triggerVariant = "ghost" }: AlbumActionsMenuProps) {
  return (
    <Menu
      items={items}
      label={albumMenuLabel(album)}
      trigger={<MoreHorizontal aria-hidden="true" />}
      triggerClassName={triggerClassName}
      triggerVariant={triggerVariant}
    />
  );
}

type PendingAlbumAction = { album: Album; type: "rename" | "delete" } | null;

export type UseAlbumActionsOptions = {
  api: Pick<AlbumsApi, "deleteAlbum" | "renameAlbum">;
  /** Runs after the album was deleted (the server keeps its photos). */
  onDeleted?: (album: Album) => void;
  /** Runs with the server's copy of the renamed album. */
  onRenamed?: (album: Album) => void;
};

export type AlbumActions = {
  /** Menu entries for one album; pass `onOpen` to include "Abrir". */
  actionsFor: (album: Album, options?: { onOpen?: () => void }) => MenuItem[];
  /** Render once; holds the rename and delete dialogs. */
  dialogs: ReactNode;
  requestDelete: (album: Album) => void;
  requestRename: (album: Album) => void;
};

/** Rename / delete flows shared by the albums grid and the album page. */
export function useAlbumActions({ api, onDeleted, onRenamed }: UseAlbumActionsOptions): AlbumActions {
  const [pending, setPending] = useState<PendingAlbumAction>(null);
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  function open(type: "rename" | "delete", album: Album) {
    setPending({ album, type });
    setValue(album.title);
    setError(null);
    setBusy(false);
  }

  function close() {
    if (!busy) {
      setPending(null);
      setError(null);
    }
  }

  async function submitRename(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!pending || busy) return;
    const album = pending.album;
    const title = value.trim();
    if (!title) {
      setError(t("menus.albums.nameRequired"));
      return;
    }
    if (title === album.title) {
      setPending(null);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const renamed = await api.renameAlbum(album.id, title);
      setBusy(false);
      setPending(null);
      onRenamed?.(renamed);
      showToast({ message: formatMessage("menus.albums.renamed", { album: renamed.title }), tone: "success" });
    } catch (caught) {
      setBusy(false);
      setError(caught instanceof Error && caught.message ? caught.message : t("menus.albums.renameError"));
    }
  }

  async function confirmDelete() {
    if (!pending || busy) return;
    const album = pending.album;
    setBusy(true);
    setError(null);
    try {
      await api.deleteAlbum(album.id);
      setBusy(false);
      setPending(null);
      onDeleted?.(album);
      showToast({ message: formatMessage("menus.albums.deleted", { album: album.title }), tone: "success" });
    } catch (caught) {
      setBusy(false);
      setError(caught instanceof Error && caught.message ? caught.message : t("menus.albums.deleteError"));
    }
  }

  function actionsFor(album: Album, options: { onOpen?: () => void } = {}): MenuItem[] {
    return getAlbumActions({
      onCopyName: () => void copyAlbumName(album),
      onDelete: () => open("delete", album),
      onOpen: options.onOpen,
      onRename: () => open("rename", album),
    });
  }

  const dialogs =
    pending?.type === "rename" ? (
      <Dialog
        actions={
          <>
            <Button onClick={close} variant="ghost">
              {t("drive.dialog.cancel")}
            </Button>
            <Button form="album-rename-form" loading={busy} type="submit" variant="primary">
              {t("drive.dialog.save")}
            </Button>
          </>
        }
        icon={<PencilLine />}
        onOpenChange={(next) => (next ? undefined : close())}
        open
        size="sm"
        title={t("menus.albums.renameTitle")}
      >
        <form className="grid gap-3" id="album-rename-form" noValidate onSubmit={(event) => void submitRename(event)}>
          <Input
            data-autofocus
            label={t("menus.albums.nameLabel")}
            maxLength={200}
            onChange={(event) => {
              setValue(event.currentTarget.value);
              if (error) setError(null);
            }}
            onFocus={(event) => event.currentTarget.select()}
            value={value}
          />
          {error ? (
            <Callout role="alert" tone="danger">
              {error}
            </Callout>
          ) : null}
        </form>
      </Dialog>
    ) : pending?.type === "delete" ? (
      <Dialog
        actions={
          <>
            <Button data-autofocus onClick={close} variant="ghost">
              {t("drive.dialog.cancel")}
            </Button>
            <Button leadingIcon={<Trash2 />} loading={busy} onClick={() => void confirmDelete()} variant="danger">
              {t("menus.albums.deleteConfirm")}
            </Button>
          </>
        }
        description={formatMessage("menus.albums.deleteBody", { album: pending.album.title })}
        icon={<Trash2 />}
        onOpenChange={(next) => (next ? undefined : close())}
        open
        size="sm"
        title={t("menus.albums.deleteTitle")}
        tone="danger"
      >
        {error ? (
          <Callout role="alert" tone="danger">
            {error}
          </Callout>
        ) : null}
      </Dialog>
    ) : null;

  return {
    actionsFor,
    dialogs,
    requestDelete: (album) => open("delete", album),
    requestRename: (album) => open("rename", album),
  };
}

async function copyAlbumName(album: Album) {
  const copied = await copyText(album.title);
  showToast(
    copied
      ? { message: t("menus.albums.copied"), tone: "success" }
      : { message: t("menus.albums.copyFailed"), tone: "danger" },
  );
}

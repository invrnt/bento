import { useEffect, useState } from "react";

import { desktopBridge } from "../../api/settingsDesktop";
import { Dialog } from "../../components/Dialog";
import { Kbd } from "../../components/Kbd";
import { t } from "../../i18n/dictionary";
import { formatShortcut, matchesShortcut, shortcutsHelpEvent, shouldIgnoreShortcut } from "../../lib/shortcuts";
import { useCurrentSpace } from "../spaces/SpaceContext";
import type { ShortcutDefinition } from "./catalog";
import { generalShortcuts, shortcutGroups } from "./catalog";

/** Key names that keyboards print differently per locale, for `formatShortcut`. */
function keyLabels(): Record<string, string> {
  return {
    Backspace: t("shortcuts.key.backspace"),
    Click: t("shortcuts.key.click"),
    Delete: t("shortcuts.key.delete"),
    End: t("shortcuts.key.end"),
    Enter: t("shortcuts.key.enter"),
    Home: t("shortcuts.key.home"),
    Space: t("shortcuts.key.space"),
  };
}

/** Switching needs shared spaces and the desktop app: a browser keeps those keys for its tabs. */
function shownShortcuts(shortcuts: Record<string, ShortcutDefinition>, canSwitchSpace: boolean) {
  return Object.entries(shortcuts).filter(([, shortcut]) => canSwitchSpace || shortcut !== generalShortcuts.spaces);
}

export type KeyboardShortcutsDialogProps = {
  onOpenChange: (open: boolean) => void;
  open: boolean;
};

/** Every shortcut in the catalog, grouped; two columns on wide screens. */
export function KeyboardShortcutsDialog({ onOpenChange, open }: KeyboardShortcutsDialogProps) {
  const labels = keyLabels();
  const canSwitchSpace = useCurrentSpace().enabled && desktopBridge() !== null;

  return (
    <Dialog
      description={t("shortcuts.description")}
      onOpenChange={onOpenChange}
      open={open}
      size="xl"
      title={t("shortcuts.title")}
    >
      <div className="gap-8 md:columns-2">
        {shortcutGroups.map((group) => (
          <section aria-labelledby={`shortcuts-group-${group.id}`} className="mb-6 break-inside-avoid" key={group.id}>
            <h3
              className="mb-2 text-xs font-semibold uppercase tracking-wide text-ink-subtle"
              id={`shortcuts-group-${group.id}`}
            >
              {t(group.title)}
            </h3>
            <dl className="divide-y divide-line">
              {shownShortcuts(group.shortcuts, canSwitchSpace).map(([id, shortcut]) => (
                <div className="flex items-center justify-between gap-4 py-1.5" key={id}>
                  <dt className="min-w-0 text-sm text-ink">{t(shortcut.label)}</dt>
                  <dd className="flex shrink-0 flex-wrap items-center justify-end gap-1 text-xs text-ink-subtle">
                    {shortcut.keys.map((key, index) => (
                      <span className="inline-flex items-center gap-1" key={key}>
                        {index > 0 ? <span>{t("shortcuts.or")}</span> : null}
                        <Kbd>{formatShortcut(key, labels)}</Kbd>
                      </span>
                    ))}
                  </dd>
                </div>
              ))}
            </dl>
          </section>
        ))}
      </div>
    </Dialog>
  );
}

/** Open state for the help dialog: `?` or `Mod+/` toggles it, `openShortcutsHelp()` opens it. */
export function useShortcutsHelp(): [boolean, (open: boolean) => void] {
  const [open, setOpen] = useState(false);

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (shouldIgnoreShortcut(event)) {
        return;
      }
      if (generalShortcuts.help.keys.some((key) => matchesShortcut(event, key))) {
        event.preventDefault();
        setOpen((current) => !current);
      }
    }
    function onOpen() {
      setOpen(true);
    }

    document.addEventListener("keydown", onKeyDown);
    window.addEventListener(shortcutsHelpEvent, onOpen);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      window.removeEventListener(shortcutsHelpEvent, onOpen);
    };
  }, []);

  return [open, setOpen];
}

/** Mounted once in `AppShell`. */
export function KeyboardShortcutsHelp() {
  const [open, setOpen] = useShortcutsHelp();
  return <KeyboardShortcutsDialog onOpenChange={setOpen} open={open} />;
}

import { describe, expect, it } from "vitest";
import type { BackupSuggestion } from "../../api/backup";
import { initialBackupChoices, withBackupPath } from "../../features/onboarding/useBackupChoices";

function suggestion(overrides: Partial<BackupSuggestion>): BackupSuggestion {
  return { kind: "documents", label: "Documents", path: "/home/ana/Documents", ...overrides };
}

describe("backup choices", () => {
  it("lists existing sources first, then new suggestions with recommended ones preselected", () => {
    const choices = initialBackupChoices(
      [{ label: "Fotos", path: "/home/ana/Pictures" }],
      [
        suggestion({ kind: "downloads", path: "/home/ana/Downloads" }),
        suggestion({ kind: "pictures", path: "/home/ana/Pictures", recommended: true }),
        suggestion({ path: "/home/ana/Documents", recommended: true }),
      ],
    );

    expect(choices.map((choice) => [choice.path, choice.added, choice.selected])).toEqual([
      ["/home/ana/Pictures", true, true],
      ["/home/ana/Documents", false, true],
      ["/home/ana/Downloads", false, false],
    ]);
    expect(choices[1]).toMatchObject({ kind: "documents", recommended: true });
  });

  it("adds a typed folder once, named after its last segment", () => {
    const added = withBackupPath([], "  /media/disco/Proyectos/ ");
    expect(added).toEqual([
      {
        added: false,
        error: null,
        kind: null,
        label: "Proyectos",
        path: "/media/disco/Proyectos/",
        recommended: false,
        selected: true,
      },
    ]);
    expect(withBackupPath(added, "   ")).toBe(added);
  });

  it("selects a folder that is already listed instead of duplicating it", () => {
    const [downloads] = initialBackupChoices([], [suggestion({ kind: "downloads", path: "/home/ana/Downloads" })]);
    const next = withBackupPath([downloads], "/home/ana/Downloads");

    expect(next).toHaveLength(1);
    expect(next[0].selected).toBe(true);
  });
});

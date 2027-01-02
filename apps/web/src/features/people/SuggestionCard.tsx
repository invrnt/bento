import type { MouseEvent } from "react";
import { useEffect, useId, useRef, useState } from "react";

import type { Suggestion } from "../../api/people";
import { Button } from "../../components/Button";
import { Card } from "../../components/Card";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { rescueFocus } from "../../lib/focus";
import { formatMessage, formatPlural } from "../../lib/format";
import { cropSource, FaceCrop } from "./FaceCrop";
import { PersonCrop } from "./PersonActions";
import type { SuggestionsState } from "./useSuggestions";

/** The largest a sample gets, in CSS pixels (11rem in `sampleColumns`). */
const SAMPLE_SIZE = 176;

/** By number of samples: one row, or two by two in a narrow window. */
const sampleColumns = [
  "",
  "grid-cols-[minmax(0,11rem)]",
  "grid-cols-[repeat(2,minmax(0,11rem))]",
  "grid-cols-[repeat(3,minmax(0,11rem))]",
  "grid-cols-[repeat(2,minmax(0,11rem))] sm:grid-cols-[repeat(4,minmax(0,11rem))]",
];

/** "¿Es Luna?": crops of an unnamed group and one button per answer. Nothing when there is nothing to ask. */
export function SuggestionCard({ suggestions }: { suggestions: SuggestionsState }) {
  const { answer, current, moves, next, position, skip, total } = suggestions;
  const headingId = useId();
  const headingRef = useRef<HTMLHeadingElement | null>(null);
  const [announcement, setAnnouncement] = useState("");
  const key = current ? questionKey(current) : null;
  const shown = useRef({ key, moves });
  const question = current ? questionText(current) : "";
  const place = total > 1 ? formatMessage("people.ask.placeLong", { position, total }) : "";

  // After an answer the focus goes to the next question, not to its buttons: a second Enter must not answer it.
  useEffect(() => {
    const before = shown.current;
    shown.current = { key, moves };
    const moved = before.moves !== moves;
    if (moved) {
      if (headingRef.current) headingRef.current.focus();
      else rescueFocus();
    }
    if (before.key === key || (before.key === null && !moved)) return;
    if (!key) setAnnouncement(t("people.ask.done"));
    // The focus already reads the question; only its place is missing.
    else setAnnouncement(moved && place ? place : `${place} ${question}`.trim());
  }, [key, moves, place, question]);

  useEffect(() => {
    for (const sample of next?.samples ?? []) {
      new Image().src = cropSource(sample.asset_id, sample.box, SAMPLE_SIZE, next?.kind ?? "person");
    }
  }, [next]);

  /** The second click of a double click lands on the next question, which nobody has read yet. */
  function once(action: () => void) {
    return (event: MouseEvent) => {
      if (event.detail < 2) action();
    };
  }

  const samples = current?.samples.slice(0, 4) ?? [];
  const only = current?.candidates.length === 1 ? current.candidates[0] : null;

  return (
    <>
      <p aria-live="polite" className="sr-only" data-testid="suggestion-announcer">
        {announcement}
      </p>
      {current ? (
        <Card aria-labelledby={headingId} as="section" className="@container" padding="none">
          <div className="grid gap-x-8 gap-y-5 p-4 sm:p-5 @4xl:grid-cols-[fit-content(48rem)_minmax(19rem,1fr)] @4xl:items-center">
            <div
              className={cx(
                "grid animate-fade-in gap-2.5 motion-reduce:animate-none sm:gap-3",
                sampleColumns[samples.length],
              )}
              key={key}
            >
              {samples.map((sample) => (
                <FaceCrop
                  assetId={sample.asset_id}
                  box={sample.box}
                  fluid
                  key={`${sample.asset_id}:${sample.idx}`}
                  kind={current.kind}
                  size={SAMPLE_SIZE}
                />
              ))}
            </div>
            <div className="grid min-w-0 content-center gap-4">
              <div className="flex min-w-0 items-center gap-3">
                {only ? <PersonCrop key={only.id} person={only} size={56} /> : null}
                <div className="min-w-0 flex-1">
                  <h2
                    className="focus-ring w-fit max-w-full break-words rounded-xs text-xl font-semibold tracking-tight text-ink"
                    id={headingId}
                    ref={headingRef}
                    tabIndex={-1}
                  >
                    {question}
                  </h2>
                  <p className="text-sm tabular-nums text-ink-muted">
                    {formatPlural(current.photo_count, {
                      one: "people.ask.photos.one",
                      other: "people.ask.photos.other",
                    })}
                  </p>
                </div>
                {total > 1 ? (
                  <span className="shrink-0 self-start text-xs tabular-nums text-ink-subtle">
                    {formatMessage("people.ask.place", { position, total })}
                  </span>
                ) : null}
              </div>
              {only ? null : (
                <div className="grid max-w-sm grid-cols-2 gap-2.5">
                  {current.candidates.map((candidate) => (
                    <button
                      aria-label={formatMessage("people.ask.is", { name: candidate.name ?? "" })}
                      className="focus-ring grid min-w-0 justify-items-center gap-2 rounded-lg border border-line bg-raised p-3 text-base font-semibold text-ink shadow-xs transition-[background-color,border-color] duration-150 hover:border-line-strong hover:bg-subtle active:bg-sunken"
                      key={candidate.id}
                      onClick={once(() => answer(candidate))}
                      type="button"
                    >
                      <PersonCrop person={candidate} size={72} />
                      <span className="w-full truncate">{candidate.name}</span>
                    </button>
                  ))}
                </div>
              )}
              <div className="flex flex-wrap items-center gap-2">
                {only ? (
                  <Button onClick={once(() => answer(only))} variant="primary">
                    {formatMessage("people.ask.yes", { name: only.name ?? "" })}
                  </Button>
                ) : null}
                <Button onClick={once(() => answer(null))}>{t(only ? "people.ask.no" : "people.ask.none")}</Button>
                <Button onClick={once(skip)} variant="ghost">
                  {t("people.ask.later")}
                </Button>
              </div>
            </div>
          </div>
        </Card>
      ) : null}
    </>
  );
}

function questionKey(question: Suggestion): string {
  return [question.id, ...question.candidates.map((person) => person.id)].join("|");
}

function questionText(question: Suggestion): string {
  return question.candidates.length === 1
    ? formatMessage("people.ask.one", { name: question.candidates[0].name ?? "" })
    : t("people.ask.who");
}

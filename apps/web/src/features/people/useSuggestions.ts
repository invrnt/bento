import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { PeopleApi, Person, Suggestion } from "../../api/people";
import { dismissToast, showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import type { ChangeStream } from "../../lib/changeStream";
import { changeStream } from "../../lib/changeStream";
import { formatMessage, formatPlural } from "../../lib/format";

/** A question this visit is done with. `people` are the ones already asked about; null settles the whole group. */
type Mark = { faces: ReadonlySet<string>; people: ReadonlySet<string> | null };

type Questions = { items: Suggestion[]; marks: readonly Mark[] };

export type SuggestionsState = {
  /** `null`: none of the candidates. */
  answer: (person: Person | null) => void;
  current: Suggestion | null;
  /** Grows with every answer, skip and undo: the focus belongs on the question that is on screen now. */
  moves: number;
  next: Suggestion | null;
  position: number;
  skip: () => void;
  total: number;
};

function shares(question: Suggestion, faces: ReadonlySet<string>): boolean {
  return question.faces.some((face) => faces.has(face));
}

/** What is still worth asking: a group is known by its faces, since its id changes when it grows or splits. */
export function openQuestions({ items, marks }: Questions): Suggestion[] {
  return items.flatMap((item) => {
    const settled = marks.filter((mark) => shares(item, mark.faces));
    if (settled.length === 0) return [item];
    if (settled.some((mark) => mark.people === null)) return [];
    const candidates = item.candidates.filter((person) => !settled.some((mark) => mark.people?.has(person.id)));
    return candidates.length > 0 ? [{ ...item, candidates }] : [];
  });
}

/** `items` with the question on screen first, so a new list never changes it under the person's hands. */
function keepCurrent(state: Questions, items: Suggestion[]): Questions {
  const current = openQuestions(state)[0];
  const faces = new Set(current?.faces);
  const first = items.find((item) => shares(item, faces));
  return { ...state, items: first ? [first, ...items.filter((item) => item !== first)] : items };
}

function bringBack(question: Suggestion, mark: Mark) {
  return (state: Questions): Questions => ({
    items: [question, ...state.items.filter((item) => !shares(item, mark.faces))],
    marks: state.marks.filter((item) => item !== mark),
  });
}

/**
 * The questions about unnamed groups, one at a time. Answers move on at once and are saved one after the other in the
 * background; the list is read again when they are done and whenever the library changes.
 */
export function useSuggestions(
  api: Pick<PeopleApi, "answerSuggestion" | "suggestions" | "undoSuggestion">,
  onChanged?: () => void,
  stream: ChangeStream | null = changeStream,
): SuggestionsState {
  const [state, setState] = useState<Questions>({ items: [], marks: [] });
  const [moves, setMoves] = useState(0);
  const turn = useRef(0);
  const pending = useRef(0);
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const mounted = useRef(false);
  const onChangedRef = useRef(onChanged);
  onChangedRef.current = onChanged;

  const read = useCallback(async () => {
    // A list read while an answer is on its way would be out of date: it is read once everything is saved.
    if (!mounted.current || pending.current > 0) return;
    turn.current += 1;
    const mine = turn.current;
    try {
      const items = await api.suggestions();
      if (mine === turn.current) setState((current) => keepCurrent(current, items));
    } catch {
      // Questions are a bonus: without them the page is complete.
    }
  }, [api]);

  useEffect(() => {
    mounted.current = true;
    void read();
    const stop = stream?.subscribe(["library"], () => void read());
    return () => {
      mounted.current = false;
      turn.current += 1;
      stop?.();
    };
  }, [read, stream]);

  /** Runs after the earlier answers; resolves to whether it worked. */
  function save(work: () => Promise<void>): Promise<boolean> {
    pending.current += 1;
    turn.current += 1;
    const saved = queue.current.then(work).then(
      () => true,
      () => false,
    );
    queue.current = saved.then(() => {
      pending.current -= 1;
      void read();
    });
    return saved;
  }

  function settle(mark: Mark) {
    setState((current) => ({ ...current, marks: [...current.marks, mark] }));
  }

  const open = useMemo(() => openQuestions(state), [state]);
  const current = open[0] ?? null;

  function skip() {
    if (!current) return;
    settle({ faces: new Set(current.faces), people: null });
    setMoves((count) => count + 1);
  }

  function answer(person: Person | null) {
    if (!current) return;
    const question = current;
    const people = person ? [person.id] : question.candidates.map((candidate) => candidate.id);
    const mark: Mark = { faces: new Set(question.faces), people: person ? null : new Set(people) };
    settle(mark);
    setMoves((count) => count + 1);
    const saved = save(() =>
      api.answerSuggestion({ different: person ? [] : people, faces: question.faces, same: person?.id ?? null }),
    );
    const toast = showToast({
      action: { label: t("people.undo"), onAction: () => undo(question, mark, people, saved), undo: true },
      message: answerMessage(question, person),
      tone: "success",
    });
    void saved.then((ok) => {
      if (ok) {
        onChangedRef.current?.();
        return;
      }
      dismissToast(toast);
      setState(bringBack(question, mark));
      showToast({ message: t("people.ask.error"), tone: "danger" });
    });
  }

  async function undo(question: Suggestion, mark: Mark, people: string[], saved: Promise<boolean>) {
    setState(bringBack(question, mark));
    setMoves((count) => count + 1);
    const undone = await save(async () => {
      // An answer that never got there has nothing to undo, and has already said so.
      if (await saved) await api.undoSuggestion({ faces: question.faces, people });
    });
    if (undone) {
      onChangedRef.current?.();
      return;
    }
    settle(mark);
    showToast({ message: t("people.ask.undoError"), tone: "danger" });
  }

  return {
    answer,
    current,
    moves,
    next: open[1] ?? null,
    position: state.marks.length + 1,
    skip,
    total: state.marks.length + open.length,
  };
}

function answerMessage(question: Suggestion, person: Person | null): string {
  if (person) {
    return formatPlural(
      question.photo_count,
      { one: "people.ask.toast.same.one", other: "people.ask.toast.same.other" },
      { name: person.name ?? "" },
    );
  }
  return question.candidates.length === 1
    ? formatMessage("people.ask.toast.different", { name: question.candidates[0].name ?? "" })
    : t("people.ask.toast.none");
}

export function StepList({ steps }: { steps: string[] }) {
  return (
    <ol className="grid gap-3.5">
      {steps.map((text, index) => (
        <li className="flex gap-3 text-base text-ink" key={text}>
          <span
            aria-hidden="true"
            className="grid size-6 shrink-0 place-items-center rounded-full bg-accent-soft text-xs font-semibold text-accent-ink"
          >
            {index + 1}
          </span>
          <span className="pt-0.5">{text}</span>
        </li>
      ))}
    </ol>
  );
}

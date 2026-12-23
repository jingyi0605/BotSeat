import { ChevronDown } from "lucide-react";
import { useState, type ReactNode } from "react";

/** Titled block used by the plugin / online app detail pages (OutcomeGo-style). */
export function DetailSection({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="bs-detail-section">
      <h4 className="bs-detail-section-title">{title}</h4>
      {children}
    </section>
  );
}

/** Rounded card whose summary row expands to reveal `children`. */
export function DetailAccordion({
  summary,
  children,
  defaultOpen = false,
  testId,
}: {
  summary: ReactNode;
  children: ReactNode;
  defaultOpen?: boolean;
  testId?: string;
}) {
  const [open, setOpen] = useState(defaultOpen);
  return (
    <div className="bs-detail-card" data-open={open} data-testid={testId}>
      <button
        type="button"
        className="bs-detail-accordion-trigger"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <span className="min-w-0 flex-1 truncate text-left">{summary}</span>
        <ChevronDown className="bs-detail-accordion-chevron" strokeWidth={1.75} aria-hidden="true" />
      </button>
      <div className="bs-detail-accordion-body" data-open={open} aria-hidden={!open}>
        <div className="bs-detail-accordion-inner" inert={!open}>
          {children}
        </div>
      </div>
    </div>
  );
}

/** Lightweight native disclosure for numbered guide steps. */
export function DetailSteps({
  summary,
  steps,
  intro,
  defaultOpen = false,
  footer,
  testId,
}: {
  summary: string;
  steps: ReactNode[];
  intro?: ReactNode;
  defaultOpen?: boolean;
  footer?: ReactNode;
  testId?: string;
}) {
  return (
    <details className="bs-detail-steps" open={defaultOpen} data-testid={testId}>
      <summary>{summary}</summary>
      <div className="bs-detail-steps-body">
        {intro && <p>{intro}</p>}
        <ol>
          {steps.map((step, i) => (
            <li key={i}>{step}</li>
          ))}
        </ol>
        {footer}
      </div>
    </details>
  );
}

export interface DetailInfoRow {
  label: string;
  value: ReactNode;
  mono?: boolean;
}

/** Two-column "label … value" card for the 信息 section. */
export function DetailInfoCard({ rows, testId }: { rows: DetailInfoRow[]; testId?: string }) {
  return (
    <dl className="bs-detail-card bs-detail-info" data-testid={testId}>
      {rows.map((row) => (
        <div key={row.label} className="bs-detail-info-row">
          <dt>{row.label}</dt>
          <dd data-mono={row.mono ? "true" : undefined}>{row.value}</dd>
        </div>
      ))}
    </dl>
  );
}

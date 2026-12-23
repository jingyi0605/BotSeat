import * as React from "react";
import { translateRich, type RichMessageKey } from "../../i18n/rich";
import type { Locale } from "../../lib/theme";
import "./rich-content.css";

export type RichSkeletonKind = "chart" | "datatable" | "html-preview";

const LABEL_BY_KIND: Record<RichSkeletonKind, RichMessageKey> = {
  chart: "richSkeletonChart",
  datatable: "richSkeletonTable",
  "html-preview": "richSkeletonHtml",
};

export interface RichBlockSkeletonProps {
  kind: RichSkeletonKind;
  locale: Locale;
}

export const RichBlockSkeleton: React.FC<RichBlockSkeletonProps> = ({ kind, locale }) => (
  <div
    className="bs-rich-skeleton"
    role="status"
    aria-live="polite"
    data-testid="rich-block-skeleton"
    data-block-kind={kind}
  >
    <span className="bs-rich-skeleton-label">{translateRich(locale, LABEL_BY_KIND[kind])}</span>
    <span className="bs-rich-skeleton-bar" aria-hidden="true" />
    <span className="bs-rich-skeleton-bar short" aria-hidden="true" />
  </div>
);

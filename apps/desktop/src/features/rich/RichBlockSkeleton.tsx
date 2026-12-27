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
  title?: string;
}

export const RichBlockSkeleton: React.FC<RichBlockSkeletonProps> = ({ kind, locale, title }) => {
  const label = translateRich(locale, LABEL_BY_KIND[kind]);
  const cleanTitle = title?.replace(/\s+/g, " ").trim() ?? "";

  if (kind === "html-preview") {
    return (
      <div
        className="bs-rich-card bs-rich-skeleton bs-rich-skeleton-html"
        role="status"
        aria-live="polite"
        aria-busy="true"
        data-testid="rich-block-skeleton"
        data-block-kind={kind}
      >
        <div className="bs-rich-skeleton-toolbar">
          <div className="bs-rich-skeleton-status">
            <span className="bs-rich-skeleton-spinner" aria-hidden="true" />
            {cleanTitle ? (
              <>
                <span className="bs-rich-skeleton-title" title={cleanTitle}>
                  {cleanTitle}
                </span>
                <span className="bs-rich-skeleton-label muted">{label}</span>
              </>
            ) : (
              <span className="bs-rich-skeleton-label">{label}</span>
            )}
          </div>
          <div className="bs-rich-skeleton-actions" aria-hidden="true">
            <span className="bs-rich-skeleton-dot" />
            <span className="bs-rich-skeleton-dot" />
            <span className="bs-rich-skeleton-dot" />
          </div>
        </div>
        <div className="bs-rich-skeleton-stage" aria-hidden="true">
          <div className="bs-rich-skeleton-stage-head">
            <span className="bs-rich-skeleton-bar title" />
            <span className="bs-rich-skeleton-bar short" />
          </div>
          <div className="bs-rich-skeleton-canvas" />
        </div>
      </div>
    );
  }

  return (
    <div
      className="bs-rich-skeleton"
      role="status"
      aria-live="polite"
      aria-busy="true"
      data-testid="rich-block-skeleton"
      data-block-kind={kind}
    >
      <div className="bs-rich-skeleton-status">
        <span className="bs-rich-skeleton-spinner" aria-hidden="true" />
        <span className="bs-rich-skeleton-label">{label}</span>
      </div>
      <span className="bs-rich-skeleton-bar" aria-hidden="true" />
      <span className="bs-rich-skeleton-bar short" aria-hidden="true" />
    </div>
  );
};

import { createContext, useContext } from "react";
import { RichMarkdown, type RichMarkdownProps } from "../preview/RichMarkdown";

export type GoalPreview = Pick<RichMarkdownProps, "appearance" | "bridge" | "onPreviewAttachment">;

export const GoalRichContext = createContext<Pick<RichMarkdownProps, "locale" | "api"> & GoalPreview>({
  locale: "en-US",
  appearance: "system",
});

/** Use the same renderer and attachment handling as chat, including in nested dialogs. */
export function GoalRichText({
  content,
  className,
  richBlocks = true,
}: Pick<RichMarkdownProps, "content" | "className" | "richBlocks">) {
  const settings = useContext(GoalRichContext);
  return <RichMarkdown {...settings} content={content} className={className} richBlocks={richBlocks} />;
}

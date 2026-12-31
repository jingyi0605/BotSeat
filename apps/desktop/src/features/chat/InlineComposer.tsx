import { Schema, type Node as DocNode } from "@tiptap/pm/model";
import { EditorState, TextSelection } from "@tiptap/pm/state";
import { EditorView } from "@tiptap/pm/view";
import { history, redo, undo } from "@tiptap/pm/history";
import { keymap } from "@tiptap/pm/keymap";
import {
  useImperativeHandle, useLayoutEffect, useRef, useState,
  type ClipboardEvent, type FocusEvent, type KeyboardEvent, type ReactPortal, type Ref,
} from "react";
import { createPortal } from "react-dom";
import type { DraftColleague } from "../../lib/chat-drafts";
import type { Locale } from "../../lib/theme";
import { InlineReference, referenceSpans, type Tag, type TaskIndex } from "./DelegationReferences";

export type ComposerInput = Pick<HTMLTextAreaElement,
  "focus" | "selectionStart" | "selectionEnd" | "setSelectionRange" | "contains">;

// ProseMirror counts each tag as one position. All existing draft, send and
// mention APIs use offsets in the original plain text.
const schema = new Schema({
  nodes: {
    doc: { content: "inline*", whitespace: "pre" },
    text: { group: "inline" },
    tag: {
      group: "inline", inline: true, atom: true, selectable: false,
      attrs: { tag: {} },
      leafText: (node) => node.attrs.tag.raw,
      toDOM: (node) => ["span", node.attrs.tag.raw],
    },
  },
});

function plain(doc: DocNode, to = doc.content.size): string {
  return doc.textBetween(0, to);
}

function position(doc: DocNode, offset: number) {
  let result = doc.content.size;
  doc.forEach((node, pos) => {
    if (result !== doc.content.size) return;
    const length = node.text?.length ?? node.attrs.tag.raw.length;
    if (offset <= length) result = pos + (node.isText ? offset : Number(offset > 0));
    offset -= length;
  });
  return result;
}

function makeDoc(value: string, colleague?: DraftColleague) {
  const nodes: DocNode[] = [];
  let at = 0;
  for (const { start, tag } of referenceSpans(value, colleague)) {
    if (start < at) continue;
    if (start > at) nodes.push(schema.text(value.slice(at, start)));
    // Include the generated separator so one Backspace removes the entire chip.
    const end = start + tag.raw.length;
    const raw = value[end] === " " ? tag.raw + " " : tag.raw;
    nodes.push(schema.node("tag", { tag: { ...tag, raw } }));
    at = start + raw.length;
  }
  if (at < value.length) nodes.push(schema.text(value.slice(at)));
  return schema.node("doc", null, nodes);
}

function deleteAdjacent(view: EditorView, backwards: boolean) {
  const { selection, tr } = view.state;
  if (!selection.empty) return false;
  const pos = selection.from - Number(backwards);
  if (pos < 0 || view.state.doc.nodeAt(pos)?.type !== schema.nodes.tag) return false;
  view.dispatch(tr.delete(pos, pos + 1));
  return true;
}

function initialState(doc: DocNode) {
  return EditorState.create({
    doc,
    selection: TextSelection.create(doc, doc.content.size),
    plugins: [history(), keymap({
      "Mod-z": undo, "Shift-Mod-z": redo, "Mod-y": redo,
      "Mod-a": (state, dispatch) => {
        dispatch?.(state.tr.setSelection(TextSelection.create(state.doc, 0, state.doc.content.size)));
        return true;
      },
    })],
  });
}

interface Props {
  ref: Ref<ComposerInput>;
  target: string;
  value: string;
  colleague?: DraftColleague;
  tasks?: TaskIndex;
  locale: Locale;
  placeholder: string;
  controls?: string;
  activeOption?: string;
  onChange: (text: string, caret: number, colleague?: DraftColleague) => void;
  onCaret: (text: string, caret: number) => void;
  onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => void;
  onPaste: (event: ClipboardEvent<HTMLDivElement>) => void;
  onBlur: (event: FocusEvent<HTMLElement>) => void;
}

interface MountedTag {
  dom: HTMLSpanElement;
  tag: Tag;
  remove: () => void;
}

export function InlineComposer(props: Props) {
  const { target, value, colleague, tasks, locale } = props;
  const mount = useRef<HTMLDivElement>(null);
  const editor = useRef<EditorView | null>(null);
  const latest = useRef(props);
  latest.current = props;
  const [tags, setTags] = useState<MountedTag[]>([]);
  useImperativeHandle(props.ref, () => ({
    focus: () => editor.current?.focus(),
    contains: (el) => mount.current?.contains(el) ?? false,
    get selectionStart() {
      const state = editor.current?.state;
      return state ? plain(state.doc, state.selection.from).length : 0;
    },
    get selectionEnd() {
      const state = editor.current?.state;
      return state ? plain(state.doc, state.selection.to).length : 0;
    },
    setSelectionRange(start, end) {
      const view = editor.current;
      if (!view) return;
      const { doc, tr } = view.state;
      view.dispatch(tr.setSelection(TextSelection.create(doc, position(doc, start ?? 0), position(doc, end ?? 0))));
    },
  }), []);

  useLayoutEffect(() => {
    const mounted = new Set<MountedTag>();
    let disposed = false;
    const view = new EditorView({ mount: mount.current! }, {
      state: initialState(makeDoc(latest.current.value, latest.current.colleague)),
      nodeViews: {
        tag(node, owner, getPos) {
          const dom = document.createElement("span");
          dom.className = "bs-inline-tag";
          dom.contentEditable = "false";
          const entry: MountedTag = {
            dom, tag: node.attrs.tag,
            remove() {
              if (disposed) return;
              const pos = getPos();
              if (pos == null) return;
              const tr = owner.state.tr.delete(pos, pos + 1);
              owner.dispatch(tr.setSelection(TextSelection.create(tr.doc, pos)));
              owner.focus();
            },
          };
          mounted.add(entry);
          setTags([...mounted]);
          return {
            dom, stopEvent: () => true, ignoreMutation: () => true,
            destroy() {
              mounted.delete(entry);
              if (!disposed) setTags([...mounted]);
            },
          };
        },
      },
      handleKeyDown(owner, event) {
        if (event.isComposing || event.keyCode === 229) return false;
        if (event.key === "Enter" && (event.shiftKey || event.altKey)) {
          owner.dispatch(owner.state.tr.insertText("\n").scrollIntoView());
          return true;
        }
        if (event.key === "Backspace" || event.key === "Delete") {
          return deleteAdjacent(owner, event.key === "Backspace");
        }
        return false;
      },
      dispatchTransaction(this: EditorView, tr) {
        const next = this.state.apply(tr);
        this.updateState(next);
        if (!tr.docChanged) return;
        let person: DraftColleague | undefined;
        next.doc.forEach((node) => {
          if (node.attrs.tag?.person) person = node.attrs.tag.person;
        });
        latest.current.onChange(plain(next.doc), plain(next.doc, next.selection.head).length, person);
      },
    });
    editor.current = view;
    if (!mounted.size) setTags([]);
    return () => {
      disposed = true;
      editor.current = null;
      view.destroy();
    };
  }, [target]);

  useLayoutEffect(() => {
    const view = editor.current;
    if (!view) return;
    const doc = makeDoc(value, colleague);
    if (view.state.doc.eq(doc)) return;
    // No undo history may carry a sent message or another conversation into this draft.
    if (!value) view.updateState(initialState(doc));
    else {
      const tr = view.state.tr.replaceWith(0, view.state.doc.content.size, doc.content);
      view.updateState(view.state.apply(tr.setSelection(TextSelection.create(tr.doc, doc.content.size))));
    }
  }, [value, colleague]);

  const portals: ReactPortal[] = tags.map(({ tag, dom, remove }) =>
    createPortal(<InlineReference tag={tag} locale={locale} tasks={tasks} remove={remove} />, dom),
  );

  return (
    <div
      className="min-w-0 flex-1"
      onKeyDownCapture={(event) => {
        if (!(event.target as HTMLElement).closest("button")) props.onKeyDown(event);
      }}
      onBlur={props.onBlur}
      onPasteCapture={(event) => {
        props.onPaste(event);
        if (event.defaultPrevented) return;
        event.preventDefault();
        const text = event.clipboardData.getData("text/plain").replace(/\r\n?/g, "\n");
        const view = editor.current;
        if (text && view) view.dispatch(view.state.tr.insertText(text));
      }}
      onClick={(event) => {
        if ((event.target as HTMLElement).closest(".bs-inline-tag")) return;
        const state = editor.current?.state;
        if (state) props.onCaret(plain(state.doc), plain(state.doc, state.selection.head).length);
      }}
    >
      <div
        ref={mount}
        role="textbox"
        aria-multiline="true"
        aria-label={props.placeholder}
        aria-controls={props.controls}
        aria-activedescendant={props.activeOption}
        data-placeholder={props.placeholder}
        className="bs-composer-textarea bs-inline-composer text-body text-[var(--text-primary)] outline-none"
      />
      {portals}
    </div>
  );
}

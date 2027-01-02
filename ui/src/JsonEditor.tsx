import { closeBrackets, closeBracketsKeymap } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap } from "@codemirror/commands";
import { json, jsonParseLinter } from "@codemirror/lang-json";
import {
  bracketMatching,
  HighlightStyle,
  indentOnInput,
  syntaxHighlighting,
} from "@codemirror/language";
import { linter, type Diagnostic } from "@codemirror/lint";
import { EditorState } from "@codemirror/state";
import { EditorView, keymap } from "@codemirror/view";
import { tags } from "@lezer/highlight";
import { useEffect, useRef } from "react";

const COLORS = HighlightStyle.define([
  { tag: tags.propertyName, color: "var(--accent)" },
  { tag: tags.string, color: "var(--code-text)" },
  { tag: [tags.number, tags.bool, tags.null], color: "var(--code-value)" },
]);

const THEME = EditorView.theme({
  "&": { maxHeight: "60vh" },
  "&.cm-focused": { outline: "2px solid var(--accent)", outlineOffset: "1px", borderRadius: "6px" },
  ".cm-scroller": { font: "0.9rem/1.5 ui-monospace, monospace" },
  ".cm-content": { caretColor: "currentColor", padding: "0.5rem 0", minHeight: "4.5rem" },
  ".cm-tooltip": { background: "Canvas", color: "CanvasText", border: "1px solid var(--line)" },
});

const parse = jsonParseLinter();

/** Mark what is wrong, but not that nothing is there yet. */
const check = (view: EditorView): Diagnostic[] =>
  view.state.doc.toString().trim() === "" ? [] : parse(view);

interface Props {
  label: string;
  /** What it starts with. To show another text, give the editor another key. */
  text: string;
  onChange: (text: string) => void;
}

/** An editor for JSON. */
export default function JsonEditor({ label, text, onChange }: Props) {
  const host = useRef<HTMLDivElement>(null);
  const start = useRef(text);
  const report = useRef(onChange);
  report.current = onChange;

  useEffect(() => {
    const element = host.current!;
    // CodeMirror makes its own styles. The content security policy of the app allows that
    // only in a shadow root, where no <style> is needed for it.
    const root = element.shadowRoot ?? element.attachShadow({ mode: "open" });
    const view = new EditorView({
      root,
      parent: root,
      state: EditorState.create({
        doc: start.current,
        extensions: [
          history(),
          indentOnInput(),
          bracketMatching(),
          closeBrackets(),
          json(),
          linter(check),
          syntaxHighlighting(COLORS),
          THEME,
          EditorView.lineWrapping,
          EditorView.contentAttributes.of({ "aria-label": label }),
          // Tab is left out, since it leads to the next field.
          keymap.of([...closeBracketsKeymap, ...defaultKeymap, ...historyKeymap]),
          EditorView.updateListener.of((update) => {
            if (update.docChanged) report.current(update.state.doc.toString());
          }),
        ],
      }),
    });
    return () => view.destroy();
  }, [label]);

  return <div ref={host} className="json" />;
}

import { getSchema, mergeAttributes, type Editor, type JSONContent } from "@tiptap/core";
import { Image } from "@tiptap/extension-image";
import { TaskItem, TaskList } from "@tiptap/extension-list";
import { TableKit } from "@tiptap/extension-table";
import { MarkdownManager } from "@tiptap/markdown";
import { EditorContent, useEditor, useEditorState } from "@tiptap/react";
import { StarterKit } from "@tiptap/starter-kit";
import { useRef, useState } from "react";

import { Icon, type IconName } from "./Icon";
import { hasDefinitions, rawHtml } from "./markdown";

/** An image, or its name if the content security policy does not let the page load it. */
const Picture = Image.extend({
  parseHTML() {
    const named = (element: HTMLElement) => JSON.parse(element.dataset.image!);
    return [...(this.parent?.() ?? []), { tag: "span[data-image]", getAttrs: named }];
  },
  renderHTML({ node, HTMLAttributes }) {
    const { src, alt, title } = node.attrs;
    if (src?.startsWith("data:")) return ["img", mergeAttributes(HTMLAttributes)];
    const image = JSON.stringify({ src, alt, title });
    return ["span", { "data-image": image, title: src }, `Image: ${alt || src}`];
  },
});

const CONTENT = [
  // Markdown has no underlined text.
  StarterKit.configure({ underline: false, link: { openOnClick: false } }),
  TaskList,
  TaskItem.configure({ nested: true }),
  TableKit,
  Picture.configure({ inline: true, allowBase64: true }),
];

const manager = new MarkdownManager({ extensions: CONTENT });
const schema = getSchema(CONTENT);

/** Reading longer ones takes the editor seconds. */
const MOST = 60_000;

/** A text for the formatted editor. */
interface Readable {
  text: string;
  content: JSONContent;
  /** How the editor writes the text. */
  rewritten: string;
}

const EMPTY: JSONContent = { type: "paragraph" };

const write = (content: JSONContent) => manager.serialize(content).trim();

/** An image that is alone in its paragraph is read without the paragraph. */
function wrapImages(node: JSONContent): JSONContent {
  if (!node.content) return node;
  const inText = node.type === "paragraph" || node.type === "heading";
  const content = node.content.map((part) =>
    part.type === "image" && !inText ? { type: "paragraph", content: [part] } : wrapImages(part),
  );
  return { ...node, content };
}

/** What it means, whatever the spaces and the space between the items of a list. */
const meaning = (text: string) =>
  rawHtml(text)
    .replace(/<\/p>\s*<p>/g, "<br><br>")
    .replace(/<\/?p>/g, " ")
    .replace(/\s+/g, " ")
    .replace(/ ?(<[^>]*>) ?/g, "$1")
    .trim();

/** What the formatted editor makes of a text, or why it would lose something. */
export function read(text: string): Readable | string {
  if (text.length > MOST) return "It is too long for the formatted view.";
  const lost = "It has parts that the formatted view would lose, such as HTML or footnotes.";
  // Settings at the start, which look like a line and a heading.
  if (/^\uFEFF?---\r?\n[^]*?\n(---|\.\.\.)\s*(\n|$)/.test(text)) return lost;
  try {
    if (hasDefinitions(text)) return lost;
    const parsed = wrapImages(manager.parse(text));
    const content = parsed.content?.length ? parsed : { ...parsed, content: [EMPTY] };
    schema.nodeFromJSON(content).check();
    const rewritten = write(content);
    return meaning(text) === meaning(rewritten) ? { text, content, rewritten } : lost;
  } catch {
    return lost;
  }
}

interface Props {
  label: string;
  /** What it starts with. To show another text, give the editor another key. */
  text: string;
  onChange: (text: string) => void;
}

/** An editor for Markdown, as formatted text or as it is written. */
export default function MarkdownEditor({ label, text, onChange }: Props) {
  /** What the formatted editor starts with. Otherwise the text is shown as it is written,
   * with the reason, if there is one. */
  const [start, setStart] = useState(() => read(text));
  const formatted = typeof start !== "string";
  return (
    <div className="rich">
      {formatted ? (
        <Formatted label={label} start={start} onChange={onChange} />
      ) : (
        <textarea
          aria-label={label}
          className="written"
          value={text}
          onChange={(event) => {
            setStart("");
            onChange(event.target.value);
          }}
        />
      )}
      <p className="note">
        {!formatted && start && `${start} `}
        <button type="button" onClick={() => setStart(formatted ? "" : read(text))}>
          {formatted ? "Show as Markdown" : "Show formatted"}
        </button>
      </p>
    </div>
  );
}

interface FormattedProps {
  label: string;
  start: Readable;
  onChange: (text: string) => void;
}

function Formatted({ label, start, onChange }: FormattedProps) {
  const report = useRef(onChange);
  report.current = onChange;
  const editor = useEditor({
    extensions: CONTENT,
    content: start.content,
    // The content security policy blocks styles that are added to the page: see styles.css.
    injectCSS: false,
    editorProps: {
      attributes: { "aria-label": label, "aria-multiline": "true", role: "textbox" },
    },
    onUpdate: ({ editor }) => {
      const now = write(editor.getJSON());
      const end = start.text === "" || start.text.endsWith("\n") ? "\n" : "";
      // Exactly as it was if nothing is changed, or no longer.
      report.current(now === start.rewritten ? start.text : now && now + end);
    },
  });
  return (
    <>
      <Tools editor={editor} />
      <EditorContent editor={editor} className="markdown" />
    </>
  );
}

const HEADINGS = [1, 2, 3, 4, 5, 6] as const;

function Tools({ editor }: { editor: Editor }) {
  /** The address that is being entered for a link. */
  const [link, setLink] = useState<string>();
  const now = useEditorState({
    editor,
    selector: ({ editor }) => ({
      heading: HEADINGS.find((level) => editor.isActive("heading", { level })) ?? 0,
      bold: editor.isActive("bold"),
      italic: editor.isActive("italic"),
      strike: editor.isActive("strike"),
      bullets: editor.isActive("bulletList"),
      numbers: editor.isActive("orderedList"),
      tasks: editor.isActive("taskList"),
      quote: editor.isActive("blockquote"),
      code: editor.isActive("codeBlock"),
      link: editor.isActive("link"),
      canUndo: editor.can().undo(),
      canRedo: editor.can().redo(),
    }),
  });
  const chain = () => editor.chain().focus();

  const tool = (icon: IconName, label: string, run: () => void, on?: boolean, can = true) => (
    <button
      type="button"
      className="plain"
      aria-label={label}
      title={label}
      aria-pressed={on}
      disabled={!can}
      // The text keeps the focus, and with it a phone its keyboard.
      onMouseDown={(event) => event.preventDefault()}
      onClick={run}
    >
      <Icon name={icon} />
    </button>
  );

  function setAddress() {
    const given = link!.trim();
    setLink(undefined);
    if (!given) return void chain().extendMarkRange("link").unsetLink().run();
    const href = /^([a-z][a-z0-9+.-]*:|[#/.])/i.test(given) ? given : `https://${given}`;
    if (editor.state.selection.empty && !now.link) {
      const marks = [{ type: "link", attrs: { href } }];
      chain().insertContent({ type: "text", text: given, marks }).run();
    } else {
      chain().extendMarkRange("link").setLink({ href }).run();
    }
  }

  return (
    <div className="tools" role="toolbar" aria-label="Format">
      <select
        aria-label="Kind of paragraph"
        value={now.heading}
        onChange={(event) => {
          const level = HEADINGS.find((level) => level === Number(event.target.value));
          if (level) chain().setHeading({ level }).run();
          else chain().setParagraph().run();
        }}
      >
        <option value={0}>Text</option>
        {HEADINGS.map((level) => (
          <option key={level} value={level}>
            Heading {level}
          </option>
        ))}
      </select>
      {tool("bold", "Bold", () => chain().toggleBold().run(), now.bold)}
      {tool("italic", "Italic", () => chain().toggleItalic().run(), now.italic)}
      {tool("strike", "Strike through", () => chain().toggleStrike().run(), now.strike)}
      {tool("link", "Link", openLinkEntry, now.link)}
      {tool("bullets", "List", () => chain().toggleBulletList().run(), now.bullets)}
      {tool("numbers", "Numbered list", () => chain().toggleOrderedList().run(), now.numbers)}
      {tool("tasks", "List of tasks", () => chain().toggleTaskList().run(), now.tasks)}
      {tool("quote", "Quote", () => chain().toggleBlockquote().run(), now.quote)}
      {tool("code", "Code", () => chain().toggleCodeBlock().run(), now.code)}
      {tool("undo", "Undo", () => chain().undo().run(), undefined, now.canUndo)}
      {tool("redo", "Redo", () => chain().redo().run(), undefined, now.canRedo)}
      {link !== undefined && (
        <div className="address">
          <input
            autoFocus
            type="text"
            inputMode="url"
            aria-label="Address of the link"
            placeholder="https://"
            autoCapitalize="off"
            autoComplete="off"
            value={link}
            onChange={(event) => setLink(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape") setLink(undefined);
              if (event.key !== "Enter") return;
              // Not the form of the document.
              event.preventDefault();
              setAddress();
            }}
          />
          <button type="button" onClick={setAddress}>
            {link.trim() || !now.link ? "Set" : "Remove"}
          </button>
        </div>
      )}
    </div>
  );

  function openLinkEntry() {
    setLink(link === undefined ? (editor.getAttributes("link").href ?? "") : undefined);
  }
}

// Markdown as HTML that is safe to show in the page.

import DOMPurify from "dompurify";
import { Marked } from "marked";

const marked = new Marked({ gfm: true });

/** The HTML of a text, as it is: only to compare it, never to show it. */
export const rawHtml = (text: string) => marked.parse(text, { async: false });

/** Whether the text defines something that other places refer to, such as a footnote. */
export const hasDefinitions = (text: string) =>
  marked.lexer(text).some(({ type }) => type === "def");

/** What Markdown gives, without what could act in the page or look like a part of it. */
export function toHtml(text: string): string {
  const content = DOMPurify.sanitize(rawHtml(text), {
    USE_PROFILES: { html: true },
    FORBID_TAGS: ["style", "form", "button", "select", "textarea", "audio", "video"],
    FORBID_ATTR: ["style", "class", "id", "name", "popover"],
    RETURN_DOM_FRAGMENT: true,
  })!;
  for (const input of content.querySelectorAll("input")) {
    // The check boxes of a list of tasks.
    if (input.getAttribute("type") === "checkbox") input.setAttribute("disabled", "");
    else input.remove();
  }
  for (const image of content.querySelectorAll("img")) {
    const source = image.getAttribute("src") ?? "";
    if (source.startsWith("data:")) continue;
    // The content security policy does not let the page load it.
    const label = `Image: ${image.getAttribute("alt") || source}`;
    const inLink = image.closest("a") !== null;
    const instead = document.createElement(isWeb(source) && !inLink ? "a" : "span");
    instead.textContent = label;
    if (instead.tagName === "A") instead.setAttribute("href", source);
    image.replaceWith(instead);
  }
  for (const link of content.querySelectorAll("a[href]")) {
    const target = link.getAttribute("href")!;
    // A file next to the document, which the app does not have.
    if (!isWeb(target) && !target.startsWith("#")) link.removeAttribute("href");
  }
  const host = document.createElement("div");
  host.append(content);
  return host.innerHTML;
}

const isWeb = (target: string) => /^(https?:\/\/|mailto:|tel:)/i.test(target);

/** The name of a heading in links, as on GitHub. */
export const anchorOf = (heading: string) =>
  heading
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s_-]/gu, "")
    .replace(/\s/g, "-");

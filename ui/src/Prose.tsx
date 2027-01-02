/** Text in which what is between backticks is code. */
export function Prose({ text }: { text: string }) {
  const parts = text.split("`");
  // A single one stands for itself.
  if (parts.length % 2 === 0) return text;
  return parts.map((part, n) => (n % 2 === 1 ? <code key={n}>{part}</code> : part));
}

// Errors in words for the user. Those from Rust begin with what kind they are.

const KINDS: [string, string][] = [
  ["not allowed: ", ""],
  ["invalid argument: ", ""],
  ["invalid name: ", ""],
  ["already exists: ", "There already is a "],
  ["not confirmed: ", "This needs your confirmation: "],
  ["schema validation failed: ", "Some values do not fit: "],
  ["model unavailable: ", "The model is not available: "],
  ["download failed: ", "The download failed: "],
  ["llm error: ", "The language model failed: "],
  ["transcription error: ", "The speech could not be turned into text: "],
  ["audio error: ", "The recording cannot be used: "],
  ["http error: ", "The website did not answer: "],
  ["plugin error: ", "The plugin failed: "],
  ["json error: ", "Something could not be read: "],
  ["io error: ", "A file could not be used: "],
  ["database error: ", "The app's database failed: "],
];

/** A sentence, in which code is still between backticks: see `Prose.tsx`. */
export function readableError(message: string): string {
  let text = message.trim();
  // One can hold another.
  for (let found = true; found; ) {
    found = false;
    for (const [technical, plain] of KINDS) {
      if (!text.startsWith(technical)) continue;
      text = plain + text.slice(technical.length);
      found = true;
    }
  }
  text = text.charAt(0).toUpperCase() + text.slice(1);
  return /[.!?…]$/.test(text) ? text : `${text}.`;
}

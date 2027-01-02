import { expect, test } from "bun:test";

import { base64, mixed, toPcm } from "../src/recorder";

test("samples are written as Rust reads them", () => {
  // See `pcm_clip` in `src-tauri/src/commands.rs`. What is too loud is cut.
  expect(base64(toPcm(new Float32Array([0, 1.5, -1])))).toBe("AAD/fwGA");
});

test("long recordings are no problem", () => {
  expect(atob(base64(new Uint8Array(200_000).fill(7)))).toBe("\x07".repeat(200_000));
});

test("channels are mixed", () => {
  const channels = [new Float32Array([1, 0]), new Float32Array([0, 0.5])];
  expect([...mixed(channels)]).toEqual([0.5, 0.25]);
});

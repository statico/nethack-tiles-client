import { describe, expect, it } from "vitest";
import { StreamTap } from "./streamTap";
import type { StreamItem } from "./protocol";

const text = (bytes: string): StreamItem => ({ type: "text", bytes, prints: true });

describe("StreamTap", () => {
  it("keeps items that arrive before the terminal attaches", () => {
    // A local NetHack prints its rc-file errors at once and then waits for a
    // key. If those bytes are lost, the window stays blank.
    const tap = new StreamTap();
    tap.push([text("4 errors")]);
    tap.push([text("Press <return>")]);

    const got: StreamItem[][] = [];
    tap.attach((items) => got.push(items));

    expect(got).toEqual([[text("4 errors")], [text("Press <return>")]]);
  });

  it("forwards items directly once attached", () => {
    const tap = new StreamTap();
    const got: StreamItem[][] = [];
    tap.attach((items) => got.push(items));
    tap.push([text("map")]);
    expect(got).toEqual([[text("map")]]);
  });

  it("does not replay what it already delivered", () => {
    const tap = new StreamTap();
    tap.push([text("one")]);
    const detach = tap.attach(() => {});
    detach();

    const got: StreamItem[][] = [];
    tap.attach((items) => got.push(items));
    expect(got).toEqual([]);
  });

  it("drops the last session's leftovers on reset", () => {
    const tap = new StreamTap();
    tap.push([text("old game")]);
    tap.reset();
    tap.push([text("new game")]);

    const got: StreamItem[][] = [];
    tap.attach((items) => got.push(items));
    expect(got).toEqual([[text("new game")]]);
  });
});

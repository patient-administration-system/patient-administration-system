// @vitest-environment node
import { expect, test } from "vitest";
// @ts-expect-error a plain script, without types
import { add, ran, segments } from "../../scripts/e2e-coverage.mjs";

test("the inner range of a V8 report decides for its characters", () => {
  const functions = [
    { ranges: [{ startOffset: 0, endOffset: 10, count: 1 }] },
    {
      ranges: [
        { startOffset: 2, endOffset: 8, count: 3 },
        { startOffset: 4, endOffset: 6, count: 0 },
      ],
    },
  ];
  expect([...ran(10, functions)]).toEqual([1, 1, 1, 1, 0, 0, 1, 1, 1, 1]);
  expect([...ran(3, [{ ranges: [{ startOffset: 0, endOffset: 3, count: 0 }] }])]).toEqual([0, 0, 0]);
});

test("a source map is read, with negative steps and segments without a source", () => {
  // Line 0: column 0 → source 0 line 0; column 8 → line 2. Line 1: column 4 alone; column 5 → line 1.
  expect(segments("AAAA,QAEA;I,CADA")).toEqual([
    [0, 0, 0, 0],
    [0, 8, 0, 2],
    [1, 5, 0, 1],
  ]);
});

test("a source line has run when any of its code ran, and a file never loaded has run nowhere", () => {
  const map = { mappings: "AAAA,QAEA;I,CADA", sources: ["a.ts"] };
  const code = "12345678ab\n123456";
  const lines = new Map();
  add(lines, code, map, undefined, (s: string) => s);
  expect([...lines.get("a.ts")]).toEqual([
    [1, false],
    [3, false],
    [2, false],
  ]);
  const run = new Uint8Array(code.length);
  run[8] = 1;
  add(lines, code, map, run, (s: string) => s);
  expect([...lines.get("a.ts")]).toEqual([
    [1, false],
    [3, true],
    [2, false],
  ]);
});

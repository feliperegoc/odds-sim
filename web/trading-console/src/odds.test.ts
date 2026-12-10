import { describe, expect, it } from "vitest";
import { formatOdds } from "./odds";

describe("formatOdds", () => {
  it("rounds to two decimals", () => {
    expect(formatOdds(1.956)).toBe("1.96");
  });

  it("rejects odds below 1", () => {
    expect(() => formatOdds(0.9)).toThrow(RangeError);
  });
});

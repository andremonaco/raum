import { describe, expect, it } from "vitest";
import { prNumberClass } from "./prChip";

const base = { isDraft: false, reviewDecision: null, rollup: "pass" } as const;

describe("prNumberClass", () => {
  it("is green when the pull request can be merged now", () => {
    expect(prNumberClass({ ...base, mergeStateStatus: "CLEAN" })).toBe("text-success");
    expect(prNumberClass({ ...base, mergeStateStatus: "HAS_HOOKS" })).toBe("text-success");
  });

  it("stays plain when the merge is blocked, behind or unknown", () => {
    expect(prNumberClass({ ...base, mergeStateStatus: "BLOCKED" })).toBe("");
    expect(prNumberClass({ ...base, mergeStateStatus: "BEHIND" })).toBe("");
    expect(prNumberClass(base)).toBe("");
  });

  it("lets a failure, running checks and a draft win over a clean merge state", () => {
    const clean = { ...base, mergeStateStatus: "CLEAN" } as const;
    expect(prNumberClass({ ...clean, rollup: "fail" })).toBe("text-destructive");
    expect(prNumberClass({ ...clean, reviewDecision: "CHANGES_REQUESTED" })).toBe(
      "text-destructive",
    );
    expect(prNumberClass({ ...clean, rollup: "pending" })).toBe("text-warning");
    expect(prNumberClass({ ...clean, isDraft: true })).toBe("text-foreground-dim");
  });
});

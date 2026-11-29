import { beforeEach, describe, expect, it, vi } from "vitest";
import { getDebugMode, setDebugMode, subscribeDebugMode } from "./debugMode";

function createMemoryStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear() {
      map.clear();
    },
    getItem(key: string) {
      return map.get(key) ?? null;
    },
    key(index: number) {
      return Array.from(map.keys())[index] ?? null;
    },
    removeItem(key: string) {
      map.delete(key);
    },
    setItem(key: string, value: string) {
      map.set(key, value);
    },
  };
}

describe("debugMode", () => {
  beforeEach(() => {
    vi.stubGlobal("localStorage", createMemoryStorage());
  });

  it("defaults to false and persists changes", () => {
    expect(getDebugMode()).toBe(false);
    setDebugMode(true);
    expect(getDebugMode()).toBe(true);
    setDebugMode(false);
    expect(getDebugMode()).toBe(false);
  });

  it("notifies subscribers on toggle and respects unsubscribe", () => {
    const listener = vi.fn();
    const unsub = subscribeDebugMode(listener);

    setDebugMode(true);
    expect(listener).toHaveBeenCalledTimes(1);

    unsub();
    setDebugMode(false);
    expect(listener).toHaveBeenCalledTimes(1);
  });
});

import { describe, expect, it } from "vitest";
import { markColors } from "./artworkColors";

describe("station mark colors", () => {
  it("retains dominant hues and uses a readable logo ink instead of a similar shade", () => {
    expect(markColors(["#142E53", "#183353", "#FFE0CD"])).toEqual(["#142E53", "#FFE0CD"]);
    expect(markColors(["#FFFFFF", "#000000", "#FF9900"])).toEqual(["#FF9900", "#000000"]);
  });

  it("chooses contrasting ink for one-color and low-contrast palettes", () => {
    expect(markColors(["#777777"])).toEqual(["#777777", "#000000"]);
    expect(markColors(["#6A0304", "#AD1015", "#241F20"])).toEqual(["#6A0304", "#FFFFFF"]);
    expect(markColors(["#111111", "#FFFFFF"])).toEqual(["#111111", "#FFFFFF"]);
  });

  it("leaves the generated palette alone without usable literal colors", () => {
    expect(markColors()).toBeUndefined();
    expect(markColors(["url(https://example.com)", "#fff", "#ff0011aa"])).toBeUndefined();
  });
});

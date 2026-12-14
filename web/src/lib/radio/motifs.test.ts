import { describe, expect, it } from "vitest";
import { collectionMotif, featuredMotifs } from "./motifs";

function sleeves(...stations: string[][]) {
  return featuredMotifs(stations.map(genres => ({ genres })));
}

describe("On the dial illustrations", () => {
  it("matches the first recognized genre, not the card position or a substring", () => {
    expect(sleeves(["Folk rock", "Rock"], ["  TRIP HOP  "], ["Hip hop"], ["Blues rock"], ["Blues"], ["Dub"]))
      .toEqual(["dawn", "orbit", "groove", "amp", "keys", "tide"]);
  });

  it("uses a secondary genre for the later of two matching picks", () => {
    expect(sleeves(["Swing", "Christmas music", "Big band"], ["Latin jazz", "Bossa nova", "Jazz"], ["Metal"]))
      .toEqual(["keys", "tide", "amp"]);
  });

  it("can switch an earlier pick without taking another station's primary illustration", () => {
    expect(sleeves(["Jazz", "Rock", "Funk"], ["Classical"], ["Metal", "Techno"]))
      .toEqual(["groove", "keys", "amp"]);
  });

  it("repeats relevant artwork rather than inventing a genre", () => {
    expect(sleeves(["Punk", "Rock"], ["Black metal"], ["Indie rock"]))
      .toEqual(["amp", "amp", "amp"]);
  });

  it("skips unknown tags and defaults to broadcast art without a match", () => {
    expect(sleeves([], ["Unknown"], ["Spoken word"], ["Unlisted", "Reggae"]))
      .toEqual(["tower", "tower", "tower", "tide"]);
  });
});

it("matches collection IDs and gives new collections broadcast art", () => {
  expect(["late-night-jazz", "classic-rock", "deep-focus", "country-roads", "reggae-and-dub", "soul-and-funk", "new"]
    .map(collectionMotif)).toEqual(["keys", "amp", "orbit", "dawn", "tide", "groove", "tower"]);
});

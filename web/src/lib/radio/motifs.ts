import type { RadioStation } from "@/api/types";

// Visual families only: keep the catalog's precise genres for browsing and search.
const genres = {
  groove: [
    "alternative pop", "boom bap", "britpop", "club", "conscious hip hop", "contemporary r&b", "dance",
    "dance-pop", "deep house", "disco", "doo-wop", "electro house", "electropop", "euro house", "eurodance",
    "europop", "funk", "gangsta rap", "grime", "hard house", "hip hop", "house", "indie pop",
    "instrumental hip hop", "j-pop", "lo-fi hip hop", "neo soul", "pop", "pop rap", "power pop", "r&b",
    "schlager", "soul", "synth-pop", "trap", "underground hip hop",
  ],
  orbit: [
    "avant-garde", "breakbeat", "breakcore", "breaks", "chiptune", "dark ambient", "dark wave", "drone",
    "drum and bass", "dubstep", "ebm", "edm", "electro", "electronic", "electronica", "experimental",
    "experimental electronic", "glitch", "happy hardcore", "hard trance", "idm", "industrial", "jungle",
    "leftfield", "noise", "plunderphonics", "progressive", "progressive house", "progressive trance",
    "psychedelic", "psytrance", "synthwave", "tech house", "techno", "trance", "trip hop", "vaporwave",
  ],
  keys: [
    "baroque", "bebop", "big band", "blues", "classical", "concerto", "contemporary classical",
    "contemporary jazz", "cool jazz", "electric blues", "free improvisation", "free jazz", "hard bop",
    "instrumental", "jazz", "jazz fusion", "jazz rock", "jazz-funk", "latin jazz", "modern classical",
    "musical", "opera", "orchestral", "post-bop", "romantic classical", "smooth jazz", "soul jazz", "swing",
    "symphony", "vocal jazz",
  ],
  dawn: [
    "acoustic rock", "alternative country", "americana", "ballad", "bluegrass", "celtic",
    "chanson française", "christmas music", "classic country", "contemporary country", "contemporary folk",
    "country", "country rock", "folk", "folk rock", "gospel", "indie folk", "neofolk", "singer-songwriter",
  ],
  tide: [
    "ambient", "bossa nova", "chillout", "chillwave", "dancehall", "downtempo", "dream pop", "dub",
    "easy listening", "latin", "lo-fi", "lounge", "new age", "reggae", "roots reggae", "ska",
  ],
  amp: [
    "alternative metal", "alternative rock", "arena rock", "art rock", "atmospheric black metal",
    "black metal", "blues rock", "classic rock", "death metal", "doom metal", "emo", "experimental rock",
    "folk metal", "garage rock", "gothic", "gothic metal", "gothic rock", "grindcore", "grunge",
    "hard rock", "hardcore punk", "heavy metal", "indie rock", "industrial metal", "j-rock", "krautrock",
    "math rock", "melodic death metal", "metal", "metalcore", "new wave", "noise rock", "nu metal",
    "pop punk", "pop rock", "post-hardcore", "post-metal", "post-punk", "post-rock", "power metal",
    "progressive metal", "progressive rock", "psychedelic rock", "punk", "punk rock", "rock",
    "rock and roll", "rockabilly", "shoegaze", "sludge metal", "soft rock", "southern rock", "space rock",
    "speed metal", "stoner metal", "stoner rock", "symphonic metal", "symphonic rock", "thrash metal",
  ],
  tower: [
    "comedy", "non-music", "spoken word",
  ],
};

export type Motif = keyof typeof genres;

const byGenre = new Map<string, Motif>();
for (const motif of Object.keys(genres) as Motif[]) {
  for (const genre of genres[motif]) byGenre.set(genre, motif);
}

// Collection summaries don't include their stations. Match stable editorial IDs,
// not the order of the shelf or words in the display title.
const collections = new Map<string, Motif>([
  ["feel-good-hits", "groove"],
  ["soul-and-funk", "groove"],
  ["throwbacks", "groove"],
  ["hip-hop", "groove"],
  ["dance-floor", "groove"],
  ["crate-diggers", "groove"],
  ["deep-focus", "orbit"],
  ["night-drive", "orbit"],
  ["classic-rock", "amp"],
  ["indie-discovery", "amp"],
  ["late-night-jazz", "keys"],
  ["classical-essentials", "keys"],
  ["college-radio", "tower"],
  ["live-from-the-studio", "tower"],
  ["independent-airwaves", "tower"],
  ["around-the-world", "tower"],
  ["slow-mornings", "dawn"],
  ["country-roads", "dawn"],
  ["acoustic-coffeehouse", "dawn"],
  ["reggae-and-dub", "tide"],
  ["latin-dance", "tide"],
  ["sounds-of-brazil", "tide"],
]);

export function collectionMotif(id: string): Motif {
  return collections.get(id) ?? "tower";
}

export function featuredMotifs(stations: Pick<RadioStation, "genres">[]): Motif[] {
  const choices = stations.map(({ genres }) =>
    genres.flatMap(genre => byGenre.get(genre.trim().toLowerCase()) ?? []),
  );
  const counts = new Map<Motif, number>();
  const picks = choices.map(([primary = "tower"]) => {
    counts.set(primary, (counts.get(primary) ?? 0) + 1);
    return primary;
  });

  // Reserve all primary matches first. For repeats, try a real alternative
  // from the end of the rail so earlier picks win ties.
  for (let i = picks.length - 1; i >= 0; i--) {
    const primary = picks[i];
    const count = counts.get(primary)!;
    if (count < 2) continue;
    const alternate = choices[i].find(motif => !counts.has(motif));
    if (!alternate) continue;
    picks[i] = alternate;
    counts.set(primary, count - 1);
    counts.set(alternate, 1);
  }
  return picks;
}

// Tacet's editorial overlay. Only the catalog may supply stations and streams.
// Every edition pairs three contrasting sounds, with different broadcasters.
export const motifs = ["groove", "orbit", "tower", "dawn", "keys", "tide"] as const;
export type Motif = typeof motifs[number];

export interface Pick {
  id: string;
  title: string;
  art: Motif;
  note: string;
  sounds: string[];
}

function pick(id: string, title: string, art: Motif, note: string, ...sounds: string[]): Pick {
  return { id, title, art, note, sounds };
}

export const editions: [Pick, Pick, Pick][] = [
  [
    pick("fip-groove", "FIP Groove", "groove", "Soul, funk and disco, mixed with a Parisian ear for the unexpected.", "Soul & funk", "Disco"),
    pick("somafm-deep-space-one", "Deep Space One", "orbit", "Slow-moving synths and weightless ambient music from SomaFM.", "Ambient"),
    pick("wfmu-freeform-radio-the-way-it-oughta-be", "WFMU", "tower", "A freeform station where the next record is entirely up to the DJ.", "Freeform", "Community"),
  ], [
    pick("kexp-seattle-public-radio", "KEXP", "tower", "Follow Seattle’s record collectors from the rehearsal room to the live studio.", "Indie", "Community", "Rock"),
    pick("tsf-jazz", "TSF Jazz", "keys", "A seat in a Paris jazz club, with French conversation between sets.", "Jazz"),
    pick("nts-poolside", "NTS Poolside", "tide", "Balearic beats, soft edges and a permanently sunny outlook.", "Electronic", "Chill"),
  ], [
    pick("radio-paradise-main-mix", "Radio Paradise", "dawn", "Listen for the transitions. Rock, folk and electronica flow from one record into the next.", "Rock", "Indie", "Folk"),
    pick("the-lot-radio", "The Lot Radio", "groove", "A little shipping container in Brooklyn with a big cast of guest DJs.", "Electronic", "Freeform"),
    pick("wnyc-new-sounds", "New Sounds", "keys", "A meeting point for new classical music, electronics and adventurous composers.", "Classical", "Experimental"),
  ], [
    pick("wwoz-90-7", "WWOZ", "groove", "New Orleans through its brass bands, blues players and neighborhood DJs.", "Jazz", "Blues", "Community"),
    pick("nts-field-recordings", "Field Recordings", "tide", "Open a window somewhere else. An NTS channel of sounds gathered in the field.", "Ambient", "Experimental"),
    pick("bbc-radio-6-music", "BBC Radio 6 Music", "tower", "New British bands alongside the deep cuts that shaped them.", "Indie", "Rock"),
  ], [
    pick("jazz24", "Jazz24", "keys", "From small-combo swing to modern piano trios, a welcoming way into jazz.", "Jazz"),
    pick("kiosk-radio", "Kiosk Radio", "dawn", "A tiny wooden kiosk in a Brussels park, open to the city’s DJ scene.", "Freeform", "Electronic"),
    pick("nightride-fm", "Nightride FM", "orbit", "Retro synths and neon horizons for a long drive after dark.", "Electronic"),
  ], [
    pick("fip-monde", "FIP Monde", "tide", "A trip through the world’s dance floors and songbooks with the selectors at FIP.", "World"),
    pick("kcrw-eclectic24", "KCRW Eclectic24", "groove", "A round-the-clock mix from the music hosts at Southern California’s KCRW.", "Indie", "Community"),
    pick("somafm-drone-zone", "Drone Zone", "orbit", "Skip the beat entirely. Long tones and slowly shifting textures from SomaFM.", "Ambient"),
  ], [
    pick("nts-1-london", "NTS 1", "tower", "A London station with an open door to record collectors from around the world.", "Freeform", "Electronic"),
    pick("folk-alley", "Folk Alley", "dawn", "Acoustic instruments, close harmonies and a good story at the center of every song.", "Folk"),
    pick("wefunk", "WEFUNK", "groove", "Montréal selectors trace the breaks from vintage funk to underground hip-hop.", "Hip-hop", "Soul & funk"),
  ], [
    pick("somafm-groove-salad", "Groove Salad", "tide", "A SomaFM staple: soft beats, warm bass and downtempo electronics.", "Chill", "Electronic"),
    pick("wbgo-88-3", "WBGO", "keys", "Jazz from Newark, where the music and the people who make it share the microphone.", "Jazz", "Community"),
    pick("rinse-fm", "Rinse FM", "tower", "From pirate roots to the cutting edge of London club music.", "Electronic"),
  ], [
    pick("wqxr-105-9", "WQXR", "keys", "New York’s classical companion, from a single piano to a full orchestra.", "Classical"),
    pick("radio-isla-negra-slowbeat", "Radio Isla Negra", "dawn", "Take the slower route along the Chilean coast with the Slowbeat channel.", "Chill"),
    pick("kfjc-89-7", "KFJC", "orbit", "Offbeat records, obscure sounds and free rein for the DJs at Foothill College.", "Freeform", "Community", "Experimental"),
  ], [
    pick("the-current", "The Current", "tower", "Hear the Minnesota scene in the company of independent artists from further afield.", "Indie", "Community"),
    pick("fip-reggae", "FIP Reggae", "groove", "A winding path through ska, roots reggae and the echo chambers of dub.", "Reggae"),
    pick("nts-slow-focus", "NTS Slow Focus", "tide", "Instrumental music with room to think, drawn from the NTS archives.", "Ambient", "Chill"),
  ], [
    pick("dublab", "dublab", "orbit", "An artist-run Los Angeles station where sound art sits comfortably next to soul.", "Freeform", "Experimental"),
    pick("kcsm-jazz-91-1", "KCSM Jazz 91", "keys", "The Bay Area’s jazz library in the hands of musicians and lifelong collectors.", "Jazz", "Community"),
    pick("kutx-98-9", "KUTX", "dawn", "Local songwriters and live sessions from the heart of Austin’s music community.", "Indie", "Folk", "Community"),
  ], [
    pick("radio-paradise-global", "Radio Paradise Global", "tide", "An easygoing mix that crosses borders and languages without breaking stride.", "World"),
    pick("somafm-seven-inch-soul", "Seven Inch Soul", "groove", "The sound of the 45, from Northern soul favorites to little-known flipsides.", "Soul & funk"),
    pick("resonance-104-4-fm", "Resonance FM", "tower", "London artists take to the air with radio plays, conversations and sonic experiments.", "Experimental", "Spoken word"),
  ], [
    pick("bbc-radio-3", "BBC Radio 3", "keys", "Visit concert halls across the UK with the BBC’s classical music service.", "Classical"),
    pick("nts-4-to-the-floor", "4 To The Floor", "orbit", "A steady pulse of house and techno from the dance-minded corners of NTS.", "Electronic"),
    pick("bff-fm", "BFF.fm", "dawn", "A love letter to San Francisco’s independent bands and neighborhood music scene.", "Community", "Indie"),
  ], [
    pick("kalx-90-7fm-berkeley", "KALX", "tower", "Berkeley’s student and community DJs play across the aisles of the record store.", "Community", "Freeform"),
    pick("somafm-secret-agent", "Secret Agent", "tide", "A soundtrack for imaginary spy films, with lounge, surf guitar and cinematic beats.", "Chill", "Soundtracks"),
    pick("fip-jazz", "FIP Jazz", "groove", "French cool, hard bop and new discoveries from the FIP record shelves.", "Jazz"),
  ],
];

export const features = new Map(editions.flat().map(feature => [feature.id, feature]));

export const collections = [
  { id: "after-hours", name: "After Hours", art: "keys", note: "Low lights, late sets and the quieter side of soul.",
    ids: ["the-jazz-groove", "nts-feelings", "tsf-jazz", "somafm-lush", "shonen-beach-fm", "radio-suisse-jazz", "the-penthouse", "fip-jazz"] },
  { id: "focus", name: "Deep Focus", art: "orbit", note: "Long, unhurried stretches of sound for getting lost in your work.",
    ids: ["nts-slow-focus", "somafm-drone-zone", "9128-live", "moss-garden", "coderadio", "a-m-ambient", "somafm-deep-space-one", "ambient-sleeping-pill"] },
  { id: "morning", name: "Sunday Morning", art: "dawn", note: "First coffee, open windows and an acoustic start.",
    ids: ["folk-alley", "whisperings-solo-piano-radio", "jazz24", "radio-isla-negra-slowbeat", "wncw-88-7", "fip", "radio-paradise-main-mix", "birdsong-fm"] },
  { id: "independent", name: "Independent Airwaves", art: "tower", note: "Campus studios, converted kiosks and neighborhood institutions.",
    ids: ["kiosk-radio", "wfmu-freeform-radio-the-way-it-oughta-be", "ckut-90-3", "bff-fm", "radio-al-hara", "kafm-western-colorado-public-radio", "noods-radio", "dublab", "subcity-radio", "kexp-seattle-public-radio", "oroko-radio", "three-d-radio-93-7-fm"] },
  { id: "night-drive", name: "Night Drive", art: "orbit", note: "Synthwave and melodic electronics for the road home.",
    ids: ["nightride-fm", "somafm-space-station-soma", "nightwave-plaza", "frisky-deep", "syntheticfm-synth", "sovietwave", "limbik-frequencies", "intergalacticfm-cybernetic-broadcasting-system-320kbps"] },
  { id: "crates", name: "Crate Diggers", art: "groove", note: "Rare grooves, dusty 45s and the breaks behind the beats.",
    ids: ["wefunk", "somafm-seven-inch-soul", "international-rare-groove", "radio-nula-classic", "the-face-radio", "fip-groove", "nts-rap-house", "le-mellotron", "vintage-obscura-radio"] },
  { id: "room", name: "The Listening Room", art: "keys", note: "A quiet seat for chamber works, orchestras and small jazz ensembles.",
    ids: ["rco-live", "wqxr-105-9", "kcsm-jazz-91-1", "linn-classical", "wfmt", "bbc-radio-3", "linn-jazz", "concertzender-baroque", "france-musique"] },
  { id: "elsewhere", name: "Somewhere Else", art: "tide", note: "Cross borders by ear, from Louisiana two-steps to island harmonies.",
    ids: ["kbon-101-1", "radio-paradise-global", "gladys-palmera-coleccion", "hawaiian-rainbow", "oroko-radio", "ceolfm", "alpha-boys-school-radio", "svensk-folkmusik-akka", "daybreak-star-radio", "fip-monde"] },
  { id: "strange", name: "Beautifully Strange", art: "tower", note: "Field recordings, mechanical instruments and impossible-to-file radio.",
    ids: ["radio-is-a-foreign-country", "nts-field-recordings", "mechanical-music-radio", "shirley-spinoza", "wave-farm", "resonance-extra", "radio-tsonami", "somafm-sf-10-33", "the-lake-radio"] },
] as const;

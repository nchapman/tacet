/** A station's home community, not its transmitter, stream host or listening area. */
export interface RadioPlace {
  city: string;
  region?: string;
  country: string;
  lat: number;
  lon: number;
  ids: string[];
}

// Approximate town centers. Group bare catalog IDs (including alternate feeds)
// by studio community. Check the broadcaster's own About/Contact page before
// adding a place: directory coordinates and even station names can be misleading.
export const radioPlaces: RadioPlace[] = [
  // United States
  {
    city: "Berkeley", region: "California", country: "US", lat: 37.87, lon: -122.27,
    ids: [
      "kalx-90-7", "kalx-90-7fm-berkeley",
    ],
  },
  {
    city: "Claremont", region: "California", country: "US", lat: 34.10, lon: -117.72,
    ids: [
      "kspc-88-7", "kspc-claremont",
    ],
  },
  // Radio Paradise moved from its namesake town, via the Borrego Valley, to Eureka.
  {
    city: "Eureka", region: "California", country: "US", lat: 40.80, lon: -124.16,
    ids: [
      "radio-paradise", "radio-paradise-main-mix", "radio-paradise-global",
    ],
  },
  { city: "Los Altos Hills", region: "California", country: "US", lat: 37.38, lon: -122.14, ids: ["kfjc-89-7"] },
  {
    city: "Los Angeles", region: "California", country: "US", lat: 34.05, lon: -118.24,
    ids: [
      "classical-california", "dublab", "kchung-radio", "kxlu-loyola-marymount", "nts-2-los-angeles",
      "the-socal-sound",
    ],
  },
  { city: "San Diego", region: "California", country: "US", lat: 32.72, lon: -117.16, ids: ["ksds-jazz-88-3"] },
  {
    city: "San Francisco", region: "California", country: "US", lat: 37.77, lon: -122.42,
    ids: [
      "bff-fm", "kusf", "somafm-deep-space-one", "somafm-doomed", "somafm-drone-zone",
      "somafm-groove-salad", "somafm-heavyweight-reggae", "somafm-lush", "somafm-metal-detector",
      "somafm-secret-agent", "somafm-seven-inch-soul", "somafm-sf-10-33", "somafm-sonic-universe",
      "somafm-space-station-soma",
    ],
  },
  { city: "San Mateo", region: "California", country: "US", lat: 37.56, lon: -122.32, ids: ["kcsm-jazz-91-1"] },
  { city: "Santa Monica", region: "California", country: "US", lat: 34.02, lon: -118.49, ids: ["kcrw-eclectic24"] },
  { city: "Stanford", region: "California", country: "US", lat: 37.43, lon: -122.17, ids: ["kzsu-stanford-90-1"] },
  { city: "Boulder", region: "Colorado", country: "US", lat: 40.02, lon: -105.27, ids: ["octave-radio"] },
  {
    city: "Grand Junction", region: "Colorado", country: "US", lat: 39.06, lon: -108.55,
    ids: [
      "kafm-western-colorado-public-radio",
    ],
  },
  // mountainchill.com distinguishes the Ouray studio from the Telluride broadcast.
  { city: "Ouray", region: "Colorado", country: "US", lat: 38.02, lon: -107.67, ids: ["mountain-chill"] },
  { city: "Monroe", region: "Connecticut", country: "US", lat: 41.33, lon: -73.21, ids: ["wmnr"] },
  { city: "Miami", region: "Florida", country: "US", lat: 25.76, lon: -80.19, ids: ["wdna-88-9"] },
  { city: "Orlando", region: "Florida", country: "US", lat: 28.54, lon: -81.38, ids: ["wucf-89-9"] },
  { city: "Chicago", region: "Illinois", country: "US", lat: 41.88, lon: -87.63, ids: ["the-radius", "wfmt", "wzrd-88-3"] },
  { city: "Elkhart", region: "Indiana", country: "US", lat: 41.68, lon: -85.98, ids: ["wvpe-blues3"] },
  { city: "Eunice", region: "Louisiana", country: "US", lat: 30.49, lon: -92.42, ids: ["kbon-101-1"] },
  { city: "New Orleans", region: "Louisiana", country: "US", lat: 29.95, lon: -90.07, ids: ["wwoz-90-7"] },
  { city: "Baltimore", region: "Maryland", country: "US", lat: 39.29, lon: -76.61, ids: ["wbjc-91-5"] },
  { city: "Boston", region: "Massachusetts", country: "US", lat: 42.36, lon: -71.06, ids: ["crb-classical-99-5"] },
  { city: "Detroit", region: "Michigan", country: "US", lat: 42.33, lon: -83.05, ids: ["313-fm-detroit"] },
  { city: "Saint Paul", region: "Minnesota", country: "US", lat: 44.95, lon: -93.09, ids: ["the-current"] },
  {
    city: "Jersey City", region: "New Jersey", country: "US", lat: 40.72, lon: -74.04,
    ids: [
      "wfmu-91-1", "wfmu-freeform-radio-the-way-it-oughta-be", "wfmu-give-the-drummer-radio",
      "wfmu-rock-n-soul", "wfmu-sheena-s-jungle-room",
    ],
  },
  { city: "Newark", region: "New Jersey", country: "US", lat: 40.74, lon: -74.17, ids: ["wbgo-88-3"] },
  // wavefarm.org lists the farm in Acra and a downtown WGXC studio in Catskill.
  { city: "Acra", region: "New York", country: "US", lat: 42.32, lon: -74.05, ids: ["wave-farm"] },
  { city: "Catskill", region: "New York", country: "US", lat: 42.22, lon: -73.86, ids: ["wgxc-90-7"] },
  {
    city: "New York", region: "New York", country: "US", lat: 40.71, lon: -74.01,
    ids: [
      "8-ball-radio", "east-village-radio", "montez-press-radio",
      "newtown-radio", "the-face-radio", "the-lot-radio", "wkcr-89-9", "wnyc-new-sounds",
      "wqxr-105-9",
    ],
  },
  { city: "West Hurley", region: "New York", country: "US", lat: 42.00, lon: -74.11, ids: ["radio-woodstock"] },
  { city: "Chapel Hill", region: "North Carolina", country: "US", lat: 35.91, lon: -79.06, ids: ["wxyc-89-3"] },
  { city: "Spindale", region: "North Carolina", country: "US", lat: 35.36, lon: -81.93, ids: ["wncw-88-7"] },
  { city: "Portland", region: "Oregon", country: "US", lat: 45.52, lon: -122.68, ids: ["xray-fm"] },
  { city: "Philadelphia", region: "Pennsylvania", country: "US", lat: 39.95, lon: -75.17, ids: ["great-circles"] },
  { city: "Austin", region: "Texas", country: "US", lat: 30.27, lon: -97.74, ids: ["kutx-98-9", "kvrx-91-7"] },
  { city: "Charlottesville", region: "Virginia", country: "US", lat: 38.03, lon: -78.48, ids: ["wtju-91-1"] },
  { city: "Richmond", region: "Virginia", country: "US", lat: 37.54, lon: -77.44, ids: ["wrir-97-3"] },
  { city: "Cheney", region: "Washington", country: "US", lat: 47.49, lon: -117.58, ids: ["kewu-89-5"] },
  {
    city: "Seattle", region: "Washington", country: "US", lat: 47.61, lon: -122.33,
    ids: [
      "daybreak-star-radio", "hollow-earth-radio", "jazz24", "kexp-90-3",
      "kexp-seattle-public-radio",
    ],
  },
  { city: "Madison", region: "Wisconsin", country: "US", lat: 43.07, lon: -89.40, ids: ["wsum-91-7"] },

  // Canada, Latin America and the Caribbean
  { city: "Toronto", region: "Ontario", country: "CA", lat: 43.65, lon: -79.38, ids: ["ciut-89-5", "jazz-fm91"] },
  { city: "Montréal", region: "Quebec", country: "CA", lat: 45.50, lon: -73.57, ids: ["ckut-90-3", "n10-as", "wefunk"] },
  { city: "Guadalajara", region: "Jalisco", country: "MX", lat: 20.68, lon: -103.35, ids: ["internet-public-radio"] },
  { city: "Mexico City", country: "MX", lat: 19.43, lon: -99.13, ids: ["depa-radio", "radio-nopal"] },
  { city: "Kingston", region: "Kingston Parish", country: "JM", lat: 17.97, lon: -76.79, ids: ["alpha-boys-school-radio"] },
  { city: "São Paulo", region: "São Paulo", country: "BR", lat: -23.55, lon: -46.63, ids: ["veneno"] },
  { city: "Valparaíso", region: "Valparaíso", country: "CL", lat: -33.05, lon: -71.62, ids: ["radio-tsonami"] },
  { city: "Bogotá", country: "CO", lat: 4.71, lon: -74.07, ids: ["mad-radio-bogota"] },
  { city: "Cartagena", region: "Bolívar", country: "CO", lat: 10.42, lon: -75.55, ids: ["abaco-libros-y-cafe"] },

  // Britain and Ireland
  { city: "Brighton", region: "England", country: "GB", lat: 50.82, lon: -0.14, ids: ["radio-reverb-97-2"] },
  { city: "Bristol", region: "England", country: "GB", lat: 51.45, lon: -2.59, ids: ["noods-radio"] },
  {
    city: "London", region: "England", country: "GB", lat: 51.51, lon: -0.13,
    ids: [
      "aaja-music-channel-1", "aaja-music-channel-2", "bbc-radio-1", "bbc-radio-1dance",
      "bbc-radio-1xtra", "bbc-radio-2", "bbc-radio-4", "bbc-world-service", "boogaloo-radio",
      "classic-fm-video-game-music", "do-you-radio", "foundation-fm", "kindred", "kool-fm",
      "loose-fm", "netil-radio", "nts-1-london", "nts-4-to-the-floor", "nts-expansions",
      "nts-feelings", "nts-field-recordings", "nts-island-time", "nts-labyrinth", "nts-low-key",
      "nts-memory-lane", "nts-otaku", "nts-poolside", "nts-rap-house", "nts-sheet-music",
      "nts-slow-focus", "nts-sweat", "nts-the-pit", "nts-the-tube", "resonance-104-4-fm",
      "resonance-extra", "rinse-fm", "soho-radio", "subtle-radio", "worldwide-fm",
    ],
  },
  { city: "Manchester", region: "England", country: "GB", lat: 53.48, lon: -2.24, ids: ["reform-radio"] },
  { city: "Salford", region: "England", country: "GB", lat: 53.49, lon: -2.29, ids: ["bbc-radio-3", "bbc-radio-6-music"] },
  {
    city: "Glasgow", region: "Scotland", country: "GB", lat: 55.86, lon: -4.25,
    ids: [
      "celtic-music-radio", "clyde-built-radio", "radio-buena-vida", "subcity-radio",
    ],
  },
  {
    city: "Dublin", region: "County Dublin", country: "IE", lat: 53.35, lon: -6.26,
    ids: [
      "8radio-com", "dublin-digital-radio",
    ],
  },

  // Continental Europe and Iceland
  { city: "Antwerp", region: "Flanders", country: "BE", lat: 51.22, lon: 4.40, ids: ["radio-centraal"] },
  { city: "Brussels", region: "Brussels-Capital", country: "BE", lat: 50.85, lon: 4.35, ids: ["kiosk-radio"] },
  { city: "Eupen", region: "Wallonia", country: "BE", lat: 50.63, lon: 6.03, ids: ["studio-neau"] },
  { city: "Altstätten", region: "St. Gallen", country: "CH", lat: 47.38, lon: 9.55, ids: ["swiss-groove"] },
  {
    city: "Basel", region: "Basel-Stadt", country: "CH", lat: 47.56, lon: 7.59,
    ids: [
      "radio-suisse-classique", "radio-suisse-jazz",
    ],
  },
  { city: "Augsburg", region: "Bavaria", country: "DE", lat: 48.37, lon: 10.90, ids: ["stayfm"] },
  {
    city: "Berlin", region: "Berlin", country: "DE", lat: 52.52, lon: 13.40,
    ids: [
      "cashmere-radio", "refuge-worldwide", "thf-radio",
    ],
  },
  { city: "Hamburg", region: "Hamburg", country: "DE", lat: 53.55, lon: 9.99, ids: ["mojo-radio"] },
  { city: "Munich", region: "Bavaria", country: "DE", lat: 48.14, lon: 11.58, ids: ["radio-80000"] },
  {
    city: "Copenhagen", region: "Capital Region", country: "DK", lat: 55.68, lon: 12.57,
    ids: [
      "dr-p8-jazz", "the-lake-radio",
    ],
  },
  { city: "Madrid", region: "Community of Madrid", country: "ES", lat: 40.42, lon: -3.70, ids: ["radio-relativa"] },
  {
    city: "Sant Antoni de Portmany", region: "Balearic Islands", country: "ES", lat: 38.98, lon: 1.30,
    ids: [
      "cafe-del-mar", "cafe-mambo",
    ],
  },
  { city: "La Clusaz", region: "Auvergne-Rhône-Alpes", country: "FR", lat: 45.90, lon: 6.42, ids: ["radiomeuh"] },
  { city: "Lille", region: "Hauts-de-France", country: "FR", lat: 50.63, lon: 3.06, ids: ["comala-radio"] },
  {
    city: "Lyon", region: "Auvergne-Rhône-Alpes", country: "FR", lat: 45.76, lon: 4.84,
    ids: [
      "jazz-radio-afro-jazz", "jazz-radio-blue",
    ],
  },
  { city: "Marseille", region: "Provence-Alpes-Côte d'Azur", country: "FR", lat: 43.30, lon: 5.37, ids: ["ola-radio"] },
  { city: "Montpellier", region: "Occitanie", country: "FR", lat: 43.61, lon: 3.88, ids: ["pinata-radio"] },
  { city: "Nantes", region: "Pays de la Loire", country: "FR", lat: 47.22, lon: -1.55, ids: ["prun", "radio-dy10"] },
  { city: "Niort", region: "Nouvelle-Aquitaine", country: "FR", lat: 46.32, lon: -0.46, ids: ["radio-pinpon"] },
  {
    city: "Paris", region: "Île-de-France", country: "FR", lat: 48.86, lon: 2.35,
    ids: [
      "fip", "fip-cultes", "fip-electro", "fip-groove", "fip-jazz", "fip-metal", "fip-monde",
      "fip-nouveautes", "fip-pop", "fip-reggae", "fip-rock", "fip-sacre-francais", "france-culture",
      "france-info", "france-inter", "france-musique", "france-musique-la-contemporaine",
      "le-mellotron", "new-morning", "radio-nova", "radio-nova-hip-hop", "radio-sofa",
      "station-station", "tsf-jazz",
    ],
  },
  { city: "Athens", region: "Attica", country: "GR", lat: 37.98, lon: 23.73, ids: ["stegi-radio"] },
  { city: "Thessaloniki", region: "Central Macedonia", country: "GR", lat: 40.64, lon: 22.94, ids: ["paranoise-radio"] },
  { city: "Budapest", country: "HU", lat: 47.50, lon: 19.04, ids: ["lahmacun-radio"] },
  {
    city: "Seyðisfjörður", region: "Eastern Region", country: "IS", lat: 65.26, lon: -14.01,
    ids: [
      "sey-isfjor-ur-community-radio",
    ],
  },
  { city: "Bologna", region: "Emilia-Romagna", country: "IT", lat: 44.49, lon: 11.34, ids: ["neu-radio"] },
  { city: "Milan", region: "Lombardy", country: "IT", lat: 45.46, lon: 9.19, ids: ["radio-raheem"] },
  { city: "Palermo", region: "Sicily", country: "IT", lat: 38.12, lon: 13.36, ids: ["radio-dopo"] },
  { city: "Turin", region: "Piedmont", country: "IT", lat: 45.07, lon: 7.69, ids: ["radio-banda-larga"] },
  { city: "Venice", region: "Veneto", country: "IT", lat: 45.44, lon: 12.33, ids: ["bru-zane"] },
  {
    city: "Vilnius", region: "Vilnius County", country: "LT", lat: 54.69, lon: 25.28,
    ids: [
      "palanga-street-radio", "radio-vilnius",
    ],
  },
  { city: "Riga", country: "LV", lat: 56.95, lon: 24.11, ids: ["tirkultura"] },
  { city: "Amsterdam", region: "North Holland", country: "NL", lat: 52.37, lon: 4.90, ids: ["rco-live"] },
  { city: "Breda", region: "North Brabant", country: "NL", lat: 51.59, lon: 4.78, ids: ["radio-santana-breda"] },
  { city: "Rotterdam", region: "South Holland", country: "NL", lat: 51.92, lon: 4.48, ids: ["operator-radio"] },
  {
    city: "The Hague", region: "South Holland", country: "NL", lat: 52.08, lon: 4.31,
    ids: [
      "intergalacticfm-cybernetic-broadcasting-system-192kbps",
      "intergalacticfm-cybernetic-broadcasting-system-320kbps", "intergalacticfm-disco-fetish",
      "intergalacticfm-disco-fetish-320kbps", "intergalacticfm-the-dream-machine",
      "intergalacticfm-the-dream-machine-320kbps",
    ],
  },
  {
    city: "Utrecht", region: "Utrecht", country: "NL", lat: 52.09, lon: 5.12,
    ids: [
      "concertzender-baroque", "concertzender-world-of-jazz",
    ],
  },
  { city: "Warsaw", region: "Masovia", country: "PL", lat: 52.23, lon: 21.01, ids: ["radio-kapita"] },
  { city: "Lisbon", region: "Lisbon", country: "PT", lat: 38.72, lon: -9.14, ids: ["radio-quantica"] },
  { city: "Bucharest", country: "RO", lat: 44.43, lon: 26.10, ids: ["black-rhino-radio"] },
  { city: "Malmö", region: "Skåne", country: "SE", lat: 55.61, lon: 13.00, ids: ["retreat-radio"] },
  { city: "Kyiv", country: "UA", lat: 50.45, lon: 30.52, ids: ["20ft-radio"] },

  // Africa, Asia and Oceania
  { city: "Accra", region: "Greater Accra", country: "GH", lat: 5.56, lon: -0.20, ids: ["oroko-radio"] },
  { city: "Marrakesh", region: "Marrakesh-Safi", country: "MA", lat: 31.63, lon: -7.99, ids: ["ness-radio"] },
  {
    city: "Cape Town", region: "Western Cape", country: "ZA", lat: -33.92, lon: 18.42,
    ids: [
      "fine-music-radio", "uct-radio",
    ],
  },
  { city: "Tbilisi", country: "GE", lat: 41.72, lon: 44.79, ids: ["mutant-radio"] },
  { city: "Hong Kong", country: "HK", lat: 22.32, lon: 114.17, ids: ["hkcr"] },
  { city: "Bandung", region: "West Java", country: "ID", lat: -6.92, lon: 107.62, ids: ["norrm"] },
  { city: "Ashiya", region: "Hyōgo", country: "JP", lat: 34.73, lon: 135.30, ids: ["ashiyaradio"] },
  { city: "Tokyo", country: "JP", lat: 35.68, lon: 139.69, ids: ["tsubaki-fm"] },
  { city: "Zushi", region: "Kanagawa", country: "JP", lat: 35.30, lon: 139.58, ids: ["shonen-beach-fm"] },
  { city: "Bethlehem", region: "West Bank", country: "PS", lat: 31.71, lon: 35.20, ids: ["radio-al-hara"] },
  { city: "Bangkok", country: "TH", lat: 13.76, lon: 100.50, ids: ["bangkok-community-radio-bcr"] },
  {
    city: "Istanbul", region: "Istanbul", country: "TR", lat: 41.01, lon: 28.98,
    ids: [
      "dinamo-fm-discotheque", "dinamo-fm-sleep",
    ],
  },
  { city: "Adelaide", region: "South Australia", country: "AU", lat: -34.93, lon: 138.60, ids: ["three-d-radio-93-7-fm"] },
  { city: "Melbourne", region: "Victoria", country: "AU", lat: -37.81, lon: 144.96, ids: ["skylab-radio"] },
  { city: "Sydney", region: "New South Wales", country: "AU", lat: -33.87, lon: 151.21, ids: ["bondi-radio", "fbi-radio"] },
];

import { useId } from "react";
import { stationFamily } from "@/lib/radio/discovery";
import { features, type Motif } from "@/lib/radio/editorial";
import "./radio.css";

const stripes = ["#ea4726", "#ff9351", "#ffd382", "#fde1b0", "#ee4d41", "#ca1b53", "#651c40"];
const repeat = (n: number, draw: (i: number) => React.ReactNode) => Array.from({ length: n }, (_, i) => draw(i));

// Original sleeve illustrations. No cross-origin artwork requests when browsing.
export function RadioArt({ motif }: { motif: Motif }) {
  const id = useId();
  return (
    <svg viewBox="0 0 600 380" preserveAspectRatio="xMidYMid slice" className="absolute inset-0 size-full" aria-hidden="true" fill="none">
      {motif === "groove" && <>
        <rect width="600" height="380" fill="#721f38" />
        <g transform="rotate(-30 300 190)">
          {repeat(14, i => <path key={i} d="M-120 65H184C386 65 176 -186 414 -186H815"
            transform={`translate(0 ${i * 23})`} stroke={stripes[i % 7]} strokeWidth="24" />)}
          {repeat(8, i => <circle key={i} cx="510" cy="340" r={220 - i * 25} stroke={stripes[i % 7]} strokeWidth="26" />)}
        </g>
        <circle cx="510" cy="205" r="44" fill="#321727" /><circle cx="510" cy="205" r="6" fill="#f9bd68" />
      </>}
      {motif === "orbit" && <>
        <defs>
          <radialGradient id={id} cx="65%" cy="60%" r="74%">
            <stop stopColor="#a0f6f1" /><stop offset=".4" stopColor="#246f9c" />
            <stop offset=".73" stopColor="#17315f" /><stop offset="1" stopColor="#0b122c" />
          </radialGradient>
          <radialGradient id={`${id}-moon`} cx="24%" cy="85%" r="80%">
            <stop stopColor="#0e1433" /><stop offset=".85" stopColor="#172953" /><stop offset="1" stopColor="#d7ffff" />
          </radialGradient>
        </defs>
        <rect width="600" height="380" fill={`url(#${id})`} />
        <pattern id={`${id}-stars`} width="127" height="113" patternUnits="userSpaceOnUse" fill="white" opacity=".75">
          {repeat(14, i => <circle key={i} cx={i * 47 % 124 + 2} cy={(i * i * 17 + i) % 110 + 2} r={i === 3 ? 1.6 : .8} />)}
        </pattern>
        <rect width="600" height="380" fill={`url(#${id}-stars)`} />
        <g transform="rotate(-21 344 153)">
          <ellipse rx="274" ry="37" cx="344" cy="153" stroke="#81d2f3" strokeWidth="2" />
          <circle cx="344" cy="153" r="119" fill={`url(#${id}-moon)`} />
          {repeat(8, i => <path key={i} d={`M${70 - i * 6} 153a${274 + i * 6} ${37 + i * 1.5} 0 1 0 ${548 + i * 12} 0`}
            stroke="#afebff" strokeWidth={i === 3 ? 4 : 1} opacity=".68" />)}
        </g>
        <circle cx="130" cy="71" r="9" fill="#fae2bb" />
      </>}
      {motif === "tower" && <>
        <rect width="600" height="380" fill="#fbd160" />
        <g transform="rotate(13 300 190)">{repeat(35, i => <path key={i}
          d={`M-140 ${92 + 9 * i} Q130 ${-115 + i * 14} 317 ${180 + 5 * i} T740 ${75 + i * 11}`}
          stroke="#183937" strokeWidth={3 + i * .12} />)}</g>
        <circle cx="377" cy="155" r="115" fill="#eb4b28" />
        <g stroke="#102f2e" strokeWidth="7">
          <path d="M317 358 392 77 467 358M366 177h53M343 265h97M358 211l90 85M424 211l-87 85" />
          <circle cx="392" cy="77" r="9" fill="#102f2e" />
          {repeat(3, i => <path key={i} d={`M${369 - i * 16} ${54 - i * 16}a${32 + i * 22} ${32 + i * 22} 0 0 0 0 ${46 + i * 32}M${415 + i * 16} ${54 - i * 16}a${32 + i * 22} ${32 + i * 22} 0 0 1 0 ${46 + i * 32}`} />)}
        </g>
      </>}
      {motif === "dawn" && <>
        <linearGradient id={id} x2="0" y2="1"><stop stopColor="#77547a" /><stop offset=".56" stopColor="#ffaa6c" /></linearGradient>
        <rect width="600" height="380" fill={`url(#${id})`} /><circle cx="352" cy="148" r="85" fill="#fff3ba" />
        <path d="M0 94 125 178 302 117 510 215 600 156V380H0Z" fill="#df6553" />
        <path d="M0 219 173 152 285 220 540 112 600 154V380H0Z" fill="#9d4354" />
        <path d="M0 113 259 210 420 231 600 165V380H0Z" fill="#543150" />
        <path d="M0 245 240 275 600 192V380H0Z" fill="#242439" />
      </>}
      {motif === "keys" && <>
        <rect width="600" height="380" fill="#291738" />
        <circle cx="177" cy="80" r="150" fill="#9c649e" /><circle cx="392" cy="168" r="123" fill="#fbb567" />
        <g transform="rotate(23 300 190)">{repeat(17, i => <g key={i} transform={`translate(${i * 48 - 82} ${186 - i * 4})`}>
          <rect width="43" height="385" rx="6" fill="#ffe8cf" />
          {![2, 6].includes(i % 7) && <rect x="30" y="-5" width="27" height="115" rx="5" fill="#251e35" />}
        </g>)}</g>
      </>}
      {motif === "tide" && <>
        <rect width="600" height="380" fill="#8ae0cb" /><circle cx="378" cy="114" r="89" fill="#fff2a6" />
        {repeat(16, i => <path key={i} d={`M-10 ${76 + i * 18} q120 ${115 - i * 11} 290 25t340 0v320H-10Z`}
          fill={["#1e9089", "#006565", "#175661", "#0e384d"][Math.floor(i / 4)]} stroke="#a0f1cc" strokeWidth="2" />)}
      </>}
    </svg>
  );
}

const palettes = [
  ["#fc8435", "#16151a"], ["#eaeae5", "#15131b"], ["#2b4486", "#ffdd82"], ["#e4cded", "#30114f"],
  ["#225f43", "#e2ff99"], ["#ffc12f", "#14314f"], ["#075659", "#b8f9e0"], ["#e36376", "#391231"],
  ["#b13530", "#fff5dd"], ["#142e53", "#ffe0cd"], ["#fbabb9", "#461836"], ["#48337b", "#ffccb9"],
];
// A network can share a wordmark without giving every channel the same color.
const identities = new Map<string, [string, number?]>([
  ["kexp", ["KEXP", 0]], ["nts", ["NTS"]], ["nts-1-london", ["NTS", 1]], ["jazz24", ["Jazz24", 2]], ["kcrw-eclectic24", ["KCRW", 3]],
  ["somafm-groove-salad", ["groove", 4]], ["kalx", ["KALX", 5]], ["kusf", ["KUSF", 6]], ["kfjc-89-7", ["KFJC", 1]],
  ["fip", ["fip"]], ["kzsu-stanford-90-1", ["KZSU", 8]], ["kcsm-jazz-91-1", ["JAZZ", 9]], ["bff-fm", ["BFF.fm", 10]],
  ["radio-paradise", ["R·P", 9]], ["bbc", ["BBC"]], ["wfmu", ["WFMU"]], ["somafm", ["Soma"]],
]);

function stationColor(id: string, mark: string) {
  if (mark === "CBC") return 8;
  if (id === "fip") return 7;
  return [...id].reduce((h, c) => (31 * h + c.charCodeAt(0)) % palettes.length, 0);
}

function monogram(name: string) {
  const tokens = name.normalize().match(/[\p{L}\p{N}][\p{L}\p{M}\p{N}]*/gu) ?? [];
  const words = tokens.filter(word => !/^(?:radio|the|fm)$/i.test(word));
  if (!words.length) return tokens[0]?.toUpperCase() ?? "FM";
  // Keep call signs intact. Prefer initials to an arbitrary cut through a long word.
  const first = words[0];
  const length = Array.from(first).length;
  if (length <= 5 && (length > 1 || words.length === 1)) return first.toUpperCase();
  if (words.length === 1 && length <= 7) return first;
  const parts = words.length > 1 ? words : tokens.flatMap(word => word.split(/(?<=\p{Ll})(?=\p{Lu})/u));
  return parts.slice(0, 3).map(word => Array.from(word)[0]).join("").toUpperCase();
}

// SVG reports the unscaled text bounds in viewBox units, even after a font
// swap. Transforming the label does not resize the observed box.
let markObserver: ResizeObserver | undefined;
function fitMark(text: SVGTextElement | null) {
  if (!text || typeof ResizeObserver === "undefined") return;
  markObserver ??= new ResizeObserver(entries => {
    for (const { target, contentRect } of entries) {
      const svg = (target as SVGTextElement).ownerSVGElement;
      if (!svg || !contentRect.width) continue;
      const scale = Math.min(1, svg.viewBox.baseVal.width * 0.8 / contentRect.width);
      target.setAttribute("transform", `scale(${scale})`);
    }
  });
  markObserver.observe(text);
  return () => markObserver?.unobserve(text);
}

export function StationMark({ id, name, wide = false }: { id: string; name: string; wide?: boolean }) {
  const family = stationFamily(id);
  const identity = identities.get(id) ?? identities.get(family);
  const mark = identity?.[0] ?? monogram(features.get(id)?.title ?? name);
  const tone = identity?.[1] ?? stationColor(id, mark);
  const [background, color] = palettes[tone];
  const sleeve = family === "radio-paradise"
    ? "linear-gradient(155deg,#07172e,#305780 64%,#ffb271 64.5%,#842844)" : background;
  return (
    <span className="radio-mark" aria-hidden="true" style={{ color, background: sleeve }}>
      <svg viewBox={wide ? "-100 -50 200 100" : "-50 -50 100 100"} className="relative size-full" fill="currentColor">
        <text ref={fitMark} textAnchor="middle" x="-.025em" y=".35em" fontSize="40" fontWeight="850" letterSpacing="-.05em">{mark}</text>
      </svg>
    </span>
  );
}

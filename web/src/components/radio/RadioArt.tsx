import { useId } from "react";
import { artworkSwatches, markColors } from "@/lib/artworkColors";
import type { Motif } from "@/lib/radio/motifs";
import { rgbToHsl } from "@/lib/ultrablur";
import "./radio.css";

const defaultStripes = ["#ea4726", "#ff9351", "#ffd382", "#fde1b0", "#ee4d41", "#ca1b53", "#651c40"];
const repeat = (n: number, draw: (i: number) => React.ReactNode) => Array.from({ length: n }, (_, i) => draw(i));

// Preserve the light/dark structure of each illustration, even for single-ink
// logos. Use a second brand hue for highlights when one is available.
function sleeveTheme(colors?: string[]) {
  const [primary, secondary] = artworkSwatches(colors);
  if (!primary) return;
  const tone = (lightness: number, swatch = primary) => {
    const { h, s } = rgbToHsl(swatch.r, swatch.g, swatch.b);
    const saturation = swatch.neutral ? 0 : Math.max(35, Math.min(95, s * 100));
    return `hsl(${h} ${saturation}% ${lightness}%)`;
  };
  const highlight = secondary && !secondary.neutral ? secondary : primary;
  return {
    night: tone(10), dark: tone(21), mid: tone(34), base: tone(48),
    light: tone(64, highlight), bright: tone(76, highlight), paper: tone(94, highlight),
    accent: tone(60, highlight),
  };
}

// Original sleeve illustrations. No cross-origin artwork requests when browsing.
export function RadioArt({ motif, colors }: { motif: Motif; colors?: string[] }) {
  const id = useId();
  const theme = sleeveTheme(colors);
  const stripes = theme
    ? [theme.base, theme.light, theme.bright, theme.paper, theme.accent, theme.mid, theme.dark]
    : defaultStripes;
  const waves = theme ? [theme.base, theme.mid, theme.dark, theme.night] : ["#1e9089", "#006565", "#175661", "#0e384d"];
  return (
    <svg data-motif={motif} viewBox="0 0 600 380" preserveAspectRatio="xMidYMid slice" className="absolute inset-0 size-full" aria-hidden="true" fill="none">
      {motif === "groove" && <>
        <rect width="600" height="380" fill={theme?.dark ?? "#721f38"} />
        <g transform="rotate(-30 300 190)">
          {repeat(14, i => <path key={i} d="M-120 65H184C386 65 176 -186 414 -186H815"
            transform={`translate(0 ${i * 23})`} stroke={stripes[i % 7]} strokeWidth="24" />)}
          {repeat(8, i => <circle key={i} cx="510" cy="340" r={220 - i * 25} stroke={stripes[i % 7]} strokeWidth="26" />)}
        </g>
        <circle cx="510" cy="205" r="44" fill={theme?.night ?? "#321727"} /><circle cx="510" cy="205" r="6" fill={theme?.accent ?? "#f9bd68"} />
      </>}
      {motif === "orbit" && <>
        <defs>
          <radialGradient id={id} cx="65%" cy="60%" r="74%">
            <stop stopColor={theme?.bright ?? "#a0f6f1"} /><stop offset=".4" stopColor={theme?.mid ?? "#246f9c"} />
            <stop offset=".73" stopColor={theme?.dark ?? "#17315f"} /><stop offset="1" stopColor={theme?.night ?? "#0b122c"} />
          </radialGradient>
          <radialGradient id={`${id}-moon`} cx="24%" cy="85%" r="80%">
            <stop stopColor={theme?.night ?? "#0e1433"} /><stop offset=".85" stopColor={theme?.dark ?? "#172953"} /><stop offset="1" stopColor={theme?.paper ?? "#d7ffff"} />
          </radialGradient>
        </defs>
        <rect width="600" height="380" fill={`url(#${id})`} />
        <pattern id={`${id}-stars`} width="127" height="113" patternUnits="userSpaceOnUse" fill="white" opacity=".75">
          {repeat(14, i => <circle key={i} cx={i * 47 % 124 + 2} cy={(i * i * 17 + i) % 110 + 2} r={i === 3 ? 1.6 : .8} />)}
        </pattern>
        <rect width="600" height="380" fill={`url(#${id}-stars)`} />
        <g transform="rotate(-21 344 153)">
          <ellipse rx="274" ry="37" cx="344" cy="153" stroke={theme?.light ?? "#81d2f3"} strokeWidth="2" />
          <circle cx="344" cy="153" r="119" fill={`url(#${id}-moon)`} />
          {repeat(8, i => <path key={i} d={`M${70 - i * 6} 153a${274 + i * 6} ${37 + i * 1.5} 0 1 0 ${548 + i * 12} 0`}
            stroke={theme?.bright ?? "#afebff"} strokeWidth={i === 3 ? 4 : 1} opacity=".68" />)}
        </g>
        <circle cx="130" cy="71" r="9" fill={theme?.accent ?? "#fae2bb"} />
      </>}
      {motif === "amp" && <>
        <rect width="600" height="380" fill={theme?.night ?? "#28102e"} />
        <circle cx="352" cy="134" r="199" fill={theme?.base ?? "#e83932"} />
        <g fill={theme?.bright ?? "#ffc752"}>
          <path d="M37 0H173L93 93L151 74L-9 248L51 129L-8 151Z" />
          <path d="M611 79L443 246L516 220L412 384H529L581 183L534 200Z" />
        </g>
        <g transform="translate(250 221) rotate(-34)">
          <path fill={theme?.paper ?? "#ffe9bb"} d="M-71-123C-8-109 13-111 51-134Q100-164 174-124
            C194-112 181-97 159-98C72-104 62-44 103-28V28C68 52 106 82 133 83
            C153 84 154 103 130 110C67 130 30 81-32 129C-214 270-304-179-71-123Z" />
          <g fill={theme?.night ?? "#28102e"}>
            <path d="M-45-51Q21-57 69-85Q44-46 98-28V28Q40 61 96 96Q32 75-8 98L-45 79Z" />
            <rect x="-72" y="-46" width="16" height="92" rx="3" />
            <circle cx="-72" cy="68" r="10" /><circle cx="-104" cy="87" r="10" />
          </g>
          <rect x="64" y="-28" width="420" height="56" fill={theme?.night ?? "#28102e"} stroke={theme?.paper ?? "#ffe9bb"} strokeWidth="5" />
          <g fill={theme?.light ?? "#fa7950"}>
            {repeat(2, i => <rect key={i} x={i * 58 - 31} y="-38" width="20" height="76" rx="5" />)}
            {repeat(13, i => <rect key={i} x={84 + i * (19 + i)} y="-27" width="3" height="54" />)}
          </g>
          {repeat(6, i => <path key={i} d={`M-65 ${i * 8 - 20}H480`} stroke={theme?.paper ?? "#ffe9bb"} strokeWidth="1.4" />)}
        </g>
      </>}
      {motif === "tower" && <>
        <rect width="600" height="380" fill={theme?.bright ?? "#fbd160"} />
        <g transform="rotate(13 300 190)">{repeat(35, i => <path key={i}
          d={`M-140 ${92 + 9 * i} Q130 ${-115 + i * 14} 317 ${180 + 5 * i} T740 ${75 + i * 11}`}
          stroke={theme?.dark ?? "#183937"} strokeWidth={3 + i * .12} />)}</g>
        <circle cx="377" cy="155" r="115" fill={theme?.base ?? "#eb4b28"} />
        <g stroke={theme?.night ?? "#102f2e"} strokeWidth="7">
          <path d="M317 358 392 77 467 358M366 177h53M343 265h97M358 211l90 85M424 211l-87 85" />
          <circle cx="392" cy="77" r="9" fill={theme?.night ?? "#102f2e"} />
          {repeat(3, i => <path key={i} d={`M${369 - i * 16} ${54 - i * 16}a${32 + i * 22} ${32 + i * 22} 0 0 0 0 ${46 + i * 32}M${415 + i * 16} ${54 - i * 16}a${32 + i * 22} ${32 + i * 22} 0 0 1 0 ${46 + i * 32}`} />)}
        </g>
      </>}
      {motif === "dawn" && <>
        <linearGradient id={id} x2="0" y2="1"><stop stopColor={theme?.mid ?? "#77547a"} /><stop offset=".56" stopColor={theme?.light ?? "#ffaa6c"} /></linearGradient>
        <rect width="600" height="380" fill={`url(#${id})`} /><circle cx="352" cy="148" r="85" fill={theme?.paper ?? "#fff3ba"} />
        <path d="M0 94 125 178 302 117 510 215 600 156V380H0Z" fill={theme?.base ?? "#df6553"} />
        <path d="M0 219 173 152 285 220 540 112 600 154V380H0Z" fill={theme?.mid ?? "#9d4354"} />
        <path d="M0 113 259 210 420 231 600 165V380H0Z" fill={theme?.dark ?? "#543150"} />
        <path d="M0 245 240 275 600 192V380H0Z" fill={theme?.night ?? "#242439"} />
      </>}
      {motif === "keys" && <>
        <rect width="600" height="380" fill={theme?.night ?? "#291738"} />
        <circle cx="177" cy="80" r="150" fill={theme?.base ?? "#9c649e"} /><circle cx="392" cy="168" r="123" fill={theme?.accent ?? "#fbb567"} />
        <g transform="rotate(23 300 190)">{repeat(17, i => <g key={i} transform={`translate(${i * 48 - 82} ${186 - i * 4})`}>
          <rect width="43" height="385" rx="6" fill={theme?.paper ?? "#ffe8cf"} />
          {![2, 6].includes(i % 7) && <rect x="30" y="-5" width="27" height="115" rx="5" fill={theme?.night ?? "#251e35"} />}
        </g>)}</g>
      </>}
      {motif === "tide" && <>
        <rect width="600" height="380" fill={theme?.light ?? "#8ae0cb"} /><circle cx="378" cy="114" r="89" fill={theme?.paper ?? "#fff2a6"} />
        {repeat(16, i => <path key={i} d={`M-10 ${76 + i * 18} q120 ${115 - i * 11} 290 25t340 0v320H-10Z`}
          fill={waves[Math.floor(i / 4)]} stroke={theme?.bright ?? "#a0f1cc"} strokeWidth="2" />)}
      </>}
    </svg>
  );
}

const palettes = [
  ["#fc8435", "#16151a"], ["#eaeae5", "#15131b"], ["#2b4486", "#ffdd82"], ["#e4cded", "#30114f"],
  ["#225f43", "#e2ff99"], ["#ffc12f", "#14314f"], ["#075659", "#b8f9e0"], ["#e36376", "#391231"],
  ["#b13530", "#fff5dd"], ["#142e53", "#ffe0cd"], ["#fbabb9", "#461836"], ["#48337b", "#ffccb9"],
];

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

export function StationMark({ id, name, colors, wide = false }: { id: string; name: string; colors?: string[]; wide?: boolean }) {
  const mark = monogram(name);
  const tone = [...id].reduce((h, c) => (31 * h + c.charCodeAt(0)) % palettes.length, 0);
  const [background, color] = markColors(colors) ?? palettes[tone];
  return (
    <span className="radio-mark" aria-hidden="true" style={{ color, background }}>
      <svg viewBox={wide ? "-100 -50 200 100" : "-50 -50 100 100"} className="relative size-full" fill="currentColor">
        <text ref={fitMark} textAnchor="middle" x="-.025em" y=".35em" fontSize="40" fontWeight="850" letterSpacing="-.05em">{mark}</text>
      </svg>
    </span>
  );
}

// Station logos are often printed on black or white. Preserve coverage order
// within each group, but give the brand color priority over the paper.
export function artworkSwatches(colors?: readonly string[]) {
  const swatches = (colors ?? []).slice(0, 3)
    .filter(hex => typeof hex === "string" && /^#[0-9a-f]{6}$/i.test(hex))
    .map(hex => {
      const value = parseInt(hex.slice(1), 16);
      const r = value >> 16, g = (value >> 8) & 255, b = value & 255;
      const neutral = Math.max(r, g, b) - Math.min(r, g, b) < 36;
      return { hex, r, g, b, neutral };
    });
  return swatches.sort((a, b) => Number(a.neutral) - Number(b.neutral));
}

type Swatch = ReturnType<typeof artworkSwatches>[number];

function luminance({ r, g, b }: Swatch) {
  function linear(channel: number) {
    const x = channel / 255;
    return x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4;
  }
  return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
}

export function markColors(colors?: readonly string[]) {
  const [paper, ...inks] = artworkSwatches(colors);
  if (!paper) return;
  const bg = luminance(paper) + 0.05;
  const ink = inks.find(swatch => {
    const fg = luminance(swatch) + 0.05;
    return Math.max(bg / fg, fg / bg) >= 4.5;
  });
  return [paper.hex, ink?.hex ?? (bg / 0.05 > 1.05 / bg ? "#000000" : "#FFFFFF")] as const;
}

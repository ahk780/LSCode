// Draws every picture the Microsoft Store package, Store page, and LS Code Brand & Ad Kit need,
// from the precision geometric LS Code mark and studio artwork sources.
//
//   node packaging/store/make-icons.mjs <a folder whose node_modules has "sharp">
//
// Outputs:
//   packaging/store/assets/          Inside the MSIX package (tiles, taskbar and Start icons)
//   packaging/store/listing/images/  Uploaded on Partner Center (icon, posters, box art)
//   packaging/brand/                 SVGs + ready-to-post editorial brand & ad creatives

import { createRequire } from "node:module";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const brandDir = resolve(here, "../brand");
const sourcesDir = join(brandDir, "sources");
const from = resolve(process.argv[2] ?? process.cwd());
const sharp = createRequire(join(from, "package.json"))("sharp");

// Calibrated Carbon Studio + Architectural Bone + Signal Amber-Orange palette.
const BG_TOP = "#171920";
const BG_BOT = "#0E0F13";
const BG_SOLID = "#101115";
const BONE = "#F4F2EC";
const INK = "#151619";
const MUTED = "#9B9FA9";
const ACCENT = "#EE8B2E";
const ACCENT_LIGHT = "#C85A17";

// Precision geometric LS Code mark on a strict 64x64 grid (9u stroke, 6u channels):
// Architectural "L" + interlocking top-right frame + single signal amber-orange cursor node.
// Stays crisp from 16x16 taskbar icons up to 2160px posters.
const glyph = (fg = BONE, accent = ACCENT) =>
  `<path d="M13 13h9v29h14v9H13V13z" fill="${fg}"/>` +
  `<path d="M28 13h23v23h-9V22H28V13z" fill="${fg}"/>` +
  `<rect x="42" y="42" width="9" height="9" rx="1.5" fill="${accent}"/>`;

const badgeSvg = (size, rx = 14) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="${size}" height="${size}">
  <defs><linearGradient id="t" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="${BG_TOP}"/><stop offset="100%" stop-color="${BG_BOT}"/></linearGradient></defs>
  <rect width="64" height="64" rx="${rx}" fill="url(#t)"/>
  <rect x="0.75" y="0.75" width="62.5" height="62.5" rx="${rx - 0.75}" fill="none" stroke="rgba(255,255,255,0.12)" stroke-width="1.5"/>
  ${glyph(BONE, ACCENT)}
</svg>`;

const badgeFlatSvg = (size, rx = 14) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="${size}" height="${size}">
  <rect width="64" height="64" rx="${rx}" fill="${BG_SOLID}"/>
  <rect x="0.75" y="0.75" width="62.5" height="62.5" rx="${rx - 0.75}" fill="none" stroke="rgba(255,255,255,0.12)" stroke-width="1.5"/>
  ${glyph(BONE, ACCENT)}
</svg>`;

const centred = (w, h, part) => {
  const s = Math.round(Math.min(w, h) * part);
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}">
    <svg x="${Math.round((w - s) / 2)}" y="${Math.round((h - s) / 2)}" width="${s}" height="${s}" viewBox="0 0 64 64">
      <defs><linearGradient id="t" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="${BG_TOP}"/><stop offset="100%" stop-color="${BG_BOT}"/></linearGradient></defs>
      <rect width="64" height="64" rx="14" fill="url(#t)"/>
      <rect x="0.75" y="0.75" width="62.5" height="62.5" rx="13.25" fill="none" stroke="rgba(255,255,255,0.12)" stroke-width="1.5"/>
      ${glyph(BONE, ACCENT)}
    </svg>
  </svg>`;
};

const jobs = [];
const savePng = (baseDir, relPath, svg) => {
  const file = join(baseDir, relPath);
  mkdirSync(dirname(file), { recursive: true });
  jobs.push(sharp(Buffer.from(svg)).png({ compressionLevel: 9 }).toFile(file));
};

const saveText = (baseDir, relPath, content) => {
  const file = join(baseDir, relPath);
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, content, "utf8");
};

// 1. Inside the MSIX package. Windows picks the scale/targetsize that matches DPI.
const SCALES = [100, 125, 150, 200, 400];
for (const scale of SCALES) {
  const px = (n) => Math.round((n * scale) / 100);
  savePng(here, `assets/Square44x44Logo.scale-${scale}.png`, badgeSvg(px(44)));
  savePng(here, `assets/StoreLogo.scale-${scale}.png`, badgeSvg(px(50)));
  savePng(here, `assets/Square150x150Logo.scale-${scale}.png`, centred(px(150), px(150), 0.56));
  savePng(here, `assets/Wide310x150Logo.scale-${scale}.png`, centred(px(310), px(150), 0.56));
}
for (const size of [16, 20, 24, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256]) {
  // Small sizes use solid background for maximum crispness on taskbar.
  const svg = size <= 24 ? badgeFlatSvg(size, 14) : badgeSvg(size, 14);
  savePng(here, `assets/Square44x44Logo.targetsize-${size}.png`, svg);
  savePng(here, `assets/Square44x44Logo.targetsize-${size}_altform-unplated.png`, svg);
  savePng(here, `assets/Square44x44Logo.targetsize-${size}_altform-lightunplated.png`, svg);
}

// 2. Store listing app icons (1:1 tile).
savePng(here, "listing/images/app-icon-300x300.png", badgeSvg(300));
savePng(brandDir, "app-icon-1024x1024.png", badgeSvg(1024));

// 3. Standalone Vector Brand SVGs in packaging/brand/.
saveText(brandDir, "logo-mark.svg", `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64">${glyph(BONE, ACCENT)}</svg>\n`);
saveText(brandDir, "logo-mark-light.svg", `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64">${glyph(INK, ACCENT_LIGHT)}</svg>\n`);
saveText(brandDir, "logo-tile.svg", `${badgeSvg(256)}\n`);
saveText(
  brandDir,
  "wordmark-dark.svg",
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 280 64" width="280" height="64">
  <svg x="0" y="6" width="52" height="52" viewBox="0 0 64 64">${glyph(BONE, ACCENT)}</svg>
  <text x="68" y="43" font-family="Segoe UI Variable Display, Segoe UI, -apple-system, sans-serif" font-weight="600" font-size="36" letter-spacing="-1.2" fill="${BONE}">LS Code</text>
</svg>\n`,
);
saveText(
  brandDir,
  "wordmark-light.svg",
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 280 64" width="280" height="64">
  <svg x="0" y="6" width="52" height="52" viewBox="0 0 64 64">${glyph(INK, ACCENT_LIGHT)}</svg>
  <text x="68" y="43" font-family="Segoe UI Variable Display, Segoe UI, -apple-system, sans-serif" font-weight="600" font-size="36" letter-spacing="-1.2" fill="${INK}">LS Code</text>
</svg>\n`,
);

// Helper to composite crisp vector typography over real studio artwork.
async function compositePoster(bgFile, w, h, overlaySvg, outFile) {
  mkdirSync(dirname(outFile), { recursive: true });
  if (existsSync(bgFile)) {
    await sharp(bgFile)
      .resize(w, h, { fit: "cover", position: "center" })
      .composite([{ input: Buffer.from(overlaySvg), top: 0, left: 0 }])
      .png({ compressionLevel: 9 })
      .toFile(outFile);
  } else {
    const fallback = `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}"><rect width="${w}" height="${h}" fill="${BG_BOT}"/></svg>`;
    await sharp(Buffer.from(fallback))
      .composite([{ input: Buffer.from(overlaySvg), top: 0, left: 0 }])
      .png({ compressionLevel: 9 })
      .toFile(outFile);
  }
}

// 4. Vertical Store Posters (720x1080, 1440x2160) & 9:16 Vertical Story Ad (1080x1920).
const verticalOverlay = (w, h, tagline) => {
  const u = w / 100;
  const markSize = Math.round(16 * u);
  const mx = Math.round((w - markSize) / 2);
  const my = Math.round(h * 0.14);
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}">
    <defs>
      <linearGradient id="topVeil" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="rgba(12,13,16,0.72)"/>
        <stop offset="48%" stop-color="rgba(12,13,16,0.22)"/>
        <stop offset="100%" stop-color="rgba(12,13,16,0.18)"/>
      </linearGradient>
    </defs>
    <rect width="${w}" height="${h}" fill="url(#topVeil)"/>
    <svg x="${mx}" y="${my}" width="${markSize}" height="${markSize}" viewBox="0 0 64 64">${glyph(BONE, ACCENT)}</svg>
    <text x="${w / 2}" y="${my + markSize + Math.round(11 * u)}" text-anchor="middle" font-family="Segoe UI Variable Display, Segoe UI, sans-serif" font-weight="600" font-size="${10.2 * u}" letter-spacing="${-0.3 * u}" fill="${BONE}">LS Code</text>
    <text x="${w / 2}" y="${my + markSize + Math.round(18.5 * u)}" text-anchor="middle" font-family="Segoe UI, sans-serif" font-weight="400" font-size="${3.9 * u}" fill="${MUTED}">${tagline}</text>
    <text x="${w / 2}" y="${Math.round(h * 0.945)}" text-anchor="middle" font-family="Cascadia Code, Consolas, monospace" font-size="${2.5 * u}" letter-spacing="${0.35 * u}" fill="rgba(244,242,236,0.62)">LESSSTRICT.COM/LSCODE</text>
  </svg>`;
};

const posterBg = join(sourcesDir, "poster-bg.jpg");
const monolithBg = join(sourcesDir, "monolith-bg.jpg");
const workbenchBg = join(sourcesDir, "workbench-bg.jpg");

jobs.push(
  compositePoster(posterBg, 720, 1080, verticalOverlay(720, 1080, "Desktop &amp; terminal AI coding workbench"), join(here, "listing/images/poster-720x1080.png")),
  compositePoster(posterBg, 1440, 2160, verticalOverlay(1440, 2160, "Desktop &amp; terminal AI coding workbench"), join(here, "listing/images/poster-1440x2160.png")),
  compositePoster(posterBg, 1080, 1920, verticalOverlay(1080, 1920, "Built to ship real software."), join(brandDir, "ad-story-vertical.png")),
);

// 5. Square Box Art (1080x1080, 2160x2160) & Social Square Ad (1080x1080) on brushed titanium monolith.
const squareOverlay = (s) => {
  const u = s / 100;
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${s}" height="${s}">
    <defs>
      <linearGradient id="sqTop" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="rgba(12,13,16,0.78)"/>
        <stop offset="28%" stop-color="rgba(12,13,16,0.0)"/>
        <stop offset="72%" stop-color="rgba(12,13,16,0.0)"/>
        <stop offset="100%" stop-color="rgba(12,13,16,0.88)"/>
      </linearGradient>
    </defs>
    <rect width="${s}" height="${s}" fill="url(#sqTop)"/>
    <svg x="${6.5 * u}" y="${6.2 * u}" width="${6.2 * u}" height="${6.2 * u}" viewBox="0 0 64 64">${glyph(BONE, ACCENT)}</svg>
    <text x="${14.5 * u}" y="${10.7 * u}" font-family="Segoe UI Variable Display, Segoe UI, sans-serif" font-weight="600" font-size="${4.5 * u}" letter-spacing="${-0.14 * u}" fill="${BONE}">LS Code</text>
    <text x="${93.5 * u}" y="${10.2 * u}" text-anchor="end" font-family="Cascadia Code, Consolas, monospace" font-size="${2.1 * u}" letter-spacing="${0.22 * u}" fill="${MUTED}">BY LESSSTRICT</text>
    <text x="${6.5 * u}" y="${87.5 * u}" font-family="Segoe UI Variable Display, Segoe UI, sans-serif" font-weight="600" font-size="${5.2 * u}" letter-spacing="${-0.16 * u}" fill="${BONE}">Precision coding agent.</text>
    <text x="${6.5 * u}" y="${92.8 * u}" font-family="Segoe UI, sans-serif" font-weight="400" font-size="${2.8 * u}" fill="${MUTED}">Desktop window, terminal, diffs, browser &amp; autonomous Crews.</text>
  </svg>`;
};

jobs.push(
  compositePoster(monolithBg, 1080, 1080, squareOverlay(1080), join(here, "listing/images/box-art-1080x1080.png")),
  compositePoster(monolithBg, 2160, 2160, squareOverlay(2160), join(here, "listing/images/box-art-2160x2160.png")),
  compositePoster(monolithBg, 1080, 1080, squareOverlay(1080), join(brandDir, "ad-social-square.png")),
);

// 6. Wide 16:9 Editorial Brand Ad (1920x1080) & 1200x630 OpenGraph Card on walnut/keyboard studio shot.
const wideOverlay = (w, h) => {
  const u = w / 100;
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}">
    <defs>
      <linearGradient id="leftVeil" x1="0" y1="0" x2="1" y2="0">
        <stop offset="0%" stop-color="rgba(12,13,16,0.95)"/>
        <stop offset="44%" stop-color="rgba(12,13,16,0.84)"/>
        <stop offset="72%" stop-color="rgba(12,13,16,0.22)"/>
        <stop offset="100%" stop-color="rgba(12,13,16,0.12)"/>
      </linearGradient>
    </defs>
    <rect width="${w}" height="${h}" fill="url(#leftVeil)"/>
    <svg x="${5.8 * u}" y="${8.5 * u}" width="${4.2 * u}" height="${4.2 * u}" viewBox="0 0 64 64">${glyph(BONE, ACCENT)}</svg>
    <text x="${11.2 * u}" y="${11.6 * u}" font-family="Segoe UI Variable Display, Segoe UI, sans-serif" font-weight="600" font-size="${2.9 * u}" letter-spacing="${-0.08 * u}" fill="${BONE}">LS Code</text>
    <text x="${5.8 * u}" y="${25.5 * u}" font-family="Segoe UI Variable Display, Segoe UI, sans-serif" font-weight="600" font-size="${4.6 * u}" letter-spacing="${-0.16 * u}" fill="${BONE}">Built for engineers</text>
    <text x="${5.8 * u}" y="${31.2 * u}" font-family="Segoe UI Variable Display, Segoe UI, sans-serif" font-weight="600" font-size="${4.6 * u}" letter-spacing="${-0.16 * u}" fill="${BONE}">who ship.</text>
    <text x="${5.8 * u}" y="${36.8 * u}" font-family="Segoe UI, sans-serif" font-weight="400" font-size="${1.85 * u}" fill="#C2C6D0">Desktop workbench &amp; native terminal agent.</text>
    <text x="${5.8 * u}" y="${39.9 * u}" font-family="Segoe UI, sans-serif" font-weight="400" font-size="${1.85 * u}" fill="#C2C6D0">Live diffs, browser work, Crews, and your own models.</text>
    <rect x="${5.8 * u}" y="${44.5 * u}" width="${16.2 * u}" height="${3.8 * u}" rx="${0.5 * u}" fill="${ACCENT}"/>
    <text x="${13.9 * u}" y="${47.05 * u}" text-anchor="middle" font-family="Segoe UI, sans-serif" font-weight="600" font-size="${1.55 * u}" fill="${BG_BOT}">lessstrict.com/lscode</text>
  </svg>`;
};

jobs.push(
  compositePoster(workbenchBg, 1920, 1080, wideOverlay(1920, 1080), join(brandDir, "ad-hero-16x9.png")),
  compositePoster(workbenchBg, 1200, 630, wideOverlay(1200, 630), join(brandDir, "og-card-1200x630.png")),
);

await Promise.all(jobs);
console.log(`Wrote ${jobs.length} pictures + 5 brand SVGs.`);

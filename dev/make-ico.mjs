// Builds packaging/icon.ico, the icon inside lscode.exe and lscode-app.exe (shortcuts, the taskbar,
// search and the window's corner), from the pictures drawn for the Store package.
//   node dev/make-ico.mjs
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const sizes = [16, 20, 24, 32, 40, 48, 64, 96, 256];
const pictures = sizes.map((s) => readFileSync(join(root, "packaging/store/assets", `Square44x44Logo.targetsize-${s}_altform-unplated.png`)));

// An .ico is a list of entries followed by the pictures themselves; Windows reads PNG pictures as they are.
const head = Buffer.alloc(6 + 16 * sizes.length);
head.writeUInt16LE(0, 0);
head.writeUInt16LE(1, 2);
head.writeUInt16LE(sizes.length, 4);
let at = head.length;
sizes.forEach((s, i) => {
  const e = 6 + 16 * i;
  head.writeUInt8(s === 256 ? 0 : s, e);
  head.writeUInt8(s === 256 ? 0 : s, e + 1);
  head.writeUInt8(0, e + 2);
  head.writeUInt8(0, e + 3);
  head.writeUInt16LE(1, e + 4);
  head.writeUInt16LE(32, e + 6);
  head.writeUInt32LE(pictures[i].length, e + 8);
  head.writeUInt32LE(at, e + 12);
  at += pictures[i].length;
});
writeFileSync(join(root, "packaging/icon.ico"), Buffer.concat([head, ...pictures]));
console.log(`packaging/icon.ico: ${sizes.length} sizes, ${at} bytes`);

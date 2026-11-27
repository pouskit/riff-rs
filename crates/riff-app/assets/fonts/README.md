# Embedded fonts: regenerating the files

The five `.ttf` files in this directory are subsets of two Google variable fonts. No subsetting tool is in the repository: the procedure below rebuilds them. Licenses are in `OFL-GoogleSans.txt` and `LICENSE-MaterialSymbols-Apache-2.0.txt`, attribution in `NOTICE.md`.

## Sources

Sizes and contents were re-verified on GitHub on November 17, 2026 (identical sizes, upstream hashes not recomputed). Sources carry no version number: the SHA-256 hash is the only exact reference.

| Source file | URL | Size | SHA-256 |
|---|---|---|---|
| `GS.ttf` (Google Sans, axes `GRAD` -50..200, `opsz` 17..18, `wght` 400..700) | `https://raw.githubusercontent.com/google/fonts/main/ofl/googlesans/GoogleSans%5BGRAD,opsz,wght%5D.ttf` | 4,974,940 | `d0a87d835a944b8b40d0e82a5651bb59ab97b936a2aeed5946eb57e7b2a3a90a` |
| `MS.ttf` (Material Symbols Outlined, variable `FILL`, `GRAD`, `opsz`, `wght`) | `https://raw.githubusercontent.com/google/material-design-icons/master/variablefont/MaterialSymbolsOutlined%5BFILL,GRAD,opsz,wght%5D.ttf` | 10,744,832 | `f7837ba8573d9a7a74931618ced8307bc81f96d49af296bf6c8052c772ed5282` |
| `MS.codepoints` (icon name, code point) | same folder, `.codepoints` extension | 79,421 | `a7404d9e5a1b63f496cf05ace45d386075886b5a7f123fba9f29527cb6006fde` |

## Tool

Node.js 26.12.0 and the npm package `subset-font` 2.9.0 (HarfBuzz WebAssembly via `harfbuzzjs` 1.6.4, permissive licenses). Install in a working directory outside the repository:

```
npm init -y
npm install subset-font@2.9.0
```

## Procedure

Place `GS.ttf`, `MS.ttf`, and `MS.codepoints` in `../dl/` (relative to the script), save the script as `build.mjs` alongside `node_modules`, then run `node build.mjs <output directory>`.

```js
import subsetFont from 'subset-font';
import fs from 'fs';
const dl = '../dl/', out = process.argv[2];
fs.mkdirSync(out, { recursive: true });

// Google Sans: one static instance per weight; Latin, Greek, and Cyrillic subsets.
const ranges = [
  [0x20, 0x7e], [0xa0, 0x24f], [0x300, 0x36f], [0x370, 0x3ff], [0x400, 0x52f], [0x1e00, 0x1eff],
  [0x2000, 0x206f], [0x20a0, 0x20bf], [0x2190, 0x2193], [0x2212, 0x2212], [0x2022, 0x2022],
  [0x2026, 0x2026], [0x2116, 0x2116], [0x2122, 0x2122],
];
const chars = [];
for (const [a, b] of ranges) for (let c = a; c <= b; c++) chars.push(String.fromCodePoint(c));
const latin = chars.join('');
const gs = fs.readFileSync(dl + 'GS.ttf');
for (const [w, n] of [[400, 'Regular'], [500, 'Medium'], [600, 'SemiBold'], [700, 'Bold']]) {
  const b = await subsetFont(gs, latin, { targetFormat: 'truetype', variationAxes: { wght: w, opsz: 18, GRAD: 0 } });
  fs.writeFileSync(`${out}/GoogleSans-${n}.ttf`, b);
}

// Material Symbols: the only glyph Riff displays, `discover_tune` (index.html:504), FILL 0.
const codepoints = new Map(fs.readFileSync(dl + 'MS.codepoints', 'utf8').split('\n').filter(Boolean).map((l) => l.split(' ')));
const icons = ['discover_tune'].map((name) => String.fromCodePoint(parseInt(codepoints.get(name), 16))).join('');
const ms = fs.readFileSync(dl + 'MS.ttf');
const outlined = await subsetFont(ms, icons, { targetFormat: 'truetype', variationAxes: { FILL: 0, wght: 400, opsz: 24, GRAD: 0 } });
fs.writeFileSync(`${out}/MaterialSymbols-Outlined.ttf`, outlined);
```

Google Sans Unicode ranges: U+0020-007E (Basic Latin), U+00A0-024F (Latin-1 and Latin Extended-A/B), U+0300-036F (Combining Diacritical Marks), U+0370-03FF (Greek), U+0400-052F (Cyrillic and Supplement), U+1E00-1EFF (Latin Extended Additional), U+2000-206F (General Punctuation), U+20A0-20BF (Currency Symbols), U+2190-2193 (Arrows), U+2212 (Minus Sign), U+2022 (Bullet), U+2026 (Horizontal Ellipsis), U+2116 (Numero Sign), U+2122 (Trade Mark Sign). Fixed axes: `opsz` 18, `GRAD` 0, `wght` 400, 500, 600, or 700 depending on file.

## Expected output

With the sources above, the output is byte-for-byte identical to the files in the repository (verified by SHA-256, including with the script above for `MaterialSymbols-Outlined.ttf`).

| File | SHA-256 |
|---|---|
| `GoogleSans-Regular.ttf` | `be41a1023de20cee8aa6ab51eed9b61890aa14cf72f6edd3d5ad584bb2e66c9f` |
| `GoogleSans-Medium.ttf` | `bc8bf0b97e4de2d7704cf5c4f229bd47d58762328ccf83caaeb32d34d653bfea` |
| `GoogleSans-SemiBold.ttf` | `497d1cdecc2537544ca8f76792b07dc6a33f0244eed2d37f972a4ef46cf8079e` |
| `GoogleSans-Bold.ttf` | `617211156219457dba672e044230804a7b9846af336a55a5ce6e760c53fc615b` |
| `MaterialSymbols-Outlined.ttf` | `f22c507e2158c107fd21a7a4030f0e53f99da15fd9b67a268691970260984814` |

To add a Material Symbols icon, add its name to the `['discover_tune']` array (names are in `MS.codepoints`) and add its code point to `theme::icons`. Riff only uses one: all other icons are SVGs (`../icons/`).

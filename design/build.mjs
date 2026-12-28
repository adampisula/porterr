// Inlines fonts into one shareable file: node design/build.mjs <node_modules with the @fontsource packages>
import { readFileSync as read, writeFileSync } from 'node:fs';
import { join, dirname } from 'node:path';
const here = new URL('.', import.meta.url);
const mods = process.argv[2];
const sheets = [
  '@fontsource/barlow/400', '@fontsource/barlow/500', '@fontsource/barlow/600',
  '@fontsource/barlow-condensed/600', '@fontsource/barlow-condensed/700',
  '@fontsource-variable/literata/wght', '@fontsource-variable/figtree/wght',
  '@fontsource-variable/hanken-grotesk/wght', '@fontsource/commit-mono/400',
];
const faces = sheets.flatMap((s) => {
  const file = join(mods, `${s}.css`);
  return (read(file, 'utf8').match(/@font-face\s*\{[^}]*\}/g) ?? [])
    .filter((f) => !/url\([^)]*(cyrillic|greek|vietnamese|math|symbols)/.test(f))
    .map((f) => f.replace(/src:[^;]*;/, () => {
      const url = f.match(/url\(([^)]*\.woff2)\)/)[1];
      return `src:url(data:font/woff2;base64,${read(join(dirname(file), url)).toString('base64')}) format('woff2');`;
    }));
});
const out = read(new URL('board.src.html', here), 'utf8').replace('/*FONTS*/', () => faces.join('\n'));
writeFileSync(new URL('board.html', here), out);
console.log(`design/board.html ${(out.length / 1024).toFixed(0)} KB, ${faces.length} font faces`);

// Collects the license texts the installer has to carry into build/licenses/, which the app's About
// page opens: this app's own license, and the notices of everything it's built from or bundled with.
// The list comes from Cargo, so it always matches what was built. The Java runtime brings its own
// notices, in runtime/legal.
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const root = path.dirname(__dirname);
const out = path.join(root, 'build', 'licenses');
const read = (f) => fs.readFileSync(f, 'utf8').replace(/^\uFEFF/, '').replace(/\r\n/g, '\n').trim();
const spoolVersion = read(path.join(__dirname, 'spool-version.txt'));

// These packages name a license but leave its text out, so it's taken from a sibling by the same
// authors or from another package under the same license.
const TEXT_FROM = {
  'alloc-stdlib': 'alloc-no-stdlib',
  selectors: 'cssparser',
  'tauri-plugin': 'tauri',
};
const MIT = `Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.`;

/** The packages compiled into the two programs, without build tools and test helpers. */
function rustPackages() {
  const meta = JSON.parse(
    execFileSync(
      'cargo',
      ['metadata', '--format-version', '1', '--locked', '--filter-platform', 'x86_64-pc-windows-msvc'],
      { cwd: root, maxBuffer: 256 * 1024 * 1024, stdio: ['ignore', 'pipe', 'inherit'] },
    ),
  );
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const seen = new Set();
  const queue = [...meta.workspace_members];
  while (queue.length) {
    const id = queue.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    for (const d of nodes.get(id).deps) {
      if (d.dep_kinds.some((k) => k.kind === null)) queue.push(d.pkg);
    }
  }
  return meta.packages
    .filter((p) => p.source && seen.has(p.id))
    .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
}

function ownTexts(pkg) {
  const dir = path.dirname(pkg.manifest_path);
  return fs
    .readdirSync(dir, { withFileTypes: true })
    .filter((f) => f.isFile() && /^(licen[cs]e|copying|notice|unlicense|copyright)/i.test(f.name))
    .map((f) => read(path.join(dir, f.name)))
    .filter(Boolean);
}

function texts(pkg, all) {
  const own = ownTexts(pkg);
  if (own.length) return own;
  const sibling = all.find((p) => p.name === TEXT_FROM[pkg.name]);
  if (sibling) return ownTexts(sibling);
  if (pkg.license === 'MIT') {
    return [`Copyright (c) ${pkg.authors.join(', ') || `the ${pkg.name} authors`}\n\n${MIT}`];
  }
  throw new Error(`${pkg.name} ${pkg.version} (${pkg.license}) has no license text: add it to TEXT_FROM`);
}

async function download(url) {
  const r = await fetch(url);
  if (!r.ok) throw new Error(`${url}: ${r.status}`);
  return (await r.text()).trim();
}

(async () => {
  const packages = rustPackages();
  const spoolNotices = await download(
    `https://raw.githubusercontent.com/getknit/knit-spool/v${spoolVersion}/THIRD-PARTY-NOTICES.md`,
  );

  // Many packages share one text, so each text appears once, under the packages it covers.
  const byText = new Map();
  for (const p of packages) {
    for (const t of texts(p, packages)) {
      if (!byText.has(t)) byText.set(t, []);
      byText.get(t).push(`${p.name} ${p.version}`);
    }
  }

  const line = '='.repeat(80);
  const doc = [
    'THIRD-PARTY NOTICES',
    '',
    'Knit Spool for Windows includes the software below. Thank you to everyone who made it.',
    '',
    line,
    `KNIT SPOOL ${spoolVersion}`,
    line,
    '',
    'Included unmodified, under the GNU Affero General Public License, version 3 or later (see',
    'LICENSE.txt). Copyright (C) 2026 Jeffrey Walter Mixon.',
    `Source code: https://github.com/getknit/knit-spool/tree/v${spoolVersion}`,
    '',
    'Its own third-party notices:',
    '',
    spoolNotices,
    '',
    line,
    'JAVA RUNTIME (ECLIPSE TEMURIN 21)',
    line,
    '',
    'OpenJDK, under the GNU General Public License, version 2, with the Classpath Exception. Its',
    'licenses are in the runtime\\legal folder where this app is installed, and the exact version is in',
    'runtime\\release.',
    'Source code: https://github.com/adoptium/temurin21-binaries/releases (the "sources" file of the',
    'same version)',
    '',
    line,
    'MICROSOFT EDGE WEBVIEW2 LOADER',
    line,
    '',
    read(path.join(__dirname, 'licenses', 'webview2-loader.txt')),
    '',
    line,
    'RUST PACKAGES',
    line,
    '',
    "Source code for each one is at https://crates.io/crates/<name>/<version>. The Rust standard library's",
    'notices are in rust-standard-library.html, beside this file.',
    '',
    ...packages.map((p) => `${p.name} ${p.version}: ${p.license}`),
    '',
    ...[...byText].flatMap(([text, names]) => ['-'.repeat(80), names.join(', '), '-'.repeat(80), '', text, '']),
  ].join('\n');

  fs.rmSync(out, { recursive: true, force: true });
  fs.mkdirSync(out, { recursive: true });
  // Windows line endings and a byte order mark, so every version of Notepad shows them properly.
  const save = (name, text) => fs.writeFileSync(path.join(out, name), `\uFEFF${text.replace(/\n/g, '\r\n')}\r\n`);
  save('LICENSE.txt', read(path.join(root, 'LICENSE')));
  save('THIRD-PARTY-NOTICES.txt', doc);
  const sysroot = execFileSync('rustc', ['--print', 'sysroot'], { encoding: 'utf8' }).trim();
  fs.copyFileSync(
    path.join(sysroot, 'share', 'doc', 'rust', 'COPYRIGHT-library.html'),
    path.join(out, 'rust-standard-library.html'),
  );
  console.log(`license notices for ${packages.length} Rust packages, ${byText.size} different texts`);
})().catch((e) => {
  console.error(e.message);
  process.exit(1);
});

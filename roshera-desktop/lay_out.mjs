// Lay the installed app out in one folder, from parts that are already built:
//
//   node lay_out.mjs --app <roshera.exe> --server <server exe> --screens <folder> --node <node.exe> --out <folder>
//
//   roshera.exe  roshera-server.exe  ui/  node/node.exe  roshera-mcp/dist/index.js  licences/
//
// The agent's tools are packed into one file, so nobody needs npm. Nothing is
// taken from the machine silently: a missing part stops the run.
import { spawnSync } from 'node:child_process';
import { copyFileSync, cpSync, existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const names = ['app', 'server', 'screens', 'node', 'out'];
const { values } = parseArgs({ options: Object.fromEntries(names.map((n) => [n, { type: 'string' }])) });

function stop(why) {
  console.error(`the app was not laid out: ${why}`);
  process.exit(1);
}

const at = {};
for (const name of names) {
  if (!values[name]) stop(`--${name} is missing`);
  at[name] = path.resolve(values[name]);
}
for (const name of ['app', 'server', 'node']) {
  if (!existsSync(at[name]) || !statSync(at[name]).isFile()) stop(`--${name} ${at[name]} is not a file`);
}
if (!existsSync(path.join(at.screens, 'index.html'))) stop(`--screens ${at.screens} has no index.html`);
if (existsSync(at.out) && readdirSync(at.out).length > 0) stop(`--out ${at.out} is not empty`);

// The packed tools are written for this Node and later.
const said = spawnSync(at.node, ['--version'], { encoding: 'utf8' });
const major = Number(/^v(\d+)\./.exec(said.stdout ?? '')?.[1]);
if (!(major >= 22)) stop(`${at.node} answered ${JSON.stringify(said.stdout)}, and version 22 or later is needed`);

/** The licence file a folder carries, whatever its name is. */
function licenceIn(folder) {
  const name = readdirSync(folder).find((f) => /^(licen[sc]e|copying)(\.|$)/i.test(f));
  return name && path.join(folder, name);
}

const nodeLicence = licenceIn(path.dirname(at.node));
if (!nodeLicence) stop(`no licence file beside ${at.node}; Node may only be passed on with it`);

/** Pack the agent's tools and say which packages went in. */
async function packTools(outDir) {
  const vite = path.join(repo, 'roshera-app', 'node_modules', 'vite', 'dist', 'node', 'index.js');
  if (!existsSync(vite)) stop('roshera-app/node_modules has no vite: run npm ci there first');
  const { build } = await import(pathToFileURL(vite));
  const root = path.join(repo, 'roshera-mcp');
  const made = await build({
    root, configFile: false, logLevel: 'warn', publicDir: false,
    ssr: { noExternal: true, target: 'node' },
    build: {
      ssr: 'src/index.ts', target: 'node22', outDir, emptyOutDir: true, minify: false,
      rollupOptions: { output: { format: 'es', entryFileNames: 'index.js', codeSplitting: false } },
    },
  });
  const files = made.output;
  if (files.length !== 1) stop(`the tools packed into ${files.length} files, not one`);
  const left = files[0].imports.filter((i) => !i.startsWith('node:'));
  if (left.length > 0) stop(`the packed tools still ask for ${left.join(', ')}`);
  const packages = new Map();
  for (const id of files[0].moduleIds) {
    const m = /^(.*[\\/]node_modules[\\/]((?:@[^\\/]+[\\/])?[^\\/]+))[\\/]/.exec(id);
    if (m) packages.set(m[1].replace(/^\0/, ''), m[2].replaceAll('\\', '/'));
  }
  if (packages.size === 0) stop('no package was found in the packed tools, so their licences cannot be listed');
  return packages;
}

mkdirSync(path.join(at.out, 'node'), { recursive: true });
mkdirSync(path.join(at.out, 'licences'));
copyFileSync(at.app, path.join(at.out, 'roshera.exe'));
copyFileSync(at.server, path.join(at.out, 'roshera-server.exe'));
cpSync(at.screens, path.join(at.out, 'ui'), { recursive: true });
copyFileSync(at.node, path.join(at.out, 'node', 'node.exe'));

const packages = await packTools(path.join(at.out, 'roshera-mcp', 'dist'));
// The packed file uses `import`, which Node reads from the nearest package.json.
writeFileSync(path.join(at.out, 'roshera-mcp', 'package.json'), '{ "name": "roshera-mcp", "private": true, "type": "module" }\n');

const texts = [];
for (const [folder, name] of [...packages].sort((a, b) => a[1].localeCompare(b[1]))) {
  const about = JSON.parse(readFileSync(path.join(folder, 'package.json'), 'utf8'));
  const file = licenceIn(folder);
  if (!file) stop(`${name} carries no licence file (it says ${about.license})`);
  texts.push(`${name} ${about.version} (${about.license})\n\n${readFileSync(file, 'utf8').trim()}\n`);
}
writeFileSync(path.join(at.out, 'licences', 'agent-tools.txt'), texts.join(`\n${'-'.repeat(72)}\n\n`));
copyFileSync(nodeLicence, path.join(at.out, 'licences', 'node.txt'));
copyFileSync(path.join(repo, 'LICENSE'), path.join(at.out, 'licences', 'roshera.txt'));
copyFileSync(path.join(repo, 'THIRD-PARTY-NOTICES.md'), path.join(at.out, 'licences', 'third-party.md'));

console.log(`laid out in ${at.out}: ${packages.size} packages in the agent's tools`);

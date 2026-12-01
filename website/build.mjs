// roshera.tech -- build the site from Markdown into static HTML.
//
// Every page is a Markdown file in content/pages (or a post in content/blog)
// with a small front matter block. The build writes, into dist/:
//   - one HTML page per file (clean URL: /drawings -> dist/drawings/index.html)
//   - the same page as Markdown (/drawings.md), for AI agents and crawlers
//   - llms.txt (an index for language models) and llms-full.txt (everything)
//   - sitemap.xml, rss.xml (the blog), robots.txt (AI crawlers welcome)
//   - schema.org JSON-LD in every page
// Run: npm run build   (Vercel runs the same; see vercel.json)

import { readFileSync, writeFileSync, mkdirSync, readdirSync, cpSync, rmSync, existsSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
import { marked } from 'marked'

const ROOT = dirname(fileURLToPath(import.meta.url))
const OUT = join(ROOT, 'dist')
const SITE = 'https://roshera.tech'
const EMAIL = 'info@roshera.tech'
const NAME = 'Roshera'
const TAGLINE = 'A geometry kernel whose parts and drawings check their own numbers.'

// ── Content ──────────────────────────────────────────────────────────────

/** Parse `---\nkey: value\n---\nbody` front matter. */
function parse(file) {
  const raw = readFileSync(file, 'utf8').replace(/\r\n/g, '\n')
  const m = raw.match(/^---\n([\s\S]*?)\n---\n([\s\S]*)$/)
  if (!m) throw new Error(`${file}: missing front matter`)
  const meta = {}
  for (const line of m[1].split('\n')) {
    const i = line.indexOf(':')
    if (i > 0) meta[line.slice(0, i).trim()] = line.slice(i + 1).trim()
  }
  for (const key of ['title', 'description']) {
    if (!meta[key]) throw new Error(`${file}: front matter needs "${key}"`)
  }
  return { meta, body: m[2].trim() }
}

const read = (dir) =>
  readdirSync(join(ROOT, 'content', dir))
    .filter((f) => f.endsWith('.md'))
    .map((f) => ({ slug: f.replace(/\.md$/, ''), ...parse(join(ROOT, 'content', dir, f)) }))

const pages = read('pages').map((p) => ({ ...p, path: p.meta.path ?? `/${p.slug}` }))
const posts = read('blog')
  .map((p) => ({ ...p, path: `/blog/${p.slug}` }))
  .sort((a, b) => (a.meta.date < b.meta.date ? 1 : -1))
for (const p of posts) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(p.meta.date ?? '')) throw new Error(`blog/${p.slug}: date must be YYYY-MM-DD`)
}

// ── Templates ────────────────────────────────────────────────────────────

const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;')

const NAV = [
  ['/step-to-drawing', 'STEP to drawing'],
  ['/why', 'Why Roshera'],
  ['/engineering', 'Engineering'],
  ['/ai-labs', 'AI labs'],
  ['/drawings', 'Drawings'],
  ['/kernel', 'Kernel'],
  ['/fields', 'Simulation'],
  ['/blog', 'Blog'],
  ['/contact', 'Contact'],
]

function head({ title, description, path, jsonld, type = 'website' }) {
  const url = SITE + (path === '/' ? '' : path)
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>${esc(title)}</title>
<meta name="description" content="${esc(description)}">
<link rel="canonical" href="${url}">
<link rel="alternate" type="text/markdown" href="${path === '/' ? '/index.md' : path + '.md'}" title="This page as Markdown">
<link rel="alternate" type="application/rss+xml" href="/rss.xml" title="${NAME} blog">
<link rel="icon" type="image/png" href="/logo.png">
<meta property="og:type" content="${type}">
<meta property="og:title" content="${esc(title)}">
<meta property="og:description" content="${esc(description)}">
<meta property="og:url" content="${url}">
<meta property="og:image" content="${SITE}/og-card.png">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:image:alt" content="Roshera: describe the part, get a verified model. An aircraft with a blue flow wake, and checks for every dimension, ISO 286 fits, datums and the exact distance field.">
<meta property="og:site_name" content="${NAME}">
<meta name="twitter:card" content="summary_large_image">
<meta name="twitter:image" content="${SITE}/og-card.png">
<meta name="theme-color" content="#f7f7f5">
<script>document.documentElement.className='js'</script>
<link rel="preconnect" href="https://fonts.googleapis.com">
<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Geist:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500&display=swap">
<link rel="stylesheet" href="/site.css">
<script>window.va = window.va || function () { (window.vaq = window.vaq || []).push(arguments); };</script>
<script defer src="/_vercel/insights/script.js"></script>
<script type="application/ld+json">${JSON.stringify(jsonld)}</script>
</head>`
}

const ORG = {
  '@type': 'Organization',
  name: NAME,
  url: SITE,
  email: EMAIL,
  logo: `${SITE}/logo.png`,
}

function header(current) {
  const links = NAV.map(
    ([href, label]) => `<a href="${href}"${current === href || current.startsWith(href + '/') ? ' aria-current="page"' : ''}>${label}</a>`,
  ).join('')
  return `<a class="skip" href="#main">Skip to content</a>
<header class="bar"><div class="wrap bar-in">
  <a class="brand" href="/"><img src="/logo.png" alt="" width="26" height="26">${NAME}</a>
  ${MENU_BUTTON}
  <nav class="mono" aria-label="Main">${links}</nav>
</div></header>`
}

// On phones the links fold behind one button; it toggles the nearest header or
// front door. Works without site.js, so every page gets it.
const MENU_BUTTON = `<button class="menu-btn mono" type="button" aria-expanded="false" onclick="var o=this.parentElement.classList.toggle('open');this.setAttribute('aria-expanded',o)">Menu</button>`

const footer = () => `<footer class="foot"><div class="wrap foot-in">
  <div><a class="brand" href="/"><img src="/logo.png" alt="" width="22" height="22">${NAME}</a><p>${esc(TAGLINE)}</p></div>
  <div class="mono"><span>Contact</span><a href="mailto:${EMAIL}">${EMAIL}</a></div>
  <div class="mono"><span>Product</span><a href="/step-to-drawing">STEP to drawing</a> · <a href="/drawings">Drawings</a> · <a href="/kernel">Kernel</a> · <a href="/fields">Fields &amp; simulation</a> · <a href="/agents">Agents</a></div>
  <div class="mono"><span>For machines</span><a href="/llms.txt">llms.txt</a> · <a href="/sitemap.xml">sitemap</a> · <a href="/rss.xml">rss</a></div>
</div></footer>`

function page({ title, description, path, html, jsonld, type, wide }) {
  return `${head({ title, description, path, jsonld, type })}
<body>
${header(path)}
<main id="main" class="wrap ${wide ? '' : 'prose'}">
${html}
</main>
${footer()}
<script src="/site.js" defer></script>
</body>
</html>
`
}

// ── Home sections ────────────────────────────────────────────────────────

// STEP to drawing: the first product. One real recording, cut into the six
// steps of the workflow; the times are where each step starts in the video.
const S2D_STEPS = [
  [0, 'Import', 'The STEP file is read as exact B-Rep and certified sound first.'],
  [7.4, 'Draw', 'One click: views, dimensions, hole table and title block on A3.'],
  [13.5, 'Edit on the sheet', 'Drag a callout, set ±0.2 on a length. Each edit can be undone.'],
  [24.3, 'Check', 'The kernel lists what the sheet leaves out; an engineer signs for it.'],
  [33.5, 'Approve', 'Material, author, approver. The status turns to approved.'],
  [44, 'Export', 'PDF for the shop floor, DXF for other CAD tools.'],
]
const RECORDING_ALT =
  'Screen recording of Roshera: a STEP file of a machined heatsink is imported and certified sound, a dimensioned A3 drawing is generated, a callout is moved and a tolerance set on the sheet, two left-off dimensions are signed off, the drawing is approved and the PDF and DXF export menu is opened.'
const recording = () => `<div class="rec" data-rec>
<figure class="screen"><div class="chrome"><i></i><i></i><i></i><span class="mono">Roshera · real time, not sped up</span></div>
<video muted playsinline loop controls preload="none" poster="/video/step-to-drawing.jpg" width="1280" height="720" aria-label="${esc(RECORDING_ALT)}"><source src="/video/step-to-drawing.mp4" type="video/mp4"></video></figure>
<ol class="rec-steps">${S2D_STEPS.map(([t, title, text], i) => `<li><button type="button" data-t="${t}"${i === 0 ? ' aria-current="step"' : ''}><span class="mono">${String(i + 1).padStart(2, '0')}</span><b>${title}</b><em>${text}</em></button></li>`).join('')}</ol>
</div>`
const VIDEO_LD = {
  '@type': 'VideoObject',
  name: 'A STEP file becomes a production drawing in Roshera',
  description: RECORDING_ALT,
  thumbnailUrl: `${SITE}/video/step-to-drawing.jpg`,
  contentUrl: `${SITE}/video/step-to-drawing.mp4`,
  uploadDate: '2026-11-25',
  duration: 'PT47S',
}

const BEFORE = [
  'Import the STEP and hope the solid came through whole',
  'Place every view, pick every edge, type every value',
  'Check every number against the model by eye',
  'A missed feature is found by the machinist',
  'The part changes; the sheet quietly goes stale',
]
const AFTER = [
  'The import certifies the solid, or refuses with the reason',
  'Views, dimensions, hole table and title block from the exact geometry',
  'Every printed value re-measured on the solid by the kernel',
  'What the sheet leaves out is listed until dimensioned or signed for',
  'A sheet that disagrees with its part cannot be released',
]
const S2D = `<section class="s2d reveal" id="step-to-drawing" aria-labelledby="s2d-h">
<div class="s2d-head"><div class="mono kicker">STEP to drawing · the first product</div>
<h2 id="s2d-h">A customer STEP file in. <span>A production drawing out.</span></h2>
<p>The drafting takes seconds. Your engineer's time goes on review: minutes, not the hours a drawing takes by hand.</p></div>
${recording()}
<div class="swap">
<div class="swap-col" data-kind="before"><h3><span class="mono">By hand</span>Hours of a skilled person's day</h3><ul>${BEFORE.map((t) => `<li><i aria-hidden="true">✕</i>${t}</li>`).join('')}</ul></div>
<div class="swap-col" data-kind="after"><h3><span class="mono">With Roshera</span>Seconds of drafting, minutes of review</h3><ul>${AFTER.map((t) => `<li><i aria-hidden="true">✓</i>${t}</li>`).join('')}</ul></div>
</div>
<div class="facts"><div><b>about 0.5 s</b><span>from the click to this dimensioned sheet</span></div><div><b>4 views · 34 dims</b><span>and an 8-row hole table, on A3 at 1:1</span></div><div><b>2 flagged</b><span>dimensions the sheet left off, signed for by name</span></div></div>
<div class="s2d-foot"><div class="btns"><a class="btn" href="mailto:${EMAIL}?subject=Roshera%20STEP%20to%20drawing%20pilot">Send us a STEP file</a><a class="btn ghost" href="/drawings/heatsink-top.pdf">Open the PDF it made</a><a class="go-link" href="/step-to-drawing">How it works, and what it does not do yet →</a></div>
<p class="fine">The part is a public-domain test model: "Heatsink, top" from the NIST D2MI mechanical reference dataset. NIST does not endorse Roshera. The numbers are from this recording.</p></div>
</section>`

// The whole loop. "today" ships now; "building" is in development and says so.
const STAGES = [
  ['Describe', 'Words, a spec or a STEP file', 'today'],
  ['Build', 'Native B-Rep, recorded as history', 'today'],
  ['Certify', 'Sound solid, with the measurements', 'today'],
  ['Draw', 'Production drawing, re-measured', 'today'],
  ['Mesh', 'Meshes traced to their faces', 'building'],
  ['Simulate', 'Stress, heat, flow on the real part', 'building'],
  ['Improve', 'Results feed the next design step', 'building'],
]
const PIPELINE = `<section class="pipe reveal" aria-label="The design loop">
<div class="mono kicker">The whole loop, one engine</div>
<ol data-pipeline>${STAGES.map(([t, d, s], i) => `<li data-state="${s}"><span class="mono">${String(i + 1).padStart(2, '0')} · ${s === 'today' ? 'today' : 'building now'}</span><b>${t}</b><em>${d}</em></li>`).join('')}</ol>
</section>`

const DOORS = `<section class="doors reveal" aria-label="Who Roshera is for">
<a class="door-card" href="/engineering"><span class="mono kicker">For engineering teams</span><b>Production drawings you can release without re-checking every number.</b><em>STEP in, certified drawing out. Fits, hole tables, GD&amp;T, profile tables; a sheet that refuses release when it disagrees with the part.</em><span class="go-link">Start a pilot →</span></a>
<a class="door-card" href="/ai-labs"><span class="mono kicker">For AI labs and agent builders</span><b>A geometry environment with verifiable rewards.</b><em>Every action returns a machine-checkable certificate. Evals graded by the kernel, not by a judge model; refusals you can score for honesty.</em><span class="go-link">Evals, episodes and MCP →</span></a>
</section>`

const WHY = `<section class="sec reveal"><div><div class="mono kicker">Why it is different</div><h2>CAD you can delegate, because the kernel <span class="blue">proves every step.</span></h2><p>CAD has always trusted the person driving it to check by eye. AI designs faster than anyone can check. Roshera moves the checking into the geometry engine, and refuses what it cannot verify.</p><p><a href="/why">Why that changes how parts are made →</a></p></div><div class="cards">
<div class="card"><span class="mono">conventional CAD</span><b>Prints what it is told</b><span>A drawing that says 40 on a part that measures 42 goes to the shop.</span></div>
<div class="card"><span class="mono">AI on top of CAD</span><b>Guesses plausibly, fast</b><span>Right most of the time, confidently wrong the rest, faster than any checker.</span></div>
<div class="card key"><span class="mono">Roshera</span><b>Proves, or refuses</b><span>Each result comes with its measurement. A wrong sheet cannot be released.</span></div>
</div></section>`

const WHAT = `<section class="sec reveal"><div><div class="mono kicker">What is in it</div><h2>One kernel under the drawing, the model and the agent.</h2><p>Engineers work in the app. AI agents use the same commands and get the same checks.</p></div><div class="cards two">
<a class="card" href="/drawings"><span class="mono">Drawings</span><b>Sheets that certify themselves</b><span>Views, sections, ISO 286 fits, hole tables, GD&amp;T, profile ordinates.</span></a>
<a class="card" href="/kernel"><span class="mono">Kernel</span><b>Refuses instead of guessing</b><span>Native B-Rep in Rust, exact predicates, a timeline of every change.</span></a>
<a class="card" href="/agents"><span class="mono">Agents</span><b>Your AI tools drive it</b><span>REST and the Model Context Protocol, with manufacturing playbooks.</span></a>
<a class="card" href="/fields"><span class="mono">Fields</span><b>Exact distance fields</b><span>Signed distance to the true surface, for walls and clearances.</span></a>
</div></section>`

// Three builds, each a real screen recording with captions burned in.
const CLIPS = [
  ['step-to-drawing-build', 'STEP file to production drawing', '1:48', 'Import, certify, ask what it must not guess, draw with fits; the kernel catches wrong tolerance frames before release.'],
  ['wing-rib', 'A wing rib from its specification', '1:12', 'NACA 2412 built from its designation, drawn with the profile stated by ordinates measured from the solid.'],
  ['dn50-flange', 'A flange from the standard', '1:18', 'DN50 PN16 to EN 1092-1. Where the table ends, the agent stops and asks instead of guessing.'],
]
const PLAYER = `<section class="sec watch reveal" id="watch" data-player>
<div class="watch-text"><div class="mono kicker">See it work</div><h3>Three builds, recorded as they happened.</h3><p>Real screen recordings, sped up where the agent works. Nothing staged: what the agent said and what the kernel checked is what you see.</p></div>
<figure class="screen"><div class="chrome"><i></i><i></i><i></i><span class="mono">Roshera</span></div><video muted playsinline controls preload="metadata" aria-label="Recording of Roshera"></video><div class="progress"><i></i></div></figure>
<ol class="chapters">${CLIPS.map(([id, t, len, d], i) => `<li><button type="button" data-src="/video/${id}.mp4" data-poster="/video/${id}.jpg" aria-selected="${i === 0}"><span class="mono">${String(i + 1).padStart(2, '0')}</span><b>${t} <small class="mono">${len}</small></b><em>${d}</em></button></li>`).join('')}</ol>
</section>`

const LOOP = `<section class="sec loop reveal" id="loop" data-loop>
<div><div class="mono kicker building">Building now · not shipped</div><h2>Simulation that feeds back into the design.</h2><p>The next stage closes the loop: mesh the certified part, simulate it, and turn the result into a change the kernel can make and check, with every result traced to the face that caused it.</p>
<ol class="loop-steps"><li data-step>Part</li><li data-step>Mesh</li><li data-step>Simulate</li><li data-step>Feedback</li><li data-step>Improve</li></ol>
<p class="note" data-note></p>
<p class="fine">Illustration of the loop we are building, not a product recording. The physics is real: stress around a hole in a plate under tension (the Kirsch solution, peak 3× nominal), and a slot aligned with the load (peak 1 + 2b/a, Inglis).</p></div>
<figure class="loop-canvas"><canvas role="img" aria-label="Illustration: a plate with a hole is meshed, its stress field computed, the peak found, and the hole reshaped to lower it"></canvas><figcaption class="mono"><span class="scale"></span><span>low</span><span>stress</span><span>high</span></figcaption></figure>
</section>`

const CERT_ROWS = [
  ['Ø40 H7', 'main bore', '40.000'],
  ['3× Ø13 H7', 'mounting holes', '13.000'],
  ['198.8', 'overall length', '198.800'],
  ['28.5', 'boss height', '28.500'],
  ['⌖ Ø0.05 | A | B', 'position, B1–B3', '0.031'],
  ['R65', 'outer arc', '65.000'],
]
const CERT = `<section class="sec cert reveal" data-cert>
<div><div class="mono kicker">The sheet checks itself</div><h2>Change the part, and the drawing knows.</h2><p>Every value on a Roshera drawing is re-measured on the solid. When the part changes and the sheet does not, the sheet stops being sound, and release is refused until it states what the part really is.</p><p class="note" data-caption></p><p><a href="/drawings">How drawings certify themselves →</a></p></div>
<div class="cert-panel">
<svg viewBox="0 0 320 150" aria-hidden="true"><rect x="10" y="40" width="300" height="70" rx="35" class="part"/><circle data-bore cx="60" cy="75" r="20" class="part"/><circle cx="170" cy="75" r="6.5" class="part"/><circle cx="215" cy="75" r="6.5" class="part"/><circle cx="260" cy="75" r="6.5" class="part"/><g class="dim"><line x1="40" y1="22" x2="80" y2="22"/><text data-bore-text x="60" y="16">Ø40 H7</text><text x="215" y="132">3× Ø13 H7</text></g><g data-mark></g></svg>
<ul>${CERT_ROWS.map(([v, w, m]) => `<li data-row data-state="wait"><code>${esc(v)}</code><span>${w}</span><span class="m mono">${m}</span><span class="v mono">…</span></li>`).join('')}</ul>
<div class="cert-foot"><span class="mono" data-status data-kind="wait">Checking the sheet…</span><span class="mono rel" data-release data-kind="wait">Release: checking</span></div>
<p class="fine cert-fine">Animated illustration of the sheet certificate; the values are examples.</p>
</div>
</section>`

const SHOTS = `<section class="shots reveal" aria-label="The drawing from the recording">
<div class="mono kicker">The sheet from the recording</div>
<a class="sheet" href="/drawings/heatsink-top.pdf"><img src="/shots/heatsink-sheet.png" width="1800" height="1273" alt="The approved A3 drawing of the heatsink: top, front, right and isometric views, dimensions, hole table and title block with status approved and verification stamp sound" loading="lazy" decoding="async"></a>
<p class="fine">Exactly as exported: <a href="/drawings/heatsink-top.pdf">PDF</a> · <a href="/drawings/heatsink-top.dxf">DXF</a>. A first draft finished by an engineer on the sheet; see <a href="/step-to-drawing">what it does not do yet</a>.</p>
</section>`

const CTA = `<section class="cta reveal" aria-labelledby="cta-h"><h2 id="cta-h">Send a part. Get its drawing and its certificate.</h2>
<p>Engineering team: a STEP file you make today and what the drawing must show. AI lab: what your models must build or be graded on.</p>
<div class="btns"><a class="btn" href="mailto:${EMAIL}?subject=Roshera">${EMAIL}</a><a class="btn ghost" href="/contact">What to include</a></div></section>`

// ── Home ─────────────────────────────────────────────────────────────────

function home() {
  const latest = posts
    .slice(0, 3)
    .map(
      (p) => `<a class="card post" href="${p.path}"><span class="mono">${p.meta.date}</span><b>${esc(p.meta.title)}</b><span>${esc(p.meta.description)}</span></a>`,
    )
    .join('')
  const intro = pages.find((p) => p.path === '/')
  const description = intro?.meta.description ?? TAGLINE
  return `${head({
    title: `${NAME} · STEP file in, production drawing out, checked by the kernel`,
    description,
    path: '/',
    jsonld: {
      '@context': 'https://schema.org',
      '@graph': [
        ORG,
        { '@type': 'WebSite', name: NAME, url: SITE, description: TAGLINE },
        {
          '@type': 'SoftwareApplication',
          name: NAME,
          applicationCategory: 'DesignApplication',
          operatingSystem: 'Web, Windows, macOS',
          description: TAGLINE,
          url: SITE,
          featureList: [
            'STEP import with a soundness certificate',
            'Production drawings generated from the exact B-Rep, first or third angle',
            'Sheet certificate: every printed value re-measured against the solid',
            'On-sheet editing; PDF, DXF and SVG export',
            'Model Context Protocol and REST interface for AI agents',
          ],
        },
        VIDEO_LD,
      ],
    },
  })}
<body class="home">
<a class="skip" href="#main">Skip to content</a>
<div class="door">
  <div id="hero" aria-hidden="true"></div>
  <a class="brand door-brand" href="/"><img src="/logo.png" alt="" width="30" height="30">${NAME}</a>
  ${MENU_BUTTON}
  <nav class="links mono" aria-label="Main">${NAV.map(([h, l]) => `<a href="${h}">${l}</a>`).join('')}</nav>
  <div class="spec mono" aria-label="What Roshera checks">
    <div><i></i>every dimension re-measured<b>✓</b></div>
    <div><i></i>fits from ISO 286 tables<b>H7</b></div>
    <div><i></i>datums and position verified<b>⌖</b></div>
    <div><i></i>exact distance field<b>SDF</b></div>
  </div>
  <div class="claim">
    <h1>Describe the part.<span>Get a verified model.</span></h1>
    <p>Tell Roshera what you need in plain words, or give it a STEP file. It builds the 3D part and its manufacturing drawing, and checks every dimension against the geometry before you see it.</p>
    <a class="claim-link" href="#step-to-drawing">Watch a STEP file become a drawing ↓</a>
  </div>
  <div class="contact-card">
    <div class="in">
      <h2><img src="/logo.png" alt="" width="22" height="22">Work with us</h2>
      <p>Engineering team: send a part you make today. AI lab: tell us what your models must build or be graded on.</p>
      <span class="mono lbl">Write to</span>
      <div class="addr">${EMAIL}</div>
      <a class="go" href="mailto:${EMAIL}?subject=Roshera">Email us</a>
    </div>
    <div class="status mono"><span><i></i>Kernel online</span><span>pilots open</span></div>
  </div>
</div>
<main id="main" class="wrap">
${S2D}
${DOORS}
${WHY}
${CERT}
${SHOTS}
${WHAT}
${PLAYER}
${PIPELINE}
${LOOP}
<section class="sec reveal"><div><div class="mono kicker">From the blog</div><h2>Engineering notes from building the kernel.</h2><p><a href="/blog">All posts →</a></p></div><div class="cards">${latest}</div></section>
${CTA}
</main>
${footer()}
<script>try{localStorage.setItem("roshera-theme","light")}catch(e){}</script>
<script src="/hero.js" defer></script>
<script src="/site.js" defer></script>
</body>
</html>
`
}

// ── Build ────────────────────────────────────────────────────────────────

if (existsSync(OUT)) rmSync(OUT, { recursive: true })
mkdirSync(OUT, { recursive: true })
const write = (rel, text) => {
  const file = join(OUT, rel)
  mkdirSync(dirname(file), { recursive: true })
  writeFileSync(file, text)
}
const htmlPath = (path) => (path === '/' ? 'index.html' : `${path.slice(1)}/index.html`)
const mdPath = (path) => (path === '/' ? 'index.md' : `${path.slice(1)}.md`)

cpSync(join(ROOT, 'public'), OUT, { recursive: true })

write('index.html', home())
for (const p of pages) {
  const md = `# ${p.meta.title}\n\n${p.body}\n`
  write(mdPath(p.path), md)
  if (p.path === '/') continue
  write(
    htmlPath(p.path),
    page({
      title: `${p.meta.title} · ${NAME}`,
      description: p.meta.description,
      path: p.path,
      html: `<h1>${esc(p.meta.title)}</h1>\n<p class="lede">${esc(p.meta.description)}</p>\n${p.meta.lead === 'recording' ? recording() : ''}\n${marked.parse(p.body)}`,
      jsonld: {
        '@context': 'https://schema.org',
        '@type': 'WebPage',
        name: p.meta.title,
        description: p.meta.description,
        url: SITE + p.path,
        publisher: ORG,
        ...(p.meta.lead === 'recording' ? { video: VIDEO_LD } : {}),
      },
    }),
  )
}
for (const p of posts) {
  write(mdPath(p.path), `# ${p.meta.title}\n\n${p.meta.date}\n\n${p.body}\n`)
  write(
    htmlPath(p.path),
    page({
      title: `${p.meta.title} · ${NAME}`,
      description: p.meta.description,
      path: p.path,
      type: 'article',
      html: `<p class="mono kicker"><a href="/blog">Blog</a> · ${p.meta.date}</p><h1>${esc(p.meta.title)}</h1>\n<p class="lede">${esc(p.meta.description)}</p>\n${marked.parse(p.body)}\n<p class="end">Questions, or a part you want to try? <a href="mailto:${EMAIL}">${EMAIL}</a></p>`,
      jsonld: {
        '@context': 'https://schema.org',
        '@type': 'BlogPosting',
        headline: p.meta.title,
        description: p.meta.description,
        datePublished: p.meta.date,
        author: ORG,
        publisher: ORG,
        mainEntityOfPage: SITE + p.path,
      },
    }),
  )
}
const blogIndex = posts
  .map((p) => `<a class="card post" href="${p.path}"><span class="mono">${p.meta.date}</span><b>${esc(p.meta.title)}</b><span>${esc(p.meta.description)}</span></a>`)
  .join('\n')
write(
  'blog/index.html',
  page({
    title: `Blog · ${NAME}`,
    description: 'Engineering notes from building a geometry kernel that checks its own work.',
    path: '/blog',
    wide: true,
    html: `<h1>Blog</h1><p class="lede">Engineering notes from building a geometry kernel that checks its own work. Each post is about one real problem, with the numbers.</p><div class="cards list">${blogIndex}</div>`,
    jsonld: { '@context': 'https://schema.org', '@type': 'Blog', name: `${NAME} blog`, publisher: ORG },
  }),
)
write('blog.md', `# ${NAME} blog\n\n${posts.map((p) => `- [${p.meta.title}](${SITE}${p.path}.md) (${p.meta.date}): ${p.meta.description}`).join('\n')}\n`)

// llms.txt: the index for language models (llmstxt.org format).
const section = (items) => items.map((p) => `- [${p.meta.title}](${SITE}${mdPath(p.path) === 'index.md' ? '/index.md' : '/' + mdPath(p.path)}): ${p.meta.description}`).join('\n')
write(
  'llms.txt',
  `# ${NAME}

> ${TAGLINE} Roshera is a native B-Rep geometry kernel with a drawing bench, an event-sourced design timeline and exact signed-distance fields. People use it in a CAD workspace; AI agents use the same commands over REST and the Model Context Protocol. Every result carries a certificate: sheet values are re-measured against the solid, and operations outside what the kernel can verify are refused with a reason.

The first product is STEP to drawing: a customer STEP file is imported as exact B-Rep and certified, a production drawing is generated to standard (first or third angle), the kernel re-measures every printed value and lists what the sheet leaves out, an engineer edits on the sheet and approves, and the sheet is exported as PDF or DXF.

Roshera works with two kinds of customer: engineering teams (production drawings from STEP, certified parts) and AI labs and agent builders (certificate-graded evals, a geometry environment with verifiable rewards, MCP tool access). Meshing and simulation that feed back into the design are in development and are not shipped.

Contact: ${EMAIL}

## Start here
${section(['/', '/step-to-drawing', '/engineering', '/ai-labs'].map((path) => pages.find((p) => p.path === path)).filter(Boolean))}

## Pages
${section(pages.filter((p) => !['/', '/step-to-drawing', '/engineering', '/ai-labs'].includes(p.path)))}

## Recordings and example output
- [STEP to drawing, 47 s screen recording (MP4)](${SITE}/video/step-to-drawing.mp4): import, automatic drawing, on-sheet edits, the kernel's completeness check, approval, export.
- [The drawing that recording produced (PDF)](${SITE}/drawings/heatsink-top.pdf): A3, third angle, 4 views, 34 dimensions, hole table; status approved, verification stamp sound.
- [The same drawing as DXF](${SITE}/drawings/heatsink-top.dxf)

## Blog
${section(posts)}

## Optional
- [Everything on this site in one file](${SITE}/llms-full.txt)
`,
)
write(
  'llms-full.txt',
  [
    `# ${NAME}\n\n> ${TAGLINE}\n\nContact: ${EMAIL}`,
    ...pages.map((p) => `# ${p.meta.title}\n\nURL: ${SITE}${p.path}\n\n${p.body}`),
    ...posts.map((p) => `# ${p.meta.title}\n\nURL: ${SITE}${p.path} (${p.meta.date})\n\n${p.body}`),
  ].join('\n\n---\n\n') + '\n',
)

const today = new Date().toISOString().slice(0, 10)
const urls = ['/', '/blog', ...pages.filter((p) => p.path !== '/').map((p) => p.path), ...posts.map((p) => p.path)]
write(
  'sitemap.xml',
  `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
${urls.map((u) => `  <url><loc>${SITE}${u === '/' ? '' : u}</loc><lastmod>${posts.find((p) => p.path === u)?.meta.date ?? today}</lastmod></url>`).join('\n')}
</urlset>
`,
)
write(
  'rss.xml',
  `<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0"><channel>
<title>${NAME} blog</title><link>${SITE}/blog</link><description>Engineering notes from building a geometry kernel that checks its own work.</description>
${posts.map((p) => `<item><title>${esc(p.meta.title)}</title><link>${SITE}${p.path}</link><guid>${SITE}${p.path}</guid><pubDate>${new Date(p.meta.date + 'T09:00:00Z').toUTCString()}</pubDate><description>${esc(p.meta.description)}</description></item>`).join('\n')}
</channel></rss>
`,
)
write(
  'robots.txt',
  `# Roshera welcomes search engines and AI crawlers.
User-agent: *
Allow: /

User-agent: GPTBot
Allow: /
User-agent: ClaudeBot
Allow: /
User-agent: Claude-Web
Allow: /
User-agent: anthropic-ai
Allow: /
User-agent: PerplexityBot
Allow: /
User-agent: Google-Extended
Allow: /
User-agent: CCBot
Allow: /

Sitemap: ${SITE}/sitemap.xml
`,
)

console.log(`built ${pages.length} pages and ${posts.length} posts into dist/`)

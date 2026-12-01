# roshera.tech

The public website. Markdown in, static HTML out, readable by people and by AI agents.

```
content/pages/*.md   pages (front matter: title, description, optional path)
content/blog/*.md    posts (front matter: title, description, date YYYY-MM-DD)
public/              copied as is: site.css, site.js, logo.png, hero.js, video/, shots/, drawings/
build.mjs            the build
scripts/build-hero.mjs   rebuilds public/hero.js from the app's sign-in hero
```

## Build

```
npm install
npm run build        # writes dist/
```

`dist/` holds, for every page and post, the HTML page (clean URLs) and a Markdown copy (`/drawings.md`), plus `llms.txt`, `llms-full.txt`, `sitemap.xml`, `rss.xml` and `robots.txt` (AI crawlers allowed). Every page carries schema.org JSON-LD.

## Deploy (Vercel)

Import the repository in Vercel with **Root Directory = `website`**. `vercel.json` sets the install and build commands and `dist` as the output. Point `roshera.tech` at the project in Vercel's domain settings.

## Writing

- One topic per page or post. Real numbers, no customer names.
- A page with `lead: recording` in its front matter shows the STEP-to-drawing recording under its lede.
- The STEP-to-drawing recording (`public/video/step-to-drawing.mp4`), its sheet (`public/shots/heatsink-sheet.png`) and its exports (`public/drawings/`) come from one take of the real app on a public-domain NIST D2MI part. The step times and the numbers quoted on the home page and on `/step-to-drawing` belong to that take: re-record, and update `S2D_STEPS` in `build.mjs` and those numbers together.
- Meshing and simulation appear only as "building now".
- A new post is a new file in `content/blog`; the blog index, RSS, sitemap and `llms.txt` pick it up on the next build.
- The hero is the app's own `SignInHero`. After changing it in the app, run `npm run hero` (needs `roshera-app` dependencies) and commit `public/hero.js`.

---
title: Roshera
description: A customer STEP file in, a production drawing out, checked against the geometry. Roshera is a geometry kernel whose parts and drawings check their own numbers.
path: /
---

Roshera is a geometry kernel that certifies its own work. Give it a STEP file, or describe a part in plain words, and it builds the solid and its manufacturing drawing and checks every dimension against the geometry before you see it. Engineers use it as a CAD workspace; AI agents use the same commands over REST and the Model Context Protocol.

## STEP to drawing: the first product

A customer STEP file goes in and a production drawing comes out. The drafting takes seconds; the engineer's time goes on review.

1. **Import.** The STEP file is read as exact B-Rep and certified sound (closed, manifold, outward-facing, free of self-intersections), or refused with the reason.
2. **Draw.** One click makes the sheet: first- or third-angle views, dimensions, a hole table and a title block, on the ISO sheet size that fits.
3. **Check.** The kernel re-measures every printed value on the solid and lists the dimensions it finds missing from the sheet.
4. **Edit on the sheet.** Drag dimensions and callouts, set tolerances and fits, add dimension text. Each edit is one undoable step.
5. **Approve.** Left-off dimensions are dimensioned or signed for by name; material, author and approver go in the title block.
6. **Export.** PDF for review and the shop floor, DXF for other CAD tools, SVG for the web.

What it replaces: placing every view and dimension by hand, typing every tolerance, checking every number by eye, and finding out on the shop floor that the drawing fell out of step with the model.

### The recording

[Recording (MP4, 47 s, real time)](https://roshera.tech/video/step-to-drawing.mp4) · [the PDF it produced](https://roshera.tech/drawings/heatsink-top.pdf) · [the DXF](https://roshera.tech/drawings/heatsink-top.dxf) · [full write-up](https://roshera.tech/step-to-drawing.md)

- Part: a machined heatsink top with fins, bosses, pins, standoffs, counterbored and through holes, 102.54 × 69.55 × 19.51 mm.
- Import: certified sound.
- Drawing: A3 at 1:1, third angle, 4 views, 34 dimensions, an 8-row hole table. The sheet appeared about half a second after the click.
- Check: the kernel flagged 2 dimensions left off the sheet; they were signed off by name and are listed as waived on the certificate.
- Edits on the sheet: one callout moved, ±0.2 set on the overall length.
- Result: approved, verification stamp SOUND, exported as PDF and DXF.

The part is "Heatsink, top" (827-9999-904) from the NIST Design to Manufacturing and Inspection (D2MI) mechanical reference dataset, which is in the public domain. NIST does not endorse Roshera.

## Who it is for

- **Engineering teams**: production drawings from your STEP files, released without re-checking every number. [For engineering teams](https://roshera.tech/engineering.md)
- **AI labs and agent builders**: a geometry environment where every action returns a machine-checkable certificate, for evals and rewards graded by the kernel instead of a judge model. [For AI labs](https://roshera.tech/ai-labs.md)

## Why it is different

| | Checks a result | When it cannot do something exactly |
|---|---|---|
| Conventional CAD | a person, by eye | approximates silently |
| AI on top of CAD | nobody, or a person afterwards | approximates silently |
| Roshera | the kernel, every time, with the measurement | refuses, with the reason |

## What exists today, and what is being built

- **Today**: STEP import with a soundness certificate; production drawings with fits from ISO 286, hole tables, GD&T and profile tables; on-sheet editing; PDF, DXF and SVG export; a native B-Rep kernel in Rust with an event-sourced design history; exact signed-distance fields; over a hundred tools for agents over the Model Context Protocol; certificate-scored agent evals.
- **Building now**: meshing and simulation that feed back into the design; manufacturability checks; arranging a sheet view by view. None of these is shipped.

On a public set of 81 STEP parts, 50 currently import and certify fully sound. The rest are reported as not sound or refused, each with a typed reason; none is passed silently.

## Next step

Send a part you make today (STEP is ideal) and what your drawing must show, or tell us what your models must build or be graded on: [info@roshera.tech](mailto:info@roshera.tech).

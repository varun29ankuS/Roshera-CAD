---
title: STEP to drawing
description: A customer STEP file in, a production drawing out: imported exact, drawn to standard, checked by the kernel, edited on the sheet, approved and exported as PDF and DXF.
lead: recording
---

<div class="facts"><div><b>about 0.5 s</b><span>from the click to a dimensioned sheet, on this part</span></div><div><b>4 views · 34 dims</b><span>plus an 8-row hole table, on A3 at 1:1</span></div><div><b>2 flagged</b><span>dimensions the sheet left off, signed for by name</span></div></div>

## The problem

A supplier or customer sends a STEP file. Before anyone can quote, machine or inspect the part, somebody has to make its drawing: place the views, pick every edge, type every tolerance, then check every number against the model by eye. It takes a skilled person hours, and nothing ties the finished sheet to the part afterwards.

## What Roshera does

| Step | What happens | Who does it |
|---|---|---|
| 1. Import | The STEP file is read as exact B-Rep and certified sound, or refused with the reason. | kernel |
| 2. Draw | First- or third-angle views, dimensions, a hole table and a title block on the ISO sheet that fits. | kernel |
| 3. Check | Every printed value is re-measured on the solid; the dimensions it finds missing from the sheet are listed. | kernel |
| 4. Edit on the sheet | Drag dimensions and callouts, set tolerances and fits, add dimension text. Each edit is one undoable step. | engineer |
| 5. Approve | Left-off dimensions are dimensioned or signed for by name. Material, author and approver go in the title block. | engineer |
| 6. Export | PDF for review and the shop floor, DXF for other CAD tools, SVG for the web. | kernel |

## What it replaces

| By hand | With Roshera |
|---|---|
| Import the STEP and hope the solid came through whole | The import certifies the solid, or refuses with the reason |
| Place every view, pick every edge, type every value | Views, dimensions, hole table and title block come from the exact geometry |
| Check every number against the model by eye | The kernel re-measures every printed value on the solid |
| A missed feature is found by the machinist | What the kernel finds missing is listed until it is dimensioned or signed for |
| The part changes and the sheet quietly goes stale | A sheet that disagrees with its part cannot be released |

The comparison is about the kind of work, not a measured time saving on your parts. A pilot on your own files is how to measure that.

## The recording, in numbers

The recording above is 47 seconds of the real app in real time, with only its start and end trimmed. The inputs are scripted, so it contains no thinking time: it shows how long the software takes, not how long a review takes.

- **Part**: a machined heatsink top with five fins, two bosses, four pins, four standoffs, counterbored and through holes; 102.54 × 69.55 × 19.51 mm.
- **Import**: one solid, certified sound (closed, manifold, outward-facing, no self-intersections).
- **Drawing**: A3 at 1:1, third angle; front, top, right and isometric views; 34 dimensions; an 8-row hole table with positions, diameters and depths. The sheet appeared about half a second after the click, measured in the browser on our development machine.
- **Check**: "Sound, incomplete: 2 not dimensioned". Both were signed off by name and are listed as waived on the certificate.
- **Edits on the sheet**: one callout dragged to a clearer position; ±0.2 set on the 102.54 overall length.
- **Title block**: material 6061-T6 entered, mass computed by the kernel (0.06 kg), status APPROVED, verification stamp SOUND.
- **Output**: [the PDF](/drawings/heatsink-top.pdf) and [the DXF](/drawings/heatsink-top.dxf) exactly as exported.

## What it does not do yet

This is a first draft that an engineer finishes, not a drawing nobody needs to look at.

- On this part two stepped-hole tags overlap and three leaders cross the top view; the engineer moves them.
- New dimensions cannot yet be added by picking edges on the sheet. A dimension the kernel did not place is signed for, not drawn.
- Free-text notes and surface-finish symbols are not available on the sheet yet.
- Datums and GD&T frames are authored through the agent interface, not placed from the sheet.
- Switching this part to first angle after the fact dropped dimensions from the layout; the certificate reported them as not dimensioned.
- Not every STEP file imports: on a public set of 81 STEP parts, 50 currently certify fully sound. The others are reported as not sound or refused with a typed reason, never passed silently.

## Where it stands

<ul class="status"><li data-s="today"><b>Today</b>STEP import with a soundness certificate, automatic sheet, completeness and consistency check, on-sheet moves, tolerances, fits and dimension text, sign-off, title block, PDF / DXF / SVG.</li><li data-s="building"><b>Building</b>Adding dimensions and notes by hand on the sheet, arranging a sheet view by view, wider STEP coverage.</li></ul>

## The part

"Heatsink, top" (drawing 827-9999-904) from the Design to Manufacturing and Inspection (D2MI) mechanical reference dataset published by the U.S. National Institute of Standards and Technology. NIST states the files are not subject to copyright protection and are in the public domain. Their use here does not imply a recommendation or endorsement by NIST. Source: [NIST MBE PMI Validation and Conformance Testing, CAD models and STEP files](https://www.nist.gov/el/systems-integration-division-73400/mbe-pmi-validation-and-conformance-testing/download-free-cad).

## Try it on your part

Send a STEP file and what the drawing must show (standards, tolerancing, title block, projection method). We return the drawing and its certificate: [info@roshera.tech](mailto:info@roshera.tech?subject=Roshera%20STEP%20to%20drawing%20pilot).

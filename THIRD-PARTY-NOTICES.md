# Third-party notices

Roshera includes code derived from the projects below. Each keeps its own
licence; the files that carry derived code say so in a header comment.

## SolidCraft (solidcraft-sketch)

- Source: SolidCraft, `crates/sketch` (https://github.com/tangency-labs/solidcraft).
- Used in: `roshera-backend/geometry-engine/src/sketch2d/constraint_solver.rs`
  (`run_newton`: the Levenberg-Marquardt step with accept/reject and adaptive
  damping, from `solver.rs` `lm_compute`).
- Modified for Roshera: priority row weights kept in the objective and the
  acceptance test; identity damping on the involved columns; reports through
  Roshera's solver outcome and certificate.
- Licence: MIT OR Apache-2.0, at the licensee's option. The MIT text follows.
  SolidCraft's branding and interface icon artwork are under a separate brand
  licence and are not used in Roshera.

```
MIT License

Copyright (c) 2026 SolidCraft contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## springrep

- Source: springrep, `src/blend/shaped.rs`, `src/blend/shaped/corner.rs`,
  `src/blend/prism/swallowed.rs` and `src/blend/mixed.rs`.
- Used in `roshera-backend/geometry-engine/src/operations/`:
  `section_round.rs` (the curvature-continuous section and the search for its
  shape) and `set_back_smooth.rs` (the set-back corner between three such
  fillets: its shape, its nine faces and their parameters), and
  `mixed_corner/swallowed.rs` (a round corner tighter than the ball: where the
  ball rests and the surface between it and the wall), and `mixed_corner/order.rs` (which
  edges of a call go first).
- Modified for Roshera: control points from products of Bernstein polynomials
  instead of a linear system; roots by Newton steps; the fit by elimination
  without exchanges, its error measured and held to the tolerance; tight corners
  made one by one, under or above the level face, on leaning walls too where the
  wall is as round as the ball; the boundary put together by Roshera's own surgery.
- The parts of `operations/boolean_general/` that come from springrep are in
  `roshera-backend/geometry-engine/NOTICE`.
- Licence: MIT OR Apache-2.0, at the licensee's option. The MIT text follows.

```
MIT License

Copyright (c) 2026 Springcraft, Inc.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

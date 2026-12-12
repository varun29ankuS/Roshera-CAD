import { useMemo, useRef } from 'react'
import { useSketchBench } from '@/stores/sketch-bench-store'
import { useFrame, useThree } from '@react-three/fiber'
import * as THREE from 'three'
import {
  isStandardPlane,
  useSceneStore,
  type StandardPlane,
} from '@/stores/scene-store'
import { useThemeStore } from '@/stores/theme-store'
import { resolveCssVar } from '@/lib/css-color'
import { GRID_WIDTH, gridBlend, gridExt, gridFade, gridPlane } from '@/lib/grid-rule'

/**
 * The workview grid, drawn with a screen-space `fwidth` shader so lines stay
 * a fixed width on screen regardless of zoom. It follows the view
 * (`lib/grid-rule.ts`, U6 2026-12-12): the step from the view's height (1, 2
 * or 5 x 10^n, major = 5 minor, cross-fading at a change of step), centred on
 * the middle of the view, reaching three half heights and fading out with
 * the distance from the middle -- so zooming re-steps the grid instead of
 * packing it into a mesh, and it never shows an edge.
 * drei's `<Grid>` was rejected because its world-space thickness produces
 * fat anti-aliased bands once the camera moves close.
 *
 * The grid lies on the active sketch plane (xy / xz / yz) when sketch
 * mode is on, and on the world XY ground plane (Z-up) otherwise. Plane-local
 * (px, py) coordinates are mapped onto the active plane in the vertex
 * shader via a 2x2 matrix supplied by JS, then offset by the middle of the
 * view on the same plane.
 *
 * Cell and section colors are read from the blueprint design tokens
 * (`--cad-grid`, `--cad-grid-section`) so the viewport tracks the rest of
 * the UI through theme switches.
 */

// Mesh rotation that aligns the +Z plane geometry with each sketch plane.
const PLANE_ROTATION: Record<StandardPlane, [number, number, number]> = {
  xy: [0, 0, 0],
  xz: [-Math.PI / 2, 0, 0],
  yz: [0, Math.PI / 2, 0],
}

/**
 * Per-plane mapping from local (px, py) on the unrotated plane geometry
 * to the two world-space axes that span the plane after rotation. Stored
 * as the four entries [m00, m10, m01, m11] of a column-major mat2 — the
 * order GLSL's `mat2(a, b, c, d)` constructor expects. The shader
 * computes `vGridCoord = uPlaneMap * vec2(px, py) + uCameraOnPlane`.
 *
 * Derivation:
 *   xy: rotation [0,0,0]      → local x→worldX, local y→worldY  → identity
 *   xz: rotation [-π/2,0,0]   → local x→worldX, local y→world(-Z) → diag(1,-1)
 *   yz: rotation [0,π/2,0]    → local x→world(-Z), local y→worldY → swap+sign
 */
const PLANE_MAP: Record<StandardPlane, [number, number, number, number]> = {
  xy: [1, 0, 0, 1],
  xz: [1, 0, 0, -1],
  yz: [0, -1, 1, 0],
}

/** The plane's normal, and a world point's (u, v) on it. */
const PLANE_NORMAL: Record<StandardPlane, THREE.Vector3> = {
  xy: new THREE.Vector3(0, 0, 1),
  xz: new THREE.Vector3(0, 1, 0),
  yz: new THREE.Vector3(1, 0, 0),
}

function onPlane(plane: StandardPlane, p: THREE.Vector3, out: THREE.Vector2): THREE.Vector2 {
  switch (plane) {
    case 'xy':
      return out.set(p.x, p.y)
    case 'xz':
      return out.set(p.x, p.z)
    case 'yz':
      return out.set(p.y, p.z)
  }
}

/**
 * The middle of the view on the grid's plane (where the view's centre ray
 * meets it; the point under the camera when the plane is seen edge-on), the
 * view's half height there, and the slant (the cosine between the view and
 * the plane's normal).
 */
function viewOnPlane(
  plane: StandardPlane,
  camera: THREE.Camera,
  fwd: THREE.Vector3,
  centre: THREE.Vector3,
): { halfHeight: number; slant: number } {
  const n = PLANE_NORMAL[plane]
  camera.getWorldDirection(fwd)
  const along = n.dot(fwd)
  const height = n.dot(camera.position)
  const t = Math.abs(along) > 1e-6 ? -height / along : -1
  if (t > 0) centre.copy(camera.position).addScaledVector(fwd, t)
  else centre.copy(camera.position).addScaledVector(n, -height)
  let halfHeight: number
  if ((camera as THREE.OrthographicCamera).isOrthographicCamera) {
    const c = camera as THREE.OrthographicCamera
    halfHeight = (c.top - c.bottom) / (2 * c.zoom)
  } else {
    const c = camera as THREE.PerspectiveCamera
    halfHeight = camera.position.distanceTo(centre) * Math.tan((c.fov * Math.PI) / 360)
  }
  return { halfHeight, slant: Math.abs(along) }
}

export function CADGrid() {
  const visible = useSceneStore((s) => s.gridSettings.visible)
  // Track the sketch plane only when sketch mode is active; otherwise the
  // grid stays on the XY ground plane (Z-up world).
  const benchOpen = useSketchBench((s) => s.sketchId !== null)
  const benchPlane = useSketchBench((s) => s.plane)
  // The old sketch mode or the sketch workbench: the same camera / grid rules.
  const sketchActive = useSceneStore((s) => s.sketch.active) || benchOpen
  const legacyPlane = useSceneStore((s) => s.sketch.plane)
  const sketchPlane = benchOpen ? benchPlane : legacyPlane
  // While sketching on a standard plane the grid lies on it. Otherwise it
  // lies on the ground, or stands on the upright origin plane facing a
  // Front / Side view so it is never seen edge-on (gridPlane). On a custom
  // (face-anchored) sketch plane it falls back to the view's plane; the
  // sketch overlay renders a face-aligned authoring quad on top.
  const sketchGridPlane: StandardPlane | null =
    sketchActive && isStandardPlane(sketchPlane) ? sketchPlane : null
  const viewPlane = useRef<StandardPlane>('xy')

  const theme = useThemeStore((s) => s.theme)
  const { camera } = useThree()
  const matRef = useRef<THREE.ShaderMaterial>(null)
  const meshRef = useRef<THREE.Mesh>(null)
  const scratch = useRef({ fwd: new THREE.Vector3(), centre: new THREE.Vector3() })

  const { cellColor, sectionColor, cellAlpha, sectionAlpha } = useMemo(() => {
    const cell = resolveCssVar('--cad-grid')
    const section = resolveCssVar('--cad-grid-section')
    return {
      cellColor: cell.color,
      sectionColor: section.color,
      cellAlpha: cell.alpha,
      sectionAlpha: section.alpha,
    }
    // Re-resolve on theme switch so CSS-var changes flow through.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [theme])

  const uniforms = useMemo<{ [name: string]: THREE.IUniform }>(() => {
    // Pre-seed the plane map with the XY ground-plane mapping so the
    // very first render before useFrame ticks is already correct.
    const initialMap = new THREE.Matrix3().set(
      PLANE_MAP.xy[0], PLANE_MAP.xy[2], 0,
      PLANE_MAP.xy[1], PLANE_MAP.xy[3], 0,
      0, 0, 1,
    )
    return {
      uLo: { value: 1 },
      uHi: { value: 1 },
      uOwnLo: { value: 1 },
      uOwnHi: { value: 1 },
      uCellColor: { value: cellColor },
      uSectionColor: { value: sectionColor },
      uCellAlpha: { value: cellAlpha },
      uSectionAlpha: { value: sectionAlpha },
      uMinorWidth: { value: GRID_WIDTH.minor },
      uMajorWidth: { value: GRID_WIDTH.major },
      uFadeStart: { value: 1 },
      uFadeEnd: { value: 2 },
      uSize: { value: 1 },
      uCentre: { value: new THREE.Vector2(0, 0) },
      uPlaneMap: { value: initialMap }, // upper-left 2x2 carries the local-to-plane mapping
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // Drive the mesh transform AND the uniforms from the same frame tick.
  // OrbitControls mutates the camera imperatively without triggering a
  // React re-render, so binding the mesh transform via JSX props would
  // leave the transform a frame (or many) behind while the shader's
  // reconstructed plane coordinates stay current -- the grid would slide
  // relative to the world axes.
  useFrame(() => {
    const u = matRef.current?.uniforms
    const m = meshRef.current
    if (!u || !m) return

    // The grid follows the view (lib/grid-rule.ts): its step from the
    // view's height, its reach and fade from the middle of the view.
    const { fwd, centre } = scratch.current
    camera.getWorldDirection(fwd)
    viewPlane.current = gridPlane([-fwd.x, -fwd.y, -fwd.z], viewPlane.current)
    const activePlane = sketchGridPlane ?? viewPlane.current
    const { halfHeight, slant } = viewOnPlane(activePlane, camera, fwd, centre)
    const blend = gridBlend(halfHeight)
    const fade = gridFade(halfHeight, slant)
    const ext = gridExt(halfHeight, 5 * blend.hi, slant)

    u.uLo.value = blend.lo
    u.uHi.value = blend.hi
    u.uOwnLo.value = blend.ownLo
    u.uOwnHi.value = blend.ownHi
    u.uFadeStart.value = fade.start
    u.uFadeEnd.value = fade.end
    u.uSize.value = 2 * ext
    u.uCellColor.value = cellColor
    u.uSectionColor.value = sectionColor
    u.uCellAlpha.value = cellAlpha
    u.uSectionAlpha.value = sectionAlpha
    onPlane(activePlane, centre, u.uCentre.value as THREE.Vector2)

    // Update the plane map's upper-left 2x2 to reflect the current plane.
    // Matrix3.set takes row-major args: (n11, n12, n13, n21, n22, n23, ...).
    // PLANE_MAP packs column-major (a, b, c, d) where the GLSL mat reads
    // | a c | / | b d |, so n11=a, n12=c, n21=b, n22=d.
    const map = PLANE_MAP[activePlane]
    ;(u.uPlaneMap.value as THREE.Matrix3).set(
      map[0], map[2], 0,
      map[1], map[3], 0,
      0, 0, 1,
    )

    // One unit quad, scaled to the grid's size and centred on the view.
    m.position.copy(centre)
    m.scale.set(2 * ext, 2 * ext, 1)
    m.rotation.set(
      PLANE_ROTATION[activePlane][0],
      PLANE_ROTATION[activePlane][1],
      PLANE_ROTATION[activePlane][2],
    )
  })

  if (!visible) return null

  return (
    <mesh
      ref={meshRef}
      frustumCulled={false}
      renderOrder={-1}
    >
      <planeGeometry args={[1, 1, 1, 1]} />
      <shaderMaterial
        ref={matRef}
        uniforms={uniforms}
        transparent
        depthWrite={false}
        side={THREE.DoubleSide}
        // A transparent double-sided material is otherwise drawn twice (back
        // face, then front), which doubles every line's strength.
        forceSinglePass
        vertexShader={VERT}
        fragmentShader={FRAG}
      />
    </mesh>
  )
}

// Unit-quad (px, py) -> in-plane (u, v) on a quad `uSize` across centred on
// the view's middle `uCentre`. `uPlaneMap` is the column-major 2x2 (carried
// as a mat3 for a stable layout in three.js) that handles each plane's axis
// swap/sign.
const VERT = /* glsl */ `
varying vec2 vGridCoord;
uniform vec2 uCentre;
uniform float uSize;
uniform mat3 uPlaneMap;

void main() {
  vec2 local = position.xy * uSize;
  vec2 mapped = vec2(
    uPlaneMap[0][0] * local.x + uPlaneMap[1][0] * local.y,
    uPlaneMap[0][1] * local.x + uPlaneMap[1][1] * local.y
  );
  vGridCoord = mapped + uCentre;
  gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
}
`

// Lines a fixed width on screen via fwidth. Two spacings (lib/grid-rule.ts
// gridBlend) are drawn at once only near a change of step, cross-fading;
// the strength of a place is gridLineAlpha's: a line both spacings have is
// whole, a line only one has is drawn as strongly as that spacing's own.
const FRAG = /* glsl */ `
precision highp float;

varying vec2 vGridCoord;
uniform float uLo;
uniform float uHi;
uniform float uOwnLo;
uniform float uOwnHi;
uniform vec3 uCellColor;
uniform vec3 uSectionColor;
uniform float uCellAlpha;
uniform float uSectionAlpha;
uniform float uMinorWidth;
uniform float uMajorWidth;
uniform float uFadeStart;
uniform float uFadeEnd;
uniform vec2 uCentre;

// How much of this pixel a line of the lattice at \`spacing\` covers, for a
// line \`width\` pixels wide (a sub-pixel line is drawn fainter).
float lineAt(vec2 coord, float spacing, float width) {
  vec2 g = coord / spacing;
  vec2 d = abs(fract(g - 0.5) - 0.5) / fwidth(g);
  float px = min(d.x, d.y);
  return (1.0 - min(px / max(width, 1.0), 1.0)) * min(width, 1.0);
}

vec3 srgbToLinear(vec3 c) {
  return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), step(0.04045, c));
}

float strength(float lo, float hi) {
  if (uLo == uHi) return lo;
  return clamp(max(max(lo * uOwnLo, hi * uOwnHi), min(lo, hi)), 0.0, 1.0);
}

void main() {
  float minor = strength(lineAt(vGridCoord, uLo, uMinorWidth), lineAt(vGridCoord, uHi, uMinorWidth));
  float major = strength(lineAt(vGridCoord, uLo * 5.0, uMajorWidth), lineAt(vGridCoord, uHi * 5.0, uMajorWidth));

  vec3 color = mix(uCellColor, uSectionColor, clamp(major / max(minor, 1e-3), 0.0, 1.0));
  float alpha = max(minor * uCellAlpha, major * uSectionAlpha);

  // Whole near the middle of the view, gone before the grid's edge.
  float dist = length(vGridCoord - uCentre);
  alpha *= 1.0 - clamp((dist - uFadeStart) / max(uFadeEnd - uFadeStart, 1e-6), 0.0, 1.0);

  if (alpha < 0.001) discard;
  // The tokens arrive as sRGB bytes (lib/css-color.ts); the scene blends in
  // linear light over its own background (ViewportBackground), then the
  // output pass encodes -- so hand over the linear colour.
  gl_FragColor = vec4(srgbToLinear(color), alpha);
}
`

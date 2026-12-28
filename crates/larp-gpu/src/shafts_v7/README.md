# Fork V7.0.1 · Nava · Native sky shafts

Standalone prototype only. No runtime switch is registered. Keep the unchanged
frame until Native can supply the following inputs. The future dispatch must
require exact PROSECCO_SHAFTS_V7=1 and skip allocation when off.

- Project the directional sun with the same frame, viewport and jitter as the
  resolved scene. Reject behind-camera, unknown, stale and mismatched inputs.
  Supply daylight including cloud cover and sun visibility. HLE sunlight.rs
  adjusts colour and shadow65.rs counts draws. Neither establishes projection.
  Headlights and reflections make brightness alone an unreliable sun locator.
- Use a pre-HUD, linear, pre-tone-map scene with matching exposure-adjusted
  paper white, normalized current sun tint and resolved sampleable depth.
  Require sky alone at exact clear depth (0 or 1). Skip if sky writes depth,
  foliage/transparency lacks classification or depth conventions are unknown.
  Require even dimensions and full-view UVs. No history or camera reuse.
- Dispatch Mask then Trace at half width and height, rounding groups up to 8x8.
  Use two distinct R16_FLOAT UAV/SRV textures if supported. Transition each
  from UAV to shader read before its consumer, rebinding t2 to mask then trace.
  Composite into a separate FP16 scene target or fold into existing post.
  Use linear clamp, no blending and preserve alpha. Retire after final GPU use.

At 1080p the two fields total 4,147,200 payload bytes per live frame before
alignment. Trace requests at most 4,147,200 filtered taps. A dedicated composite
adds another full scene target and read/write pass. Time all passes and barriers
against unchanged Native. The 0.5 ms GPU target is unmeasured. Reject over budget,
banding, drifting rays, halos around tree crowns, changes to geometry or night
light, or shafts through roofs. Check moving crowns, wires, a tunnel exit, glass,
wet roads and a pan past the sun. The conservative sky-only composite cannot
show volumetric beams crossing buildings. A future atmospheric pass could use
verified light-space visibility if this limitation warrants its extra cost.

Run node check.cjs for independent CPU reference checks. Compile shafts.hlsl
with DXC -WX -Ges -O3 and -E Mask or Trace -T cs_6_0, or -E Composite -T ps_6_0.
These checks establish neither GPU output nor runtime cost.

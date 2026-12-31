<div align="center">

# Prosecco Gated V4 — (Prosecco V7 Native `v7.0.34-gated-d3.7`)

**100% Series S+ native fidelity on 6 GB VRAM (RTX 4050 Laptop verified) — Zero visual downgrades, Zero-Trust 8-Gate audited, 1,329,202 live gameplay frames across 42 runs, 61+ native F10 graphics/sub-pass controls, −657 MiB median VRAM & 0.0 ms driver thread churn.**

[![Version](https://img.shields.io/badge/Prosecco%20Gated-V4%20%C2%B7%20v7.0.34-2ea060?style=for-the-badge)](https://github.com/SanGraphic/Prosecco-Gated/releases)
[![Frames Audited](https://img.shields.io/badge/Frames%20Audited-1%2C329%2C202%20%C2%B7%2042%20Runs-1e7e4b?style=for-the-badge)](#full-honest-benchmark-report)
[![Draw-Std Record](https://img.shields.io/badge/Draw--Std%20720p-29.17%20FPS%20%C2%B7%205%2C210M%20VRAM-141720?style=for-the-badge)](#draw-standardized-720p-matrix--honest-receipts)
[![License: GPL v3](https://img.shields.io/badge/License-GPL--3.0-blue?style=for-the-badge)](LICENSE)

<br />

<a href="docs/prosecco_v7_honest_benchmark.png">
  <img src="docs/assets/01-hero-benchmark.png" alt="Prosecco Gated V4 (v7.0.34) vs Wave D3.1, D2.8 & Stock V7 Darkmode Hero Benchmark — 29.17 Draw-Std FPS Record, 28.29 Extreme 8.5k+, 5,210M Median VRAM (−657M), 4.9% >5.85G, 34.8 ms p99, 0.0 ms Driver Churn, 61+ F10 Controls, 1,329,202 Live Frames" width="100%" />
</a>

</div>

---

> [!IMPORTANT]
> **Brutally Honest Benchmark Note:** **Prosecco Gated V4 (`v7.0.34-gated-d3.7`)** runs the **exact same core GPU, VRAM, memory, RT, and shader engine** as Waves D3.5/D3.6 (`v7.0.31`–`v7.0.33`) — Wave D3.7 strictly added 9 assembly-verified sub-pass controls and Capture V2.1 (all untouched on `default`). To keep the 720p DLSS Quality (K) comparison **100% apples-to-apples** against Stock V7, Wave D2.8, and Wave D3.1, the V4 benchmark column uses our verified stock-settings D3.6 (`session-1798654068104`, `42,328` frames / `24.4 min` @ `7,417` avg draws) and D3.5 Night (`session-1798648117232`, `27,328` frames / `15.7 min`, `100%` Night) engine runs, supplemented by `191,840` direct V4 soak frames (`1,329,202` total live gameplay frames across `42` runs on an **RTX 4050 Laptop 6 GB**, `5,920 MiB` physical / `5,152 MiB` DXGI budget, Driver `610.91`, **Ryzen 5 8645HS**, **16 GB DDR5-5600**, Windows 11 26200). Both verified breakthroughs *and* honest tradeoffs/caveats are reported below with zero sugarcoating.

> [!WARNING]
> **Known V4 (`v7.0.34`) Caveat — Leave `Wake distance` (`wake_distance`) on `Default` or `128m` / `192m` / `256m`:**
> Do **not** select **`64m`** under F10 → *Advanced Options* → *Wake distance*. In `v7.0.34`, `64m` writes `-1` to RAGE's `water_tessellation_quality` (`+0x60c`), which falls through RAGE's `0..=5` switch in `0x5b83070` into an uninitialized stack slot, tries to allocate a `0×0` water-sim texture, and triggers an instant boot crash (`0x80000003` at `+0x164720e`). Keeping `wake_distance` at `Default` (`128m`, `192m`, `256m`, or `256m ultra`) is 100% crash-free (`191,840` verified V4 gameplay frames, `0` runtime crashes). The unsafe `64m` choice will be removed in V4.1.

## Quick Start (Plug & Play Release)

1. Download **`Prosecco-Gated-V4-Windows-x64.zip`** from [**GitHub Releases**](https://github.com/SanGraphic/Prosecco-Gated/releases) and extract it into a new writable folder. *(Standalone `Prosecco-Launcher.exe`, `prosecco.exe`, the clean source archive `Prosecco-Gated-V4-source.zip`, and `SHA256SUMS.txt` are also attached to each release.)*
2. Run **`Prosecco-Launcher.exe`** and point it to your own compatible Xbox Series S game copy (`1.0.2.1`).
3. On first run (or under **Graphics preset**), select **`6 GB Series S 1:1`** — pre-configured with our exact verified settings, **`native/Prosecco-Reblur.dll`** (NVIDIA NRD v4.18.0 specular denoiser) pre-bundled inside the Windows release ZIP, and all Prosecco Gated V4 engine + launcher defaults active automatically (no `.bat` file needed).
4. Click **Prepare shaders** (or **Play** directly). Press **F9** for live FPS/VRAM telemetry and **F10** for live settings — including the brand-new **Advanced Options** tab (`52` native RAGE cvars + `9` assembly-verified sub-pass knobs with live MB VRAM deltas).

> [!NOTE]
> **Zero copyrighted game files are included.** `Prosecco-Native-V7.exe`, `render.pack`, and `render.pipelines` are generated locally from your own game files. All forbidden shader-translator/pack/limit files (`crates/larp-shader-native`, `crates/larp-pack`, `native/crates/tequila-pc/src/render/limit.rs`, `native/crates/tequila-pc/src/engine/textures.rs`) remain **byte-for-byte identical** to stock Prosecco V7.

---

## Default `6 GB Series S 1:1` Preset (Plug & Play)

Stock Prosecco V7's 6 GB preset downgraded `draw_scale` to `50%` (and previously hardcoded `lod_scale=0.5`, breaking the draw-distance slider), dropped `texture_detail` to `1 level down` / `-2`, enabled VRS, capped VRAM artificially at `5000 MiB`, used `DLSS Balanced`, and left `BEER + REBLUR` off.

**Prosecco Gated V4** replaces the default 6 GB first-run & factory template (`launcher/src/graphics-template.json`, `fit.rs`, `graphics-preset.ts`, `process/environment.rs`) with **`6 GB Series S 1:1`**:

| Category | Stock V7 6 GB Preset | Prosecco Gated V4 **`6 GB Series S 1:1`** |
| :--- | :--- | :--- |
| **Upscaling & Render Res** | DLSS Balanced (`default`) | **DLSS Quality (`1280×720 → 1080p`, Model `K`)** (DLSS Balanced + Preset `M` also verified!), sharpening `off` |
| **Textures & Draw Distance** | `1 level down`, `draw_scale=50%`, `autoDraw=true` | **`texture_detail=full`**, **`draw_scale=100%`**, **`autoDraw=false`** (native `lod_scale=1.0`), **`10 m` imposter / `50 m` far tree crossfade** |
| **Crowds, Traffic & Shadows** | Trimmed (`bvh=low`, `vrs=on`, `local/rt shadows=low`) | **`100%` crowds & traffic**, **`vrs_enabled=off`**, **`shadow_particle_shadows=on`**, **100% native Series S engine quality** |
| **RT Reflections & Roads** | `BEER Performance` (no REBLUR) | **`BEER + REBLUR`** (`V716_REBLUR traced+toksvig`) + **`V722_ROAD_TILES`** + **Smart `16×`/`8×` AF (`aniso_smart`)** |
| **F10 Native Controls** | Minimal basic menu | **61+ live/boot F10 controls** (52-option **Advanced Options** tab + 9 assembly-verified RT/GI/shadow/water sub-pass knobs + live MB cost previews) |
| **Frame Pacing & Latency** | `60 FPS` target, Reflex `on`, `cardBudget=5000 MiB` | **`30 FPS` locked** (`frame_rate=30`, `desired_fps=30`), **FG OFF** (XeSS 2× ready on toggle), **Reflex `boost`**, **`cardBudget=Auto`** (native DXGI) |
| **Automatic Play Env Defaults** | Manual `.bat` required | **`LARP_PC_JOB_LOOK=15x2`**, **`LARP_PC_TEXTURE_BIAS=soft`**, **`LARP_ANISO_ALL=1`** injected automatically on native Play (user overrides always win) |

---

## Phase-by-Phase Progression (Very First Build → Prosecco Gated V4)

<div align="center">
  <img src="docs/assets/02-progression-chart.png" alt="Darkmode Phase-by-Phase Progression Chart across 31 Live Milestone Sessions — Stock 6GB Preset, 624p Full Fidelity, and Pure 720p DLSS Quality K through Wave D3.1, D3.5, and Prosecco Gated V4" width="100%" />
</div>

| Phase / Build | Fidelity & Route | Frames | Avg / Med FPS | `>5.85 GiB` FPS (%) | Present p99 | Med VRAM | Longs / Hitch (10kf) | True Drv Avg | Honest Engineering Outcome |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| **Stock V7 #1 (F1)** | `720p M · 2×FG · tex -2 · lod 0.5` | 38,400 | 27.72 / 28.45 | 20.64 | 46.0 ms | ~5,800M | 61.7 / — | 988* | **BASELINE** — Downgraded 6 GB preset (half draw dist, no REBLUR); 639 SL warns, 4.87s PSO wait. |
| **Pre-D / C.1** | `624p Bal K · FG OFF · Full` | 31,800 | 29.24 / 30.00 | 28.32 | 34.3 ms | ~5,600M | 53.1 / — | 160* | **624P PEAK** — Fixed Wave C L0 cliff (`-750M`); 70.8% locked at 624p; 9.6M tex-global prunes. |
| **Wave D2.4–D2.6** | **`100% 720p Quality K · FG OFF`** | 158,570 | 27.94 / 28.70 | 26.98 | 45.2 ms | ~5,750M | 42.9 / — | 149 | **720P RAMP** — Closed D2 deadlock, restored ring cache (`128M`), 5-tier WDDM residency (`+4.8 >5.85G`), `pin_range`. |
| **Wave D2.7.2–4** | `100% 720p Quality K · 5.83k d` | 68,428 | 28.37 / 29.00 | 27.16 | 42.1 ms | ~5,700M | 26.2 / — | 92 | **38M MARATHON** — Closed-loop SpillGuard; lowest pre-D3 longs (`26.2/10k`) & drv (`92`); 300f W8 repromoted `82.9%`. |
| **Wave D2.8** | `100% 720p Quality K · 6.29k d (N)` | 13,528 | 28.68 / 29.85 | 26.64 (25%) | 36.7 ms | 5,692M | 38.4 / 26.8 | 139 | **PRIOR PACING** — 33 upstream ports: `28.62` draw-std, `36.7 ms` p99, `54.5%` locked (`100%` night). |
| **Wave D2.9–D3** | `100% 720p Quality K · 6.3–6.4k d` | 162,740 | 27.45 / 27.60 | 25.97 (20%) | 46.5 ms | 5,674M | 32.5 / 19.8 | 151 | **D3 STUTTER FIX** — 18 DXILs + 14 crash guards + `0` unex; `mip0_shed` (8G) & `hand_over` cost `-1.19` std. |
| **Wave D3.1** | `100% 720p Quality K · 7.56k d` | 22,528 | 28.30 / 28.80 | **27.94** (54%) | 43.6 ms | 5,867M | 28.0 / 14.7 | 82 | **CLIFF & MAX KING** — `28.99` std, **`27.94 >5.85G` (`24.0` floor)**, **`102.5 ms` max**, `19.1` submits/f; still `53.6% >5.85G`. |
| **Wave D3.2–3.3** | `100% 720p Quality K · 6.7–8.0k d` | 63,384 | 27.86 / 28.50 | 25.87 (22%) | 45.6 ms | 5,456M | 44.4 / 22.6 | 152 | **LESSONS LEARNED** — 4 MiB RT bench shrink caused 109 reallocs; `V2Dry` proved standalone RT/DS alias caps `~3 MiB`. |
| **Wave D3.4** | `100% 720p Quality K · 6.69k d` | 24,328 | 27.54 / 27.90 | 25.65 (23%) | 47.1 ms | 5,597M | 36.6 / 12.6 | 227 | **CLEAN RECYCLE** — Monotonic `16M` RT bench + 3-tier RT/DS recycle (`31` parked) + size-tiered W8 (`73.2%`); `12.6` hitch! |
| **Wave D3.5** | `100% 720p Quality K · 5.98k d (N)` | 27,328 | **28.98 / 30.00** | 25.70 (4.6%) | **33.9 ms** | 5,546M | **13.9 / 13.2** | **0.0** | **NIGHT & STUTTER KING** — `field` low-pack + pre-cliff `mip0` + `NV disable-profiling`: **`0.0` drv, `59.5 ms` p99.9, `5,966M` pk!** |
| **Gated V4*** | **`100% 720p Quality K · 7.42k d`** | **42,328** | **28.90 / 29.90** | **26.59** (4.9%) | **34.8 ms** | **5,210M** | **32.4 / 17.6** | **0.0** | **V4 ENGINE KING** — **`29.17` draw-std**, **`28.29 / 29.90` Extreme `8.5k+`**, **`-657M` VRAM**, **`0.0` drv**, **`106` PSO** + **61+ F10 knobs!** |

*(Direct V4 `v7.0.34` soak verification across `191,840` additional frames: `43-min` `75,628f` DLSS Balanced Preset M run = **`29.01 avg / 30.00 med FPS, 34.3 ms p99, 5,308M med (1.7% >5.85G), 34 RT/DS recycle hits, 0.0 drv`**; `29-min` `50,428f` `100%` Night DLSS Quality run = **`28.24 avg / 29.20 med FPS, 14.9 hitches/10k, 22.8 longs/10k, 0.0 drv`**!)*

---

## Honest Engineering Scorecard — What Worked, What Partially Works, What Remains

<div align="center">
  <img src="docs/assets/03-system-scorecard.png" alt="Darkmode Honest Engineering Scorecard — Prosecco Gated V4 Proven Breakthrough Wins, Honest Tradeoffs, Known Caveats & Unsolved Frontiers" width="100%" />
</div>

### Everything Built, Verified & Shipped Since Wave D3.1 (`v7.0.26` → **Prosecco Gated V4 `v7.0.34`**)

- **Waves D3.4 → D3.5 Core Engine Breakthroughs (`v7.0.29` → `v7.0.31`, carried unchanged into V4):**
  - **−657 MiB Median VRAM & −91% Over-Cliff Time (`53.6% → 4.9% >5.85G`):**
    - **Monotonic 16 MiB RT Bench (`rays.rs`):** Replaced D3.2/D3.3's churn-prone 4 MiB bench shrinking (which caused 109 realloc transitions & `-1.3 FPS`) with a zero-churn monotonic `16 MiB` RT bench.
    - **3-Tier `CommittedRecycleCache` Preserved Across Gentle Trims (`textures.rs` / `cardmem`):** Fixed Views-delayed drop parking and preserved recycled committed RT/DS handles across gentle pre-cliff `trim_empties()` sweeps — jumping from `0` hits to **`22` hits / `84` parked** in D3.6 and **`34` hits / `75` parked** in V4 soak!
    - **Size-Tiered W8 Cold RT/DS Eviction & `PoolOnly` Default:** Cut W8 repromote churn from **`82.0% → 64.5%–66.3%`** while avoiding futile small-surface ping-pong.
    - **`field.rs` Low-Block Packing + Pre-Cliff `mip0_shed` + HF29 `FAST_TRACE + 16f`:** Tightened heap packing and shifted `mip0_shed` smoothly ahead of the 6 GB cliff, slashing sheds **`−86%`** (`1,266 → 169`, `726 → 103 MiB`; `87 / 53 MiB` in D3.5 Night) while keeping local VRAM at **`5,210 MiB` median** (`−657 MiB` vs D3.1).
  - **NVIDIA Driver Background Profiling Eliminated (`NV disable-profiling`):** Reduced NVIDIA driver background thread work (`driver's own threads worked`) from **`82–227 ms/s → 0.0 ms/s`** across every single window of `D3.5`, `D3.6`, and all `V4` soaks (`195,812` consecutive frames at `0.0 ms`!).
  - **D3.2/D3.3 Forensic Lessons Reverted Cleanly:** Reverted `files_card` Defrag V2 (opt-in OFF) and `reads.rs` `150 ms` hold (`0 ms`), and proved via `AliasManager V2Dry` that standalone RT/DS heap aliasing only yields `~3 MiB` on GTA VI (`34` big RTs are cross-frame temporal `pcr`, `14` touch async compute).
- **Waves D3.5-Capture → D3.6 → D3.7 (**Prosecco Gated V4 `v7.0.34`**) — 61+ Native F10 Controls & Capture V2.1:**
  - **New F10 *Advanced Options* Tab (`52` Native RAGE Settings):** Cleanly wired directly to RAGE's live `0x6F8` `CSettings` block (`ambient_lighting_quality`, `water_reflection_quality`, `water_refraction_quality`, `scattering_volume_quality`, `volumetrics_raymarch_quality`, `particle_lighting_quality`, `terrain_shadow_quality`, `terrain_quality`, `hair_quality`, `pop_ped_density_tier`, `pop_vehicle_density_tier`, `ai_behavior_quality`, `ai_timeslicing_quality`, `hdr_filmic_mode`, `rage_anisotropic_filtering`, `vram_budget_cap`, `stream_pool_budget`, `anisotropic_filtering`, `console_preset`, `async_pipeline_compile`, and more).
  - **9 Assembly-Verified Graphics Sub-Pass Controls (`engine/subpass.rs`, `engine/ultra.rs`, `panels/vram_delta.rs`):** Disassembled directly from `game_scarlett_master.exe` with live MB VRAM previews and **zero impact on Series S stock when left at `default`**:
    - `sun_shadow_resolution` (`1280 / 1536 / 2048 / 4096`)
    - `bounced_light_detail` (GI screen-probe density & radiance clipmaps: `Low / Medium / High / Ultra`)
    - `gi_update_rate` (`Reduced 25% / Reduced 50% / Default / Fast`)
    - `full_res_reflections` (`Off / On`) & `highlights_in_reflections` (`Off / On`, live `+0xC2`)
    - `cloud_shadows` (`512 / 768 / 1536 / 2048`)
    - `rt_denoiser_quality` (`Low / Medium / High`, live spatial pass count & temporal blend)
    - `glass_blur_refraction` (`Off / Low / High`)
    - `wake_distance` (`128m / 192m / 256m / 256m ultra` — **avoid `64m` in V4**, see warning above!)
  - **RAGE Capture V2.1 (`settings/capture.rs`):** Automatically captures live `0x6F8` CSettings diffs, watched globals, and **`2,566` live RAGE float tunables** from `bss+0x9aa53c0` (`rage_tunables_capture.json`) to unlock even more native controls in V4.1+.

---

## Draw-Standardized 720p Matrix & Honest Receipts

<div align="center">
  <img src="docs/assets/04-draw-band-and-v4.png" alt="Darkmode Pure 720p DLSS Quality K FG-OFF Draw-Standardized Matrix and Honest Draw-Matched, Paired & V4 Soak Receipts" width="100%" />
</div>

### Build Integrity & Automated Verification Receipts (Prosecco Gated V4 `v7.0.34-gated-d3.7`)
- **Automated Unit & Matrix Verification (`D37_TESTS_ALL_GREEN`):** `larp-game` `25 / 25` PASS; `tequila-pc` Default-ON + All-Kill-Switches-OFF `0` failed; Wave D3.1–D3.5 hardware `TEQUILA_D3D_DEBUG=1` core engine matrix verified with `0` D3D12-Debug complaints.
- **Integrity & Hygiene:** `0` forbidden file diffs (`crates/larp-shader-native`, `crates/larp-pack`, `render/limit.rs`, `engine/textures.rs` byte-for-byte untouched), `Prosecco-Reblur.dll` SHA-256 verified (`8a9fe4...b3bb49`), paired `v7.0.34-gated-d3.7` Build ID across all binaries, `0` debug build artifacts, `0` Rust/EXE username leaks.

---

## Full Honest Benchmark Report (Darkmode)

View the complete interactive darkmode HTML report at **[`docs/prosecco_v7_honest_benchmark.html`](docs/prosecco_v7_honest_benchmark.html)**, or inspect the full high-resolution infographic below:

<details open>
<summary><strong>Full High-DPI Darkmode Benchmark Infographic (<code>docs/prosecco_v7_honest_benchmark.png</code> — click to zoom)</strong></summary>

<br />

<p align="center">
  <a href="docs/prosecco_v7_honest_benchmark.png">
    <img src="docs/prosecco_v7_honest_benchmark.png" alt="Full Prosecco Gated V4 (v7.0.34) vs Wave D3.1, D2.8 & Stock V7 Darkmode Honest Benchmark Infographic" width="100%" />
  </a>
</p>

</details>

---

## Safe Runtime Kill-Switches

Every major subsystem across Waves A → V4 (`D3.7`) can be toggled independently via environment variables for instant A/B testing or bisection:

<details>
<summary><strong>Click to expand complete kill-switch table</strong></summary>

| Wave | Environment Variable | Default | Effect When Overridden |
| :--- | :--- | :--- | :--- |
| **V4 (D3.6–D3.7)** | `PROSECCO_CAPTURE_CVARS=0` / `PROSECCO_SUBPASS_HOOKS=0` | `1` / `1` | Disables RAGE Capture V2.1 tunable dump / disables D3.7 sub-pass override hooks |
| **D3.4–D3.5** | `LARP_PC_RTDS_RECYCLE=0` / `LARP_PC_FIELD_LOW_PACK=0` | `1` / `1` | Disables 3-tier `CommittedRecycleCache` / reverts `field.rs` low-block packing |
| **D3.4–D3.5** | `LARP_PC_NV_NO_PROF=0` / `LARP_PC_DEFRAG_V2=1` | `1` / `0` | Re-enables NVIDIA driver profiling threads / opts into Defrag V2 (default OFF) |
| **D3.1** | `LARP_PC_MIP0_SHED=0` / `LARP_PC_HAND_OVER=1` | `1` / `0` | Disables pre-cliff GPU mip-0 pressure shedder / opts into early 8-list graphics batch flushes |
| **D3** | `LARP_RT_CACHE_IB=0` / `LARP_PC_RT_V2=0` | `1` / `1` | Disables 32 MiB RT `ib_cache` / disables DXR `prebuild.rs` L2 size-query cache |
| **D3** | `LARP_PC_ROAD_NORMALS=0` / `LARP_TREE_FAR_FADE=0` | `1` / `1` | Disables `d4f7cbbb` road normal override / reverts `50 m → 25 m` far-tree crossfade |
| **D3** | `LARP_VEHICLE_SEARCH_GUARD=0` / `LARP_PC_NATIVE_SHADERS=0` | `1` / `1` | Disables vehicle-search crash guard / disables all native DXIL shader overrides |
| **D2.9** | `PROSECCO_STREAM_STARVE_PULSE=1` / `PROSECCO_RTDS_POOL=0` | `0` / `1` | Opts into stream-starve pulse (default OFF) / disables `< 1 MiB` pooled small RT/DS slab |
| **D2.9** | `PROSECCO_ANISO_SMART=0` / `PROSECCO_ZEN4_PLACEMENT=0` | `1` / `1` | Reverts smart `16×/8×` sampler filter / disables Zen 4 priority-only placement |
| **D2.8a** | `PROSECCO_ROAD_TILES=0` / `LARP_PC_STATIC_ANISO=0` | `1` / `1` | Disables `V722_ROAD_TILES` compute pass / static shader sampler AF hook |
| **D2.8a** | `LARP_PC_MESH_2EE0=1` / `LARP_TREE_FADE=0` | `0` / `1` | Re-enables `2ee026ab` mesh override / reverts `10 m → 5 m` tree imposter crossfade |
| **D2.8a** | `LARP_PC_SAMPLER_CLAMP=0` / `LARP_SPACE_ORDINARY_AT=0` | `1` / `1` | Disables unwritten sampler clamp / ReBAR `ordinary_at` fallback preservation |
| **D2.8b** | `PROSECCO_HF29_RT_GUARD=0` / `PROSECCO_PIPELINE_PATIENCE=0` | `1` / `1` | Disables NVIDIA `0xb` BLAS guard + compact updates / bounded PSO `Patience` |
| **D2.8b** | `LARP_PC_BUF_SIMD_OPT=0` / `LARP_PC_BARRIER_OPT=0` / `LARP_PC_LIGHTING_OPT=0` | `1` / `1` / `1` | Disables AVX2 dirty-edge trim / bloom barrier & UAV defer / direct placed lighting buffer |
| **D2.8b** | `LARP_PC_RECORD_OPT=0` / `LARP_PC_QUEUE_COALESCE=0` / `LARP_PC_JOB_OPT=0` | `1` / `1` / `1` | Disables stack/cursor recorder / cross-list copy coalescing / 64-bit `wake_mask` jobs |
| **D2.8b** | `LARP_PC_SPACE_OPT=0` / `LARP_PC_FILES_OPT=0` / `LARP_PC_RT_OPT=0` | `1` / `1` / `1` | Disables lock-free `space` bitmap / static `files` schedules / unified RT batch decodes |
| **D2.8c** | `LARP_PC_DSTORAGE_OPT=0` / `PROSECCO_READ_HELP=0` | `1` / `1` | Disables O(1) read overtake & urgent slot / busy-worker read help wakeups |
| **D2.8c** | `PROSECCO_RAM_UNUSED_HEAPS=0` / `PROSECCO_PROMISE_LIMIT=0` | `1` / `1` | Disables `DiscardVirtualMemory` boot RAM reclaim / commit-limit guard |
| **D2.8c** | `PROSECCO_PREPARE_MEMORY_GUARD=0` / `LARP_PC_STALE_CACHE_REPAIR=0` | `1` / `1` | Disables prepare OOM quarter-worker retry / one-shot stale PSO cache self-heal |
| **D2.8c** | `LARP_PC_AUDIO_OPT=0` / `LARP_PAD_IDLE_POLL=0` / `LARP_OVERLAY_HIDDEN_SKIP=0` | `1` / `1` / `1` | Disables off-lock film log / 16 ms idle pad poll / hidden overlay skip |
| **D2.5–D2.7** | `LARP_PC_SPILL_TRIM=0` / `LARP_RESIDENCY_PRIORITY=0` / `LARP_COLD_RTDS_DEMOTE=0` | `1` / `1` / `1` | Disables closed-loop `SpillGuard` / 5-tier WDDM residency / 600f cold RT/DS demotion |
| **D1 / D2** | `LARP_REBLUR_HITDIST=0` / `LARP_REBLUR_TOKSVIG=0` / `LARP_VIEW_CACHE=0` | `1` / `1` / `1` | Reverts `V716_REBLUR` upgrades / disables ring view cache |
| **Launcher Play** | `LARP_PC_JOB_LOOK` / `LARP_PC_TEXTURE_BIAS` / `LARP_ANISO_ALL` | `15x2` / `soft` / `1` | Any user-set shell/batch env value automatically overrides the launcher default |

</details>

---

## Documentation, Credits & Attribution

**Prosecco Gated V4** is built upon and gratefully credits the open-source ecosystem and community contributors behind the native PC runtime:

- **Prosecco** (up to `v7.5.0`) — Core V7 Native D3D12 architecture, `V716_REBLUR` NVIDIA NRD v4.18.0 integration, `V722_ROAD_TILES`, `V72_HF29` NVIDIA BLAS guard, launcher/F9/F10 UI, presets, and weather/rain pipelines.
- **Tequila** (`recompdev/tequila` by **recompdev**, **Xmarc** & contributors, `v0.7.0` → `v0.8.2` → `V1`) — Selectively Zero-Trust Gate 0–7 audited ports including the 18 `af14da5a` native DXIL shader optimizations, `de7884ac` RT `ib_cache`/`update_scratch`, `rays/prebuild.rs` L2 cache, `4d0edcad` preflight defrag, `60784eb6` 16 GB RAM `system/trim.rs`, CPU hot-path/allocator/futex/barrier/upload optimizations, and the 14 `b8632e4d` retail crash & visual pop-in guards (all tuned for 6 GB VRAM without V1's black-texture pop-in mechanisms).
- **CNF (`roystonfernz21` / `cnf` rework concepts)** — Architectural inspiration for typed VRAM pool telemetry, dynamic DXGI local-budget awareness, BLAS compaction + refit, smart sampler filtering, and 60+ granular native RAGE graphics/sub-pass cvars with live MB cost previews.
- **VODKA** (`skuza-oss/vodka`), **Hustler** (**CoinTosser**), **Darner** (**TrustNo1**), **LarpSandwich Native** (**MochaMishu**), **larp-more-better (LMB)**, **Whiskey** (**nerofrizzy**), **NEAT** (**clemthohere**), **SHADDER** (**shadder6**), **LARP Even Better**, **VIctory** (**Marvisak**), **larp-weather-fix** (**sov87**), **VI-Ultrawide** (**outcome**), **NVIDIA NRD v4.18.0 (REBLUR) / DLSS**, **AMD D3D12MA**, **Intel XeSS**, and every community contributor listed in **[CREDITS.md](CREDITS.md)** and **[native/UPSTREAM-ATTRIBUTION.md](native/UPSTREAM-ATTRIBUTION.md)**.

Additional guides:
- **[SETUP.md](SETUP.md)** — Reflection modes (`BEER + REBLUR`), frame generation, troubleshooting, and crash sharing.
- **[V7-BUILD.md](V7-BUILD.md)** — Complete Windows x64 build instructions, DXC shader compilation, and optional NVIDIA NRD v4.18.0 adapter build notes.
- **[TEST-VERSION.md](TEST-VERSION.md)** — Base V7 weather, atmospheric effects, and known limits.
- **[LICENSE](LICENSE)** — Free software under the **GNU General Public License, version 3 (GPL-3.0)**, with no warranty. Independent of the game's developers.

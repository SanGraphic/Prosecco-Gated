<div align="center">

# Prosecco Gated V4.2 — (Prosecco V7 Native `v7.0.36-gated-v4.2`)

**100% Series S+ native fidelity on 6 GB VRAM (RTX 4050 Laptop verified) — Strict paired `+0.63 FPS / −3.4 ms p99` over Released V4 (`49W/10T/23L`), `27.30 FPS` over-VRAM `>5.85G`, `0` PSO evictions (`6,103/6,144`), `24.3` longs/10k, `52.1%` W8 repromote, `0.0 ms` driver churn, `wake_distance=64m` boot crash FIXED, and `1,364,358` live frames audited across 44 runs.**

[![Version](https://img.shields.io/badge/Prosecco%20Gated-V4.2%20%C2%B7%20v7.0.36-2ea060?style=for-the-badge)](https://github.com/SanGraphic/Prosecco-Gated/releases)
[![Frames Audited](https://img.shields.io/badge/Frames%20Audited-1%2C364%2C358%20%C2%B7%2044%20Runs-1e7e4b?style=for-the-badge)](#full-honest-benchmark-report)
[![Paired Sweep](https://img.shields.io/badge/Paired%20vs%20V4-%2B0.63%20FPS%20%C2%B7%200%20PSO%20Evicts-141720?style=for-the-badge)](#draw-standardized-720p-matrix--honest-receipts)
[![License: GPL v3](https://img.shields.io/badge/License-GPL--3.0-blue?style=for-the-badge)](LICENSE)

<br />

<a href="docs/prosecco_v7_honest_benchmark.png">
  <img src="docs/assets/01-hero-benchmark.png" alt="Prosecco Gated V4.2 (v7.0.36) vs Released V4, Wave D3.1 & Stock V7 Darkmode Hero Benchmark — Strict Paired +0.63 FPS / -3.4 ms p99 (49W/10T/23L), 27.30 >5.85G, 0 PSO Evictions, 24.3 Longs/10k, 52.1% W8 Repromote, 0.7 Tex Stalls/10k, 0.0 ms Driver Churn, 1,364,358 Live Frames" width="100%" />
</a>

</div>

---

> [!IMPORTANT]
> **Brutally Honest Benchmark Note:** Every metric below is parsed verbatim from live RTX 4050 Laptop 6 GB gameplay logs (`5,920 MiB` physical / `5,152 MiB` DXGI budget, Driver `610.91`, Ryzen 5 8645HS, 16 GB DDR5-5600, Windows 11 26200, 100% Series S+ native fidelity, 720p DLSS Quality K, High RT + NRD REBLUR, FG OFF).
> - **On strict paired scene loads (`±250` draws & `±150 MiB` VRAM forced equal, `n=82` pairs):** **Prosecco Gated V4.2 (`session-1798707914875`) strictly beats Released V4 (`D3.6`) by `+0.63 FPS` and `−3.4 ms` p99 (`28.53 vs 27.90`, `49W / 10T / 23L`)** — winning both `<= 5.85G` (`+0.61 FPS`, `−3.1 ms`) and `> 5.85G` (`+0.81 FPS`, `−1.9 ms`) — and beats V4.1 by **`+0.61 FPS`** (`45W / 10T / 18L`).
> - **Honest route caveat:** V4.2's `8.2 min` playtest (`15,628` frames, `7,408` avg draws) jumped straight into dense downtown Vice City (`20.2% > 5.85G`, `5,605M` med), whereas Released V4's `23 min` D3.6 run spent its first `11.5 min` at `5,098–5,184 MiB` (`4.9% > 5.85G`). That route difference makes V4.2's unmatched raw/std (`28.39 / 28.72`) and hitches/10k (`25.6`) look lower than D3.6's 23m average — while V4.2 **beats D3.6's real 2nd-half driving (`28.39` @ `7,408d` vs `28.17` @ `7,076d`)**, **wins all 3 core draw tiers (`5–7k`, `7–8.5k`, `8.5–9.5k`)**, **lifts `>5.85G` to `27.30 FPS`**, and sets all-time records on **PSO evictions (`0`)**, **long frames/10k (`24.3`)**, **tex stalls (`0.7/10k`)**, **recycle hit rate (`47.6%`)**, and **W8 repromote (`52.1%`)**.
> - **Fixed from V4:** The `wake_distance = 64m` boot crash is **100% eliminated** (unsafe `-1` tier removed, `+0x60C` clamped `>= 0.0`, legacy `64m` INI/env auto-migrated safely to `128m`), explicit `bounced_light_detail = medium` is now strictly **0-byte zero-touch** (`rt_fields_patched=2` vs `8`), and Capture V2.1 is opt-in OFF (`LARP_DUMP_RAGE_CVARS=1` enables).

## Quick Start (Plug & Play Release)

1. Download **`Prosecco-Gated-V4.2-Windows-x64.zip`** from [**GitHub Releases**](https://github.com/SanGraphic/Prosecco-Gated/releases) and extract it into a new writable folder. *(Standalone `Prosecco-Launcher.exe`, `prosecco.exe`, the clean source archive `Prosecco-Gated-V4.2-source.zip`, and `SHA256SUMS.txt` are also attached to each release.)*
2. Run **`Prosecco-Launcher.exe`** and point it to your own compatible Xbox Series S game copy (`1.0.2.1`).
3. On first run (or under **Graphics preset**), select **`6 GB Series S 1:1`** — pre-configured with our exact verified settings, **`native/Prosecco-Reblur.dll`** (NVIDIA NRD v4.18.0 specular denoiser) pre-bundled inside the Windows release ZIP, and all Prosecco Gated V4.2 engine + launcher defaults active automatically (no `.bat` file needed).
4. Click **Prepare shaders** (or **Play** directly). Press **F9** for live FPS/VRAM telemetry and **F10** for live settings — including the **Advanced Options** tab (`52` native RAGE cvars + `9` assembly-verified sub-pass knobs with live MB VRAM deltas).

> [!NOTE]
> **Zero copyrighted game files are included.** `Prosecco-Native-V7.exe`, `render.pack`, and `render.pipelines` are generated locally from your own game files. All forbidden shader-translator/pack/limit files (`crates/larp-shader-native`, `crates/larp-pack`, `native/crates/tequila-pc/src/render/limit.rs`, `native/crates/tequila-pc/src/engine/textures.rs`) remain **byte-for-byte identical** to stock Prosecco V7.

---

## Default `6 GB Series S 1:1` Preset (Plug & Play)

Stock Prosecco V7's 6 GB preset downgraded `draw_scale` to `50%` (and previously hardcoded `lod_scale=0.5`, breaking the draw-distance slider), dropped `texture_detail` to `1 level down` / `-2`, enabled VRS, capped VRAM artificially at `5000 MiB`, used `DLSS Balanced`, and left `BEER + REBLUR` off.

**Prosecco Gated V4.2** ships **`6 GB Series S 1:1`** as the default 6 GB first-run & factory template (`launcher/src/graphics-template.json`, `fit.rs`, `graphics-preset.ts`, `process/environment.rs`):

| Category | Stock V7 6 GB Preset | Prosecco Gated V4.2 **`6 GB Series S 1:1`** |
| :--- | :--- | :--- |
| **Upscaling & Render Res** | DLSS Balanced (`default`) | **DLSS Quality (`1280×720 → 1080p`, Model `K`)** (DLSS Balanced + Preset `M` also verified!), sharpening `off` |
| **Textures & Draw Distance** | `1 level down`, `draw_scale=50%`, `autoDraw=true` | **`texture_detail=full`**, **`draw_scale=100%`**, **`autoDraw=false`** (native `lod_scale=1.0`), **`10 m` imposter / `50 m` far tree crossfade** |
| **Crowds, Traffic & Shadows** | Trimmed (`bvh=low`, `vrs=on`, `local/rt shadows=low`) | **`100%` crowds & traffic**, **`vrs_enabled=off`**, **`shadow_particle_shadows=on`**, **100% native Series S engine quality** |
| **RT Reflections, BLAS & Roads** | `BEER Performance` (no REBLUR) | **`BEER + REBLUR`** (`V716_REBLUR traced+toksvig`) + **HF29 `FAST_TRACE+16f`** + **`V722_ROAD_TILES`** + **Smart `16×`/`8×` AF** |
| **PSO & RT/DS Memory** | `5,120` PSO cap (mid-play evictions), 0 recycle | **`6,144` PSO cap (`4,800` zero-bloat boot pre-load, `0` evictions)** + **quad-buffered `36 MiB` RT/DS recycle with 3-sweep severe hysteresis** + **`space_slack >= 12 MiB` guard** |
| **F10 Native Controls** | Minimal basic menu | **61+ live/boot F10 controls** (52-option **Advanced Options** tab + 9 assembly-verified RT/GI/shadow/water sub-pass knobs with live MB cost previews; `wake_distance` 100% crash-safe) |
| **Frame Pacing & Latency** | `60 FPS` target, Reflex `on`, `cardBudget=5000 MiB` | **`30 FPS` locked** (`frame_rate=30`, `desired_fps=30`), **FG OFF** (XeSS 2× ready on toggle), **Reflex `boost`**, **`cardBudget=Auto`** (native DXGI) |
| **Automatic Play Env Defaults** | Manual `.bat` required | **`LARP_PC_JOB_LOOK=15x2`**, **`LARP_PC_TEXTURE_BIAS=soft`**, **`LARP_ANISO_ALL=1`** injected automatically on native Play (user overrides always win) |

---

## Phase-by-Phase Progression (Very First Build → Prosecco Gated V4.2)

<div align="center">
  <img src="docs/assets/02-progression-chart.png" alt="Darkmode Phase-by-Phase Progression Chart across 33 Live Milestone Sessions — Stock 6GB Preset, 624p Full Fidelity, and Pure 720p DLSS Quality K through Wave D3.1, Released V4, V4.1, and Prosecco Gated V4.2" width="100%" />
</div>

| Phase / Build | Fidelity & Route | Frames | Avg / Med FPS | `>5.85 GiB` FPS (%) | Present p99 | Med VRAM | Longs / Hitch (10kf) | True Drv Avg | Honest Engineering Outcome |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| **Stock V7 #1 (F1)** | `720p M · 2×FG · tex -2 · lod 0.5` | 38,400 | 27.72 / 28.45 | 20.64 | 46.0 ms | ~5,800M | 61.7 / — | 988* | **BASELINE** — Downgraded 6 GB preset (half draw dist, no REBLUR); 639 SL warns, 4.87s PSO wait. |
| **Pre-D / C.1** | `624p Bal K · FG OFF · Full` | 31,800 | 29.24 / 30.00 | 28.32 | 34.3 ms | ~5,600M | 53.1 / — | 160* | **624P PEAK** — Fixed Wave C L0 cliff (`-750M`); 70.8% locked at 624p; 9.6M tex-global prunes. |
| **Wave D2.4–D2.6** | **`100% 720p Quality K · FG OFF`** | 158,570 | 27.94 / 28.70 | 26.98 | 45.2 ms | ~5,750M | 42.9 / — | 149 | **720P RAMP** — Closed D2 deadlock, restored ring cache (`128M`), 5-tier WDDM residency (`+4.8 >5.85G`), `pin_range`. |
| **Wave D2.7.2–4** | `100% 720p Quality K · 5.83k d` | 68,428 | 28.37 / 29.00 | 27.16 | 42.1 ms | ~5,700M | 26.2 / — | 92 | **38M MARATHON** — Closed-loop SpillGuard; lowest pre-D3 longs (`26.2/10k`) & drv (`92`); 300f W8 repromoted `82.9%`. |
| **Wave D2.8** | `100% 720p Quality K · 6.29k d (N)` | 13,528 | 28.68 / 29.85 | 26.64 (25%) | 36.7 ms | 5,692M | 38.4 / 26.8 | 139 | **PRIOR PACING** — 33 upstream ports: `28.62` draw-std, `36.7 ms` p99, `54.5%` locked (`100%` night). |
| **Wave D3.1** | `100% 720p Quality K · 7.56k d` | 22,528 | 28.30 / 28.80 | **27.94*** (54%) | 43.6 ms | 5,867M | 28.0 / 14.7 | 82 | **MAX SPIKE KING** — `28.99` std, **`102.5 ms` max**, `14.7` hitch; still `53.6% >5.85G` & `82%` W8 churn. |
| **Wave D3.5** | `100% 720p Quality K · 5.98k d (N)` | 27,328 | **28.98 / 30.00** | 25.70 (4.6%) | **33.9 ms** | 5,546M | **13.9 / 13.2** | **0.0** | **NIGHT & STUTTER KING** — `field` low-pack + pre-cliff `mip0` + `NV disable-profiling`: **`0.0` drv, `59.5 ms` p99.9!** |
| **Released V4 (D3.6)** | `100% 720p Quality K · 7.42k d (23m)` | 42,328 | 28.90 / 29.90 | 26.59 (4.9%) | 34.8 ms | **5,210M** | 32.1 / 17.6 | **0.0** | **23M MIXED KING** — `29.17` std, 61+ F10 knobs; 2nd-half driving `28.17`; `121–503` PSO evicts & `64m` crash. |
| **Gated V4.1** | `100% 720p Quality K · 6.97k d (10m)` | 19,528 | 28.05 / 28.70 | 25.88 (13.6%) | 44.7 ms | 5,515M | 47.3 / 23.7 | **0.0** | **HF29 A/B PROOF** — Fixed `64m` crash & `space_slack>=12M`; reverting HF29 to `FAST_BUILD` cost `−0.6..−1.0 FPS`. |
| **Gated V4.2** | **`100% 720p Quality K · 7.41k d (8m)`** | **15,628** | **28.39 / 28.80** | **27.30** (20.2%) | **44.2 ms** | **5,605M** | **24.3 / 25.6** | **0.0** | **PAIRED & SUBSYS KING** — **`+0.63` paired vs V4 (`−3.4 ms`, `49W/10T/23L`), `0` PSO evicts, `24.3` longs, `52.1%` W8, `0.7` tex, `0` crashes!** |

---

## Honest Engineering Scorecard — What Worked, What Remains

<div align="center">
  <img src="docs/assets/03-system-scorecard.png" alt="Darkmode Honest Engineering Scorecard — Prosecco Gated V4.2 Proven Wins, Route Nuance & Remaining Frontiers" width="100%" />
</div>

### Everything Built, Verified & Shipped in Waves V4.1 → **Prosecco Gated V4.2 (`v7.0.36-gated-v4.2`)**

- **Restored Live-Proven HF29 `FAST_TRACE` (`0x5/0x25`) + `16f` Refit Period (`render/rays.rs`, `render/structures.rs`):**
  - Live RTX 4050 A/B data across D3.4/V4.1 (`FAST_BUILD 0x9/0x29`, `64/128f`) vs D3.5/D3.6/V4.2 (`FAST_TRACE 0x5/0x25`, `16f`) proved tighter SAH dynamic BVHs + 16-frame AABB reset deliver **`+0.61 to +0.63 FPS` and `−1.8 to −3.4 ms` p99** on identical `(draws, VRAM)` scenes and **`27.30 FPS`** over `5.85G` (`+0.71` vs Released V4, `+1.42` vs V4.1). `PROSECCO_HF29_FAST_TRACE=0` and `PROSECCO_HF29_REFIT_PERIOD=<N>` remain clean kill-switches.
- **Zero Mid-Play PSO Eviction Stutters with Zero Boot Bloat (`render/pipelines.rs`, `render/programs.rs`):**
  - Raised `KEPT_SMALL_VRAM` `5,120 → 6,144` (`KEPT_SMALL_VRAM_LIFTED` `5,632 → 6,656`) and `warm_ceiling` `5,056 → 6,080` while keeping startup `ahead_ceiling` strictly capped at `4,800`.
  - Live result: **`0` PSO evictions** (`6,103 / 6,144` resident, `1,205` background disk-warmed) vs `121` (D3.6), `228` (V4.1), and `503` (V4-B), slashing PSO long frames from **`19–25 → 2`** (`23 ms` total) with **`0 MiB` extra local VRAM** (`894 MiB` driver/other vs `926–947 MiB`).
- **Quad-Buffered `CommittedRecycleCache` + 3-Sweep Severe Hysteresis (`render/textures.rs`):**
  - Healthy-VRAM cap bumped `32 → 36 MiB` (`8` entries, `4` per key) so quad-buffered `1920×1088` film/cutscene RTs park without mutual eviction, paired with 3-sweep severe hysteresis (`> +128 MiB` keeps up to 2 film RTs across transient 1–2 sweep cutscene spikes while 3 consecutive sweeps or `> +256 MiB` still drain to `0 MiB`).
  - Live result: **47.6% recycle hit rate (`10/21`)**, **`0.7` `tex >= 5 ms` stalls/10k** (`1` stall vs `17` in D3.6 — `−83%`), **`24.3` all-long-frames/10k** (all-time low on full-city driving), and **`52.1%` W8 repromote** (`48d/25p`, `135 MiB` cold — all-time low).
- **`wake_distance = 64m` Boot Crash Eliminated (`larp-game/settings.rs`, `tequila-pc/settings`):**
  - Removed the unsafe `64m` (`-1`) tier, clamped `+0x60C >= 0.0` defensively on both apply & live-change paths, and auto-migrated legacy `wake_distance = 64m` INI/env entries cleanly to `128m` (`0`).
- **Explicit `bounced_light_detail = medium` Strictly Zero-Touch (`engine/subpass.rs`):**
  - `gi_resolution = 1` (`medium` = Series S stock) now leaves all stock rows untouched byte-for-byte (`rt_fields_patched=2` vs `8` in V4/V4.1, preserving Row 0 `Q0` `mult=2, clipmaps=3`).
- **Pre-Cliff `space_slack` Floor & Capture V2.1 Hygiene (`render/card.rs`, `settings/capture.rs`, `render/samplers.rs`):**
  - Raised `PRE_CLIFF_MIN_AGE` `1.5s → 2.5s` and preserved `>= 3` warm `space` heaps (`12 MiB`; `>= 2` even in severe overcommit), keeping `space_slack >= 10 MiB` (eliminating V4-B's `0 MiB` buffer cliff).
  - Switched Capture V2.1 (`LARP_DUMP_RAGE_CVARS`) to opt-in OFF (`0.00 ms` boot/live-edit overhead by default) and fixed `aniso_smart` telemetry & dynamic `TEQUILA_BUILD_ID` logging.

---

## Draw-Standardized 720p Matrix & Strict Paired Receipts

<div align="center">
  <img src="docs/assets/04-draw-band-and-v42.png" alt="Darkmode Pure 720p DLSS Quality K FG-OFF Draw-Standardized Matrix and Strict Paired Receipts — V4.2 vs Released V4 (+0.63 FPS, -3.4 ms p99, 49W/10T/23L) & V4.1 (+0.61 FPS)" width="100%" />
</div>

### Build Integrity & Automated Verification Receipts (Prosecco Gated V4.2 `v7.0.36-gated-v4.2`)
- **Automated Live GPU & Unit Matrix (`TEQUILA_D3D_DEBUG=1`, RTX 4050, `--test-threads=1`):**
  - `larp-game` `settings::`: **`25 / 25` PASS**
  - `tequila-pc` Default-ON + Kill-Switch-OFF + Opt-In-ON (34 suites): **`409 / 409` PASS, `0` failed** — including live GPU DXR `render::recorder::tests::structures::` (`9/9` ON, `9/9` `PROSECCO_HF29_FAST_TRACE=0`, `9/9` `OFF-RT`), `render::pipelines::` (`30/30` ON/OFF), `render::programs::` (`5/5` ON/OFF), `render::textures::` (`15/15` ON/OFF), and `engine::subpass::` (`2/2`).
- **Integrity & Hygiene:** `0` forbidden file diffs (`crates/larp-shader-native`, `crates/larp-pack`, `render/limit.rs`, `engine/textures.rs` byte-for-byte untouched), `native/Prosecco-Reblur.dll` SHA-256 verified (`8a9fe4...b3bb49`), paired `v7.0.36-gated-v4.2` Build ID across all 4 binaries, `3/3` embedded native BLAKE3 hashes verified inside `prosecco.exe`, `0` debug build artifacts, `0` Rust/EXE username leaks.

---

## Full Honest Benchmark Report (Darkmode)

View the complete interactive darkmode HTML report at **[`docs/prosecco_v7_honest_benchmark.html`](docs/prosecco_v7_honest_benchmark.html)**, or inspect the full high-resolution infographic below:

<details open>
<summary><strong>Full High-DPI Darkmode Benchmark Infographic (<code>docs/prosecco_v7_honest_benchmark.png</code> — click to zoom)</strong></summary>

<br />

<p align="center">
  <a href="docs/prosecco_v7_honest_benchmark.png">
    <img src="docs/prosecco_v7_honest_benchmark.png" alt="Full Prosecco Gated V4.2 (v7.0.36) vs Released V4, Wave D3.1 & Stock V7 Darkmode Honest Benchmark Infographic" width="100%" />
  </a>
</p>

</details>

---

## Safe Runtime Kill-Switches

Every major subsystem across Waves A → **V4.2 (`v7.0.36`)** can be toggled independently via environment variables for instant A/B testing or bisection:

<details>
<summary><strong>Click to expand complete kill-switch table</strong></summary>

| Wave | Environment Variable | Default | Effect When Overridden |
| :--- | :--- | :--- | :--- |
| **V4.2** | `PROSECCO_HF29_FAST_TRACE=0` / `PROSECCO_HF29_REFIT_PERIOD=<N>` | `1` / `16` | Reverts HF29 dynamic BLAS to `0x9/0x29` (`FAST_BUILD`) / sets custom refit cadence |
| **V4.2** | `LARP_PC_RENDER_PIPELINES=<N>` / `LARP_DUMP_RAGE_CVARS=1` | `6144` / `0` | Overrides small-VRAM PSO residency cap / opts into RAGE Capture V2.1 tunable dump |
| **V4 (D3.6–D3.7)** | `PROSECCO_SUBPASS_HOOKS=0` / `PROSECCO_VRAM_DELTAS=0` | `1` / `1` | Disables D3.7 sub-pass override hooks / disables live F10 MB VRAM delta labels |
| **D3.4–D3.5** | `LARP_PC_RTDS_RECYCLE=0` / `LARP_PC_FIELD_LOW_PACK=0` | `1` / `1` | Disables quad-buffered `CommittedRecycleCache` / reverts `field.rs` low-block packing |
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

**Prosecco Gated V4.2** is built upon and gratefully credits the open-source ecosystem and community contributors behind the native PC runtime:

- **Prosecco** (up to `v7.5.0`) — Core V7 Native D3D12 architecture, `V716_REBLUR` NVIDIA NRD v4.18.0 integration, `V722_ROAD_TILES`, `V72_HF29` NVIDIA BLAS guard, launcher/F9/F10 UI, presets, and weather/rain pipelines.
- **Tequila** (`recompdev/tequila` by **recompdev**, **Xmarc** & contributors, `v0.7.0` → `v0.8.2` → `V1`) — Selectively Zero-Trust Gate 0–7 audited ports including the 18 `af14da5a` native DXIL shader optimizations, `de7884ac` RT `ib_cache`/`update_scratch`, `rays/prebuild.rs` L2 cache, `4d0edcad` preflight defrag, `60784eb6` 16 GB RAM `system/trim.rs`, CPU hot-path/allocator/futex/barrier/upload optimizations, and the 14 `b8632e4d` retail crash & visual pop-in guards (all tuned for 6 GB VRAM without V1's black-texture pop-in mechanisms).
- **CNF (`roystonfernz21` / `cnf` rework concepts)** — Architectural inspiration for typed VRAM pool telemetry, dynamic DXGI local-budget awareness, BLAS compaction + refit, smart sampler filtering, and 60+ granular native RAGE graphics/sub-pass cvars with live MB cost previews.
- **VODKA** (`skuza-oss/vodka`), **Hustler** (**CoinTosser**), **Darner** (**TrustNo1**), **LarpSandwich Native** (**MochaMishu**), **larp-more-better (LMB)**, **Whiskey** (**nerofrizzy**), **NEAT** (**clemthohere**), **SHADDER** (**shadder6**), **LARP Even Better**, **VIctory** (**Marvisak**), **larp-weather-fix** (**sov87**), **VI-Ultrawide** (**outcome**), **NVIDIA NRD v4.18.0 (REBLUR) / DLSS**, **AMD D3D12MA**, **Intel XeSS**, and every community contributor listed in **[CREDITS.md](CREDITS.md)** and **[native/UPSTREAM-ATTRIBUTION.md](native/UPSTREAM-ATTRIBUTION.md)**.

Additional guides:
- **[SETUP.md](SETUP.md)** — Reflection modes (`BEER + REBLUR`), frame generation, troubleshooting, and crash sharing.
- **[V7-BUILD.md](V7-BUILD.md)** — Complete Windows x64 build instructions, DXC shader compilation, and optional NVIDIA NRD v4.18.0 adapter build notes.
- **[TEST-VERSION.md](TEST-VERSION.md)** — Base V7 weather, atmospheric effects, and known limits.
- **[LICENSE](LICENSE)** — Free software under the **GNU General Public License, version 3 (GPL-3.0)**, with no warranty. Independent of the game's developers.

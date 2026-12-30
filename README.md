<div align="center">

# Prosecco-Gated — Wave D3.1 (Prosecco V7 Native `v7.0.26-gated-d3.1`)

**100% Series S+ native fidelity on 6 GB VRAM (RTX 4050 Laptop verified) — Zero visual downgrades, Zero-Trust 8-Gate audited, 936,110 live gameplay frames across 28 runs, 0 crashes.**

[![Version](https://img.shields.io/badge/Prosecco%20V7-v7.0.26%20%C2%B7%20Wave%20D3.1-2ea060?style=for-the-badge)](https://github.com/SanGraphic/Prosecco-Gated/releases)
[![Frames Audited](https://img.shields.io/badge/Frames%20Audited-936%2C110%20%C2%B7%200%20Crashes-1e7e4b?style=for-the-badge)](#full-honest-benchmark-report)
[![Draw-Std Record](https://img.shields.io/badge/Draw--Std%20720p-28.99%20FPS%20%C2%B7%2014.7%20Hitch%2F10k-141720?style=for-the-badge)](#draw-standardized-720p-matrix--paired-matching-receipts)
[![License: GPL v3](https://img.shields.io/badge/License-GPL--3.0-blue?style=for-the-badge)](LICENSE)

<br />

<a href="docs/prosecco_v7_honest_benchmark.png">
  <img src="docs/assets/01-hero-benchmark.png" alt="Prosecco-Gated Wave D3.1 vs D3, D2.9.4, D2.8 & Stock V7 Darkmode Hero Benchmark — 28.99 Draw-Std FPS Record, 27.94 >5.85G Survival (24.0 Floor), 14.7 Hitches/10k, 102.5 ms Max Present, 63.7 ms jobs p99.9, 82 Drv Avg, 936,110 Frames, 0 Crashes" width="100%" />
</a>

</div>

---

> [!IMPORTANT]
> **Every single number in this repository is parsed verbatim from live `launcher.log` sessions across 28 runs (`936,110` real gameplay frames, `0` crashes)** on an **RTX 4050 Laptop 6 GB** (`5,920 MiB` physical VRAM / `5,152 MiB` DXGI budget, Driver `610.91`, native ReBAR), **Ryzen 5 8645HS** (6C/12T Zen 4), **16 GB DDR5-5600**, Windows 11 26200. Both verified breakthroughs *and* honest caveats, confounders, and remaining unsolved frontiers are documented below with zero sugarcoating.

## Quick Start (Plug & Play Release)

1. Download **`Prosecco-Gated-V7-Windows-x64.zip`** from [**GitHub Releases**](https://github.com/SanGraphic/Prosecco-Gated/releases) and extract it into a new writable folder. *(Standalone `Prosecco-Launcher.exe`, `prosecco.exe`, the clean source archive `Prosecco-Gated-V7-Wave-D3.1-source.zip`, and `SHA256SUMS.txt` are also attached to each release.)*
2. Run **`Prosecco-Launcher.exe`** and point it to your own compatible Xbox Series S game copy (`1.0.2.1`).
3. On first run (or under **Graphics preset**), select **`6 GB Series S 1:1`** — pre-configured with our exact verified settings, **`native/Prosecco-Reblur.dll`** (NVIDIA NRD v4.18.0 specular denoiser) pre-bundled inside the Windows release ZIP, and all Wave D3.1 engine + launcher defaults active automatically (no `.bat` file needed).
4. Click **Prepare shaders** (or **Play** directly). *(First launch after upgrading automatically refreshes only the updated PSOs in ~5–15 s while keeping 4,000+ cached PSOs warm.)* Press **F9** for live FPS/VRAM telemetry and **F10** for live settings.

> [!NOTE]
> **Zero copyrighted game files are included.** `Prosecco-Native-V7.exe`, `render.pack`, and `render.pipelines` are generated locally from your own game files. All forbidden shader-translator/pack/limit files (`crates/larp-shader-native`, `crates/larp-pack`, `native/crates/tequila-pc/src/render/limit.rs`, `native/crates/tequila-pc/src/engine/textures.rs`) remain **byte-for-byte identical** to stock Prosecco V7.

---

## Default `6 GB Series S 1:1` Preset (Plug & Play)

Stock Prosecco V7's 6 GB preset downgraded `draw_scale` to `50%` (and previously hardcoded `lod_scale=0.5`, breaking the draw-distance slider), dropped `texture_detail` to `1 level down` / `-2`, enabled VRS, capped VRAM artificially at `5000 MiB`, used `DLSS Balanced`, and left `BEER + REBLUR` off.

**Prosecco-Gated** replaces the default 6 GB first-run & factory template (`launcher/src/graphics-template.json`, `fit.rs`, `graphics-preset.ts`, `process/environment.rs`) with **`6 GB Series S 1:1`**:

| Category | Stock V7 6 GB Preset | Prosecco-Gated **`6 GB Series S 1:1`** |
| :--- | :--- | :--- |
| **Upscaling & Render Res** | DLSS Balanced (`default`) | **DLSS Quality (`1280×720 → 1080p`, Model `K`)**, sharpening `off` |
| **Textures & Draw Distance** | `1 level down`, `draw_scale=50%`, `autoDraw=true` | **`texture_detail=full`**, **`draw_scale=100%`**, **`autoDraw=false`** (native `lod_scale=1.0`), **`10 m` imposter / `50 m` far tree crossfade** |
| **Crowds, Traffic & Shadows** | Trimmed (`bvh=low`, `vrs=on`, `local/rt shadows=low`) | **`100%` crowds & traffic**, **`vrs_enabled=off`**, **`shadow_particle_shadows=on`**, **100% native Series S engine quality** |
| **RT Reflections & Roads** | `BEER Performance` (no REBLUR) | **`BEER + REBLUR`** (`V716_REBLUR traced+toksvig`) + **`V722_ROAD_TILES`** + **Smart `16×`/`8×` AF (`aniso_smart`)** |
| **Frame Pacing & Latency** | `60 FPS` target, Reflex `on`, `cardBudget=5000 MiB` | **`30 FPS` locked** (`frame_rate=30`, `desired_fps=30`), **FG OFF** (XeSS 2× ready on toggle), **Reflex `boost`**, **`cardBudget=Auto`** (native DXGI) |
| **Automatic Play Env Defaults** | Manual `.bat` required | **`LARP_PC_JOB_LOOK=15x2`**, **`LARP_PC_TEXTURE_BIAS=soft`**, **`LARP_ANISO_ALL=1`** injected automatically on native Play (user overrides always win) |

---

## Phase-by-Phase Progression (Very First Build → Wave D3.1)

<div align="center">
  <img src="docs/assets/02-progression-chart.png" alt="Darkmode Phase-by-Phase Progression Chart across 26 Live Milestone Sessions — Stock 6GB Preset, 624p Full Fidelity, and Pure 720p DLSS Quality K through Wave D3.1" width="100%" />
</div>

| Phase / Build | Fidelity & Route | Frames | Avg / Med FPS | `>5.85 GiB` FPS | Present p99 | CPU Rec p50/p99 | Longs / Hitch (10kf) | True Drv Avg | Honest Engineering Outcome |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| **Stock V7 #1 (F1)** | `720p M · 2×FG · tex -2 · lod 0.5` | 38,400 | 27.72 / 28.45 | 20.64 | 46.0 ms | 17.0 / — | 61.7 / — | 988* | **BASELINE** — Downgraded 6 GB preset (half draw dist, no REBLUR); 639 SL warns, 4.87s PSO wait. |
| **Phase 7.0 (Full)** | `624p Bal K · 100% Full + REBLUR` | 18,900 | 25.10 / 25.05 | 22.86 | 46.7 ms | 24.6 / — | 31.2 / — | 443* | **FULL ANCHOR** — 1st 100% Series S+ run (4★ cops stress, 7.9k d): 0 `0x80070057`, 16× AF, 32/32 REBLUR. |
| **Pre-D / C.1** | `624p Bal K · FG OFF · Full` | 31,800 | 29.24 / 30.00 | 28.32 | 34.3 ms | 18.1 / — | 53.1 / — | 160* | **624P PEAK** — Fixed Wave C L0 cliff (`-750M`); 70.8% locked at 624p; 9.6M tex-global prunes, 1.56M fence skips. |
| **Wave D2.4** | **`100% 720p Quality K · FG OFF`** | 32,550 | 25.02 / 24.90 | 22.15 | 53.2 ms | 18.7 / — | 79.3 / — | 274 | **720P BASE** — Closed D2 deadlock (`-332M` early), `-91%` PSO evict; broke ring cache (`0`) & hit 5.9G wall. |
| **Wave D2.5–D2.6** | `100% 720p Quality K · FG OFF` | 126,020 | 27.94 / 28.70 | 26.98 | 45.2 ms | 17.0 / — | 42.9 / — | 149 | **+2.9 / +4.8 FPS** — Restored ring cache (`128M`), 5-tier WDDM residency, `pin_range` (`23→0` `0x80070057`). |
| **Wave D2.7** | `100% 720p Quality K · FG OFF` | 8,728 | 25.95 / 29.30 | 14.43 | 42.7 ms | 16.1 / — | 147.8 / — | 1,583* | **LOCKUP BUG** — 98 native DXILs + `trim_34fb` crushed `<5.85G`, but `space=NORMAL` caused 4.5 FPS lockup. |
| **Wave D2.7.2–4** | `100% 720p Quality K · 5.83k d` | 68,428 | 28.37 / 29.00 | 27.16 | 42.1 ms | 13.9 / 19.8 | 26.2 / — | 92 | **38M MARATHON** — Closed-loop SpillGuard; lowest pre-D3 longs (`26.2/10k`) & drv (`92`); 300f RT/DS repromoted `82.9%`. |
| **Wave D2.8** | `100% 720p Quality K · 6.29k d` | 13,528 | 28.68 / 29.85 | 26.64 | 36.7 ms | 15.0 / 21.9 | 38.4 / 26.8 | 139 | **PRIOR PACING** — 33 upstream ports: `28.62` draw-std, `36.7 ms` p99, `54.5%` locked (`100%` clear night, `25% >5.85G`). |
| **Wave D2.9.1–3** | `100% 720p Quality K · 5.7–7.4k d` | 110,484 | 27.08 / 27.50 | 26.19 | 51.0 ms | 16.8 / 32.8 | 107.8 / 93.3 | 330 | **D2.9 CHURN** — CNF-parity bring-up: fixed `files_card` waits & `5,120` PSO cap, but `STARVED` & `RtdsPool` stuttered. |
| **Wave D2.9.4** | `100% 720p Quality K · 6.44k d` | 25,828 | 28.64 / 29.50 | 24.04 | 43.3 ms | 14.6 / 28.0 | 100.3 / 62.1 | 299 | **PRIOR STD-FPS** — `28.66` draw-std (`0%` night, `5.3% >5.85G`), `0` PSO evict; `static_source_hash` caused `62.1` hitches/10k. |
| **Wave D3** | `100% 720p Quality K · 6.30k d` | 26,428 | 27.45 / 27.60 | 25.97 | 46.5 ms | 15.0 / 21.2 | 32.5 / 19.8 | 151 | **STUTTER FIX** — Killed stutter (`19.8` hitches, `0` unex, `65.9 ms` p99.9); `mip0_shed` (8G) & `hand_over` cost `-1.19` std FPS. |
| **Wave D3.1** | **`100% 720p Quality K · 7.56k d`** | **22,528** | **28.30 / 28.80** | **27.94** | **43.6 ms*** | **16.0 / 23.5*** | **28.0 / 14.7** | **82** | **ALL-TIME KING** — **`28.99` draw-std (`29.03` fw)**, **`27.94 >5.85G` (`24.0` floor!)**, **`14.7` hitches/10k** (`21.9%` CPU-starved), **`102.5 ms` max**, **`63.7 ms` `jobs` p99.9**, **`82` drv**, **`19.1` submits/f**, **`114` PSO wait/10k**! |

*(Wave D3.1 raw p99/rec reflect `7,559` avg draws & `68.6% >=7k` draws; on draw/VRAM-matched pairs D3.1 beat D2.8 by `−6.4 ms` p99, D2.9.4 by `−17.4 ms`, and D3 by `−8.8 ms`, with `4.5–6.5k` rec at `13.6 / 19.5 ms` and `8.5k+` rec at `18.3 / 26.8 ms` vs D2.8 `50.8 ms`!)*

---

## Honest Engineering Scorecard — What Worked, What Partially Works, What Remains

<div align="center">
  <img src="docs/assets/03-system-scorecard.png" alt="Darkmode Honest Engineering Scorecard — Wave D3.1 Proven Breakthrough Wins, Partially Working / Confounders, and Unsolved Frontiers" width="100%" />
</div>

### Core Architecture Changes Merged & Improved Since Wave D2.8 (`v7.0.19` → `v7.0.26-gated-d3.1`)

- **Wave D3.1 Surgical Breakthrough Fixes (`v7.0.26-gated-d3.1`):**
  - **Cliff-Only Rate-Limited GPU Mip-0 Shedder (`render/files.rs`):** Moved hysteresis strictly to the real 6 GB PCIe cliff (**`5,856 → 5,680 MiB`** on `5,920 MiB` cards), added an atomic `15`-frame (`0.5 s`) interval limiter breaking `worker.turn()` copy-queue self-triggering, lowered burst cap `8/32 → 4/16 MiB`, protected bound handles below physical VRAM, added `300f` LRU + `600f` post-promotion + `300f` re-shed cooldowns, and moved D3D12 `Tex::new()` (`CreatePlacedResource`) strictly **off-lock** outside `Files::books` with Phase-3 re-verification. **Result:** `-89.4%` fewer sheds (`11,934 → 1,266`), `-91.0%` less GPU copy churn (`8,024 → 726 MiB`), **`0` sheds below `5,680 MiB`**, and zero regression when active (`27.79` ON vs `27.52` OFF in `5.68–5.85G`).
  - **Opt-In Graphics Batch Flush (`engine/hand_over.rs`):** Switched `LARP_PC_HAND_OVER` to opt-in (`=1`, default OFF), restoring **all-time best WDDM coalescing** (`19.14` graphics `ExecuteCommandLists/f` at `6.80 lists/call`, down `-34.6%` from D3's `29.26/f`) and driving `Drv Avg` to an **all-time low `82 ms/s`**.
- **Wave D3 Core Engine, RT, Allocator & Shader Upgrades (`v7.0.25-gated-d3`):**
  - **Stutter Root-Cause Eradication:** Deleted 0-hit `static_source_hash()` and paced `compact_static_pending()` (`<= 8` BLASes / `<= 8 MiB/f`), slashing hitches **`62.1 → 14.7/10k`** (`−76%`), unexplained longs **`61 → 1`**, worst present/long **`1,039 → 102.5 ms`**, and `jobs` `p99.9` **`109.6 → 63.7 ms`**.
  - **18 Verified Optimized Native `.dxil` Overrides (from upstream Tequila V1 `af14da5a`):** Raw-HLSL-audited ALU deletions, loop-invariant hoisting, fetch latency hiding, and vectorization (`15/15` exact `expected_binds` parity) + `ROAD` (`0xd4f7_cbbb_f181_e452`, `LARP_PC_ROAD_NORMALS=0`).
  - **Ray-Tracing `ib_cache` + Prebuild L2 Cache (adapted from Tequila V1 `de7884ac` & `rays/prebuild.rs`):** Added `update_scratch` reuse, `barrier_after_unpack`, sparse `ib_cache` (strictly capped `<= 32 MiB` on `<= 6.5 GiB` GPUs, `LARP_RT_CACHE_IB=0`), and DXR `prebuild.rs` L2 cache (`LARP_PC_RT_V2=0`) — cutting RT unpacked buffers **`−70%`** (`2.51M → 748k`), DXR size queries **`−47%`**, and named-before-built `45 → 3`.
  - **CPU Hot-Path & Allocator Ports (adapted from Tequila V1):** `4d0edcad` off-lock `packs()` preflight defrag (`6.0% → 2.35%` stubborn defrags), honest `space_slack_bytes()` (`dealt_heaps - backed`), `60784eb6` 16 GB RAM `system/trim.rs` (`-1,246` to `-1,991 MiB` RAM reclaimed while preserving Prosecco's fixed `5,120` PSO cap & `0` PSO evictions), `field.rs` tightest-fit, warm LIFO `futex.rs`, `layouts.rs` `InPlace` + `barrier_v2` (excluding AMD `Layout::Open`, preserving `PoolOnly`), `overlap.rs` `keeps_behind` + `Light` trim, lockless 4 KiB `Uploads::small()`, batched `views.rs` sweep, `recorder.rs` `align(64)` + `ONE_ROW=64` RT mirror fix, `streamed.rs` `pool.smooth`, `kept.rs` 15-order buddy allocator, `prepare.rs` `WHOLE_CACHE_PART=32`, `estimate.rs` `behind_reflections`, Zen 4 AVX-512F `hotspots.rs`, and 4-lane AES-NI `files::sum` + `copied_uninit`.
  - **14 Retail Crash & Visual Pop-In Guards (adapted from Tequila V1 `b8632e4d` + guards):** `visible.rs`, `vehicleguard.rs`, `fade_in.rs`, `early.rs`, `shared_pages.rs`, `tree_fade.rs` (`50 m` far fade, `LARP_TREE_FAR_FADE=0`), `effects.rs` DoF `TAKEN`, plus `event_pool`, `vehicle_lod_distances`, `interior_bounds`, `entity_components`, `page_transitions`, `model_check`, `kind_lookup`, and `addon_records`.
  - **Strict Anti-Black-Texture Contract (6 GB Safety):** Explicitly **excluded** all 5 Tequila V1 mechanisms known to cause 6 GB black-texture pop-in or thrash (`governor.rs`, `residency.rs`, `pressure.rs`, `limit.rs`, `LARP_PC_FILE_NEW_MS=4`/`TURN_SMOOTH`/`upload_failed`, `render/fade.rs`, `LARP_PC_DMA_FILES_V2`, AMD `Layout::Open`, `engine/gradient.rs`, `34fb` Steady Indirect Light, `pipelines.rs >20 GB` PSO eviction).
- **Waves D2.9–D2.9.4 Foundations Preserved & Refined (`v7.0.20`–`v7.0.24`):**
  - `vram_pools` per-class telemetry (`files`, `drawn`, `buffers`, `space_slack`, `rays`, `stream`, `alias`), dynamic DXGI budgeter, `< 1 MiB` `RtdsPool` slab (leaving large RT/DS eligible for W8 cold demotion), `0`-ns `PoolOnly` recording hot path, smart anisotropic sampler filtering (`aniso_smart`: `16×` world albedo / `8×` clamped / untouched GI/shadow/LUT), Zen 4 single-CCD priority-only placement (no core pinning), `V72_HF29` static BLAS compaction + refit recovery (`458,945` compact updates, `3,817 MiB` cumulative static savings), and native RAGE quality cvars with live MB previews.

---

## Draw-Standardized 720p Matrix & Paired Matching Receipts

<div align="center">
  <img src="docs/assets/04-draw-band-and-d31.png" alt="Darkmode Pure 720p DLSS Quality K FG-OFF Draw-Standardized Matrix and Wave D3.1 9/9 Paired Matching Receipts" width="100%" />
</div>

### Live RTX 4050 GPU `TEQUILA_D3D_DEBUG=1` Verification Receipts (Waves D3 & D3.1)

Every single Wave D3 and Wave D3.1 change passed live hardware RTX 4050 `TEQUILA_D3D_DEBUG=1` verification with **`0` D3D12-Debug complaints** and **`0` warnings** in modified files:
- **Wave D3 Full Matrix (`TEQUILA_D3D_DEBUG=1`):** **`65 / 65` suites (`609 / 609` tests PASS)** — `41` Default-ON suites (`356/356`) + `24` All-Kill-Switches-OFF suites (`253/253`).
- **Wave D3.1 Full Matrix (`TEQUILA_D3D_DEBUG=1`):** **`17 / 17` suites (`244 / 244` tests PASS)** — `12` Default-ON suites (`172/172`) + `3` Kill-Switches-OFF suites (`45/45`) + `2` Opt-In-ON (`LARP_PC_HAND_OVER=1`) suites (`27/27`).
- **Integrity & Hygiene:** `0` forbidden file diffs, `Prosecco-Reblur.dll` SHA-256 verified (`8a9fe4...b3bb49`), paired `v7.0.26-gated-d3.1` Build ID across all binaries, `0` debug build artifacts, `0` Rust/EXE username leaks.

---

## Full Honest Benchmark Report (Darkmode)

View the complete interactive darkmode HTML report at **[`docs/prosecco_v7_honest_benchmark.html`](docs/prosecco_v7_honest_benchmark.html)**, or inspect the full high-resolution infographic below:

<details open>
<summary><strong>Full High-DPI Darkmode Benchmark Infographic (<code>docs/prosecco_v7_honest_benchmark.png</code> — click to zoom)</strong></summary>

<br />

<p align="center">
  <a href="docs/prosecco_v7_honest_benchmark.png">
    <img src="docs/prosecco_v7_honest_benchmark.png" alt="Full Prosecco V7 Wave D3.1 vs D3, D2.9.4, D2.8 & Stock V7 Darkmode Honest Benchmark Infographic" width="100%" />
  </a>
</p>

</details>

---

## Safe Runtime Kill-Switches

Every major subsystem across Waves A → D3.1 can be toggled independently via environment variables for instant A/B testing or bisection:

<details>
<summary><strong>Click to expand complete kill-switch table</strong></summary>

| Wave | Environment Variable | Default | Effect When Overridden |
| :--- | :--- | :--- | :--- |
| **D3.1** | `LARP_PC_MIP0_SHED=0` / `LARP_PC_HAND_OVER=1` | `1` / `0` | Disables cliff-only GPU mip-0 pressure shedder / opts into early 8-list graphics batch flushes |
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

**Prosecco-Gated** is built upon and gratefully credits the extraordinary open-source ecosystem and community contributors behind the native PC runtime:

- **Prosecco** (up to `v7.5.0`) — Core V7 Native D3D12 architecture, `V716_REBLUR` NVIDIA NRD v4.18.0 integration, `V722_ROAD_TILES`, `V72_HF29` NVIDIA BLAS guard, launcher/F9/F10 UI, presets, and weather/rain pipelines.
- **Tequila** (`recompdev/tequila` by **recompdev**, **Xmarc** & contributors, `v0.7.0` → `v0.8.2` → `V1`) — Selectively Zero-Trust Gate 0–7 audited ports including the 18 `af14da5a` native DXIL shader optimizations, `de7884ac` RT `ib_cache`/`update_scratch`, `rays/prebuild.rs` L2 cache, `4d0edcad` preflight defrag, `60784eb6` 16 GB RAM `system/trim.rs`, CPU hot-path/allocator/futex/barrier/upload optimizations, and the 14 `b8632e4d` retail crash & visual pop-in guards (all tuned for 6 GB VRAM without V1's black-texture pop-in mechanisms).
- **CNF (`roystonfernz21` / `cnf` rework concepts)** — Inspiration for Waves D2.9–D3.1 typed VRAM pool telemetry, dynamic DXGI local-budget awareness, BLAS compaction + refit architecture, smart sampler filtering, and native RAGE quality cvar wiring.
- **VODKA** (`skuza-oss/vodka`), **Hustler** (**CoinTosser**), **Darner** (**TrustNo1**), **LarpSandwich Native** (**MochaMishu**), **larp-more-better (LMB)**, **Whiskey** (**nerofrizzy**), **NEAT** (**clemthohere**), **SHADDER** (**shadder6**), **LARP Even Better**, **VIctory** (**Marvisak**), **larp-weather-fix** (**sov87**), **VI-Ultrawide** (**outcome**), **NVIDIA NRD v4.18.0 (REBLUR) / DLSS**, **AMD D3D12MA**, **Intel XeSS**, and every community contributor listed in **[CREDITS.md](CREDITS.md)** and **[native/UPSTREAM-ATTRIBUTION.md](native/UPSTREAM-ATTRIBUTION.md)**.

Additional guides:
- **[SETUP.md](SETUP.md)** — Reflection modes (`BEER + REBLUR`), frame generation, troubleshooting, and crash sharing.
- **[V7-BUILD.md](V7-BUILD.md)** — Complete Windows x64 build instructions, DXC shader compilation, and optional NVIDIA NRD v4.18.0 adapter build notes.
- **[TEST-VERSION.md](TEST-VERSION.md)** — Base V7 weather, atmospheric effects, and known limits.
- **[LICENSE](LICENSE)** — Free software under the **GNU General Public License, version 3 (GPL-3.0)**, with no warranty. Independent of the game's developers.

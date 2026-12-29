<div align="center">

# Prosecco-Gated — Wave D2.8 (Prosecco V7 Native `v7.0.19`)

**100% Series S+ native fidelity on 6 GB VRAM (RTX 4050 Laptop verified) — Zero visual downgrades, Zero-Trust 8-Gate audited, 750,842 live gameplay frames across 22 runs, 0 crashes.**

[![Version](https://img.shields.io/badge/Prosecco%20V7-v7.0.19%20%C2%B7%20Wave%20D2.8-2ea060?style=for-the-badge)](https://github.com/SanGraphic/Prosecco-Gated/releases)
[![Frames Audited](https://img.shields.io/badge/Frames%20Audited-750%2C842%20%C2%B7%200%20Crashes-1e7e4b?style=for-the-badge)](#full-honest-benchmark-report)
[![Preset](https://img.shields.io/badge/Default%20Preset-6%20GB%20Series%20S%201%3A1-141720?style=for-the-badge)](#default-6-gb-series-s-11-preset-plug--play)
[![License: GPL v3](https://img.shields.io/badge/License-GPL--3.0-blue?style=for-the-badge)](LICENSE)

<br />

<a href="docs/prosecco_v7_honest_benchmark.png">
  <img src="docs/assets/01-hero-benchmark.png" alt="Prosecco-Gated Wave D2.8 vs D2.7.4 & Stock V7 Darkmode Hero Benchmark — 28.68/29.85 FPS, 28.62 Draw-Std Record, 36.7 ms p99, +0.82 Paired <=5.85G, 0 Runtime at_once, 750,842 Frames, 0 Crashes" width="100%" />
</a>

</div>

---

> [!IMPORTANT]
> **Every single number in this repository is parsed verbatim from live `launcher.log` sessions across 22 runs (`750,842` real gameplay frames, `0` crashes)** on an **RTX 4050 Laptop 6 GB** (`5,920 MiB` physical VRAM / `5,152 MiB` DXGI budget, Driver `610.91`, native ReBAR), **Ryzen 5 8645HS** (6C/12T Zen 4), **16 GB DDR5-5600**, Windows 11 26200. Both verified wins *and* honest caveats/reverted experiments are documented below.

## Quick Start (Plug & Play Release)

1. Download **`Prosecco-Gated-V7-Windows-x64.zip`** from [**GitHub Releases**](https://github.com/SanGraphic/Prosecco-Gated/releases) and extract it into a new writable folder. *(Standalone `Prosecco-Launcher.exe`, `prosecco.exe`, the clean source archive `Prosecco-Gated-V7-Wave-D2.8-source.zip`, and `SHA256SUMS.txt` are also attached to each release.)*
2. Run **`Prosecco-Launcher.exe`** and point it to your own compatible Xbox Series S game copy (`1.0.2.1`).
3. On first run (or under **Graphics preset**), select **`6 GB Series S 1:1`** — pre-configured with our exact verified settings, **`native/Prosecco-Reblur.dll`** (NVIDIA NRD v4.18.0 specular denoiser) pre-bundled inside the Windows release ZIP, and all Wave D2.8 engine + launcher defaults active automatically (no `.bat` file needed).
4. Click **Prepare shaders** (or **Play** directly). *(First launch after upgrading from `v7.0.18` automatically refreshes only the ~300 updated PSOs in ~5–15 s while keeping 4,000+ cached PSOs warm.)* Press **F9** for live FPS/VRAM telemetry and **F10** for live settings.

> [!NOTE]
> **Zero copyrighted game files are included.** `Prosecco-Native-V7.exe`, `render.pack`, and `render.pipelines` are generated locally from your own game files. All forbidden shader-translator/pack/limit files (`crates/larp-shader-native`, `crates/larp-pack`, `native/crates/tequila-pc/src/render/limit.rs`, `native/crates/tequila-pc/src/engine/textures.rs`) remain **byte-for-byte identical** to stock Prosecco V7.

---

## Default `6 GB Series S 1:1` Preset (Plug & Play)

Stock Prosecco V7's 6 GB preset downgraded `draw_scale` to `50%` (and previously hardcoded `lod_scale=0.5`, breaking the draw-distance slider), dropped `texture_detail` to `1 level down` / `-2`, enabled VRS, capped VRAM artificially at `5000 MiB`, used `DLSS Balanced`, and left `BEER + REBLUR` off.

**Prosecco-Gated** replaces the default 6 GB first-run & factory template (`launcher/src/graphics-template.json`, `fit.rs`, `graphics-preset.ts`, `process/environment.rs`) with **`6 GB Series S 1:1`**:

| Category | Stock V7 6 GB Preset | Prosecco-Gated **`6 GB Series S 1:1`** |
| :--- | :--- | :--- |
| **Upscaling & Render Res** | DLSS Balanced (`default`) | **DLSS Quality (`1280×720 → 1080p`, Model `K`)**, sharpening `off` |
| **Textures & Draw Distance** | `1 level down`, `draw_scale=50%`, `autoDraw=true` | **`texture_detail=full`**, **`draw_scale=100%`**, **`autoDraw=false`** (native `lod_scale=1.0`), **`10 m` tree crossfade** |
| **Crowds, Traffic & Shadows** | Trimmed (`bvh=low`, `vrs=on`, `local/rt shadows=low`) | **`100%` crowds & traffic**, **`vrs_enabled=off`**, **`shadow_particle_shadows=on`**, **100% native Series S engine quality** |
| **RT Reflections & Roads** | `BEER Performance` (no REBLUR) | **`BEER + REBLUR`** (`V716_REBLUR traced+toksvig`) + **`V722_ROAD_TILES`** + **16× static & dynamic AF** |
| **Frame Pacing & Latency** | `60 FPS` target, Reflex `on`, `cardBudget=5000 MiB` | **`30 FPS` locked** (`frame_rate=30`, `desired_fps=30`), **FG OFF** (XeSS 2× ready on toggle), **Reflex `boost`**, **`cardBudget=Auto`** (native DXGI) |
| **Automatic Play Env Defaults** | Manual `.bat` required | **`LARP_PC_JOB_LOOK=15x2`**, **`LARP_PC_TEXTURE_BIAS=soft`**, **`LARP_ANISO_ALL=1`** (`16× AF all_visual`) injected automatically on native Play (user overrides always win) |

---

## Phase-by-Phase Progression (Very First Build → Wave D2.8)

<div align="center">
  <img src="docs/assets/02-progression-chart.png" alt="Darkmode Phase-by-Phase Progression Chart across 20 Live Milestone Sessions — Stock 6GB Preset, 624p Full Fidelity, and Pure 720p DLSS Quality K through Wave D2.8" width="100%" />
</div>

| Phase / Build | Fidelity & Mode | Frames | Avg / Med FPS | `>5.85 GiB` FPS | Present p99 | CPU Rec | Longs / 10kf | True Drv Avg | Honest Engineering Outcome |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| **Stock V7 #1 (F1)** | `720p M · 2×FG · tex -2 · lod 0.5` | 38,400 | 27.72 / 28.45 | 20.64 | 46.0 ms | 17.0 ms | 61.7 | 988* | **BASELINE** — Downgraded 6 GB preset (half draw dist, no REBLUR); 639 SL warns, 4.87s PSO wait. |
| **Stock V7 #2 (F2)** | `720p M · FG0 · tex -1 · lod 0.5` | 24,600 | 29.07 / 30.00 | — | 34.0 ms | 16.0 ms | 16.3 | 156* | **STOCK FG0** — Stayed `<5.15G` only via `lod 0.5` + `tex -1` + no REBLUR; 60.8% space density. |
| **Phase 0** | `DLSS Perf K · XeSS FG · 25×3` | 18,000 | 28.76 / 29.40 | — | 38.6 ms | 22.9 ms | 17.8 | 223* | **ZERO-CODE** — XeSS FG eliminated all 639 Streamline VRAM warns; still `tex -2` / no REBLUR. |
| **Phase 7.0 (Full)** | `624p Bal K · 100% Full + REBLUR` | 18,900 | 25.10 / 25.05 | 22.86 | 46.7 ms | 24.6 ms | 31.2 | 443* | **FULL ANCHOR** — 1st 100% Series S+ run (4★ cops stress, 7.9k d): 0 `0x80070057`, 16× AF, 32/32 REBLUR. |
| **Wave A + B** | `624p Bal K · 100% Full + REBLUR` | 60,300 | 26.98 / 27.50 | 25.32 | 45.7 ms | 23.6 ms | 68.8 | 205* | **+1.9 FPS** — Stripped stock `lod 0.5` bug; space 97.8% dense; depth twins `-76%`, PSO wait `-57%`. |
| **Wave C** | `624p Bal K · 100% Full + REBLUR` | 33,600 | 24.78 / 24.30 | 22.85 | 49.3 ms | 22.4 ms | 56.8 | 540* | **REGRESSED** — View cache & NT-WC hit 28.4 early, then `cliff_guard` trapped 372 MiB in L0. |
| **Pre-D / C.1** | `624p Bal K · FG OFF · Full` | 31,800 | 29.24 / 30.00 | 28.32 | 34.3 ms | 18.1 ms | 53.1 | 160* | **BREAKTHROUGH** — Fixed L0 cliff (`-750M`); 70.8% locked at 624p; 9.6M tex-global prunes, 1.56M fence skips. |
| **Wave D1** | `624p Bal K · FG OFF · Full` | 37,500 | 28.23 / 29.50 | 26.21 | 42.2 ms | 18.8 ms | 69.3 | 357* | **MIXED** — `-85%` PSO wait, `-193M` boot, 6k UAFs saved; exposed 500ms space locks & 2× files defrag. |
| **Wave D2** | `Mixed 720p/624p · FG OFF · Full` | 23,100 | 25.84 / 26.40 | 23.44 | 52.6 ms | 19.7 ms | 66.2 | 707* | **DEADLOCK** — Killed 500ms locks & unlocked `traced+toksvig` REBLUR; `PAUSE_OVER` trapped `+1 GiB`. |
| **Wave D2.4** | **`100% 720p Quality K · FG OFF`** | 32,550 | 25.02 / 24.90 | 22.15 | 53.2 ms | 18.7 ms | 79.3 | 274 | **720P BASE** — Closed deadlock (`-332M` early), `-91%` PSO evict; broke ring cache (`0`) & hit 5.9G wall. |
| **Wave D2.5** | `100% 720p Quality K · FG OFF` | 49,843 | 27.70 / 28.60 | 26.87 | 45.5 ms | 16.4 ms | 58.0 | 201 | **+2.7 / +4.7 FPS** — Restored ring cache (`128M`), WDDM residency (`+4.7` `>5.85G`); `KEPT=4352` 9.6× PSO evict. |
| **Wave D2.6** | `100% 720p Quality K · FG OFF` | 76,177 | 27.94 / 28.70 | 26.98 | 45.2 ms | 17.0 ms | 42.9 | 149 | **45m SOLID** — Reverted `KEPT=5120`, `pin_range` (`23→0` `0x80070057`); cold RT/DS ping-ponged 97.5%. |
| **Wave D2.7** | `100% 720p Quality K · FG OFF` | 8,728 | 25.95 / 29.30 | 14.43 | 42.7 ms | 16.1 ms | 147.8 | 1,583* | **LOCKUP BUG** — 98 native DXILs + `trim_34fb` crushed `<5.85G`, but `space=NORMAL` caused 4.5 FPS lockup. |
| **Wave D2.7.1** | `100% 720p Quality K · FG OFF` | 28,413 | 27.19 / 27.10 | 26.74 | 49.5 ms | 16.4 ms | 46.8 | 261 | **FIXED LOCKUP** — 0 asleep `≥100ms` stalls & 22.3 min FPS; blind `used>room` SpillGuard churned 650+ trims. |
| **Wave D2.7.2** | `100% 720p Quality K · FG OFF` | 47,598 | 28.44 / 29.30 | 26.58 | 42.0 ms | 13.7 ms | 38.2 | 168 | **CLOSED-LOOP** — SpillGuard (`7` trims), `-36%` drv, `38.2` longs/10k, `27.95` draw-std (`5.7k` avg draws). |
| **Wave D2.7.3** | `720p Quality K · 30 FPS Segs` | 39,205 | 28.02 / 28.55 | 27.45 | 45.7 ms | 16.2 ms | 53.3 | 168 | **28.36 STD** — 4/4 tweaks verified at `7.0k` avg draws: `28.36` draw-std, `27.45 >5.85G`, `0` short fallbacks. |
| **Wave D2.7.4** | `100% 720p Quality K · 38.1m` | 68,500 | 28.37 / 29.00 | 27.19 | 42.1 ms | 13.6 ms | 26.1 | 108 | **38M MARATHON** — All-time lowest longs (`26.1/10k`), `13.6 ms` CPU rec, `108 ms/s` true drv avg; 300f cold RT/DS bumped repromotes to `82.9%`. |
| **Wave D2.8** | **`100% 720p Quality K · v7.0.19`** | **13,506** | **28.68 / 29.85** | **26.64** | **36.7 ms** | **15.0 ms** | **38.5** *(32.6 gp)* | **142** | **NEW RECORD** — **28.62 draw-std**, **36.7 ms p99**, **54.5% locked / 71.6% ≥28**, **+0.82 paired ≤5.85G** (`29.36`), **`0` runtime `at_once`**, **`3.0/10k` making-tex**, **`61.7%` RT/DS**, **`-2.4 GiB` RAM**, **`29 ms` max read**, **`88.8 ms` worst mid-play hitch**! |

---

## Honest Engineering Scorecard — What Worked, What Has Trade-Offs, What Backfired

<div align="center">
  <img src="docs/assets/03-system-scorecard.png" alt="Darkmode Honest Engineering Scorecard — Verified Wins, Honest Heavy Vice City Caveats, and Backfired Experiments Reverted" width="100%" />
</div>

### Core Architecture Changes Included in Wave D2.8 (`v7.0.19-gated-d2.8`)

Wave D2.8 integrates **all 33/33 Zero-Trust Gate 0–7 audited improvements** from upstream **Tequila `v0.8.2`** and **Prosecco `v7.5.0`** cleanly on top of our Wave D2.7.4 adaptive VRAM/residency architecture:

- **Wave D2.8a — Fidelity, Startup & Allocator Hygiene (11/11):**
  - **`W0`** Reverted `COLD_RTDS_FRAMES_OVER_PHYS` `300 → 600` (`textures.rs`), cutting cold RT/DS repromote rate from `82.9%` straight down to an **all-time low `61.7%`**.
  - **`A1 / A3 / C2 / A4 / A5 / A21`** Disabled flickering `2ee026ab` mesh override by default; refreshed 8 DXIL overrides (incl. concrete road normal gradients `d4f7cbbb` & `c7feccae` `cloudShadow` OOB guard); added `V722_ROAD_TILES` (`road_tiles.hlsl`, `cs_6_6`, verified `matched=true`); enabled **16× AF on ~291 static shader samplers**; clamped unwritten sampler slots `128..2047`; lengthened `CS_Tree_BatchCull` imposter-to-3D crossfade `5 m → 10 m`.
  - **`A2`** Replaced 5 s `CreateToolhelp32Snapshot` stalls (`driver::aside`) with `NtGetNextThread` (~500× faster, ~0.1 ms, Toolhelp fallback).
  - **`A6 / C1 / C3`** Fixed 2 GiB arena crossing (`overlap.rs`, `space.rs`), `O(N)` `heaps_go()`, and `ordinary_at()` ReBAR fallback preservation.
- **Wave D2.8b — Lock-Free Residency, RT/HF29 Guard & Hot-Path Recording (12/12 + `C4`):**
  - **`D4 / D1`** Lock-free `space` `Part::copied` atomic bitmap + `mapper::map_groups()` (`0` runtime `at_once` stalls across 13.5k frames!); static `FLAT`/`CUBE` `files.rs` mip schedules + contiguous `Landed::receive` + deferred `Tex::new` (**all-time low `3.0/10k` `making textures`**).
  - **`A11 / C4 / A9 / A10 / A12 / A13 / A14 / A15 / A16 / A18`** 8-shard `by_object` PSO map + 4-set MRU (**`-96.9%` PSO wait vs Stock: `152 ms/10k`**) + bounded `Patience`; `may_be_raw_shader` pre-filter; 64B-aligned `ReadSet`; AVX2 dirty-edge buffer trimming + per-thread held-range ring; 64-bit resource bloom barrier filter + cross-slice mip packing + direct placed lighting buffer; cell/cursor/stack `recorder.rs` preserving Wave D2.5.1 ring caches (`27.1M/10k` hits); cross-list copy coalescing; published-head `jobs.rs`/`futex.rs` 64-bit `wake_mask`.
  - **`D2 / C6`** Unified RT batch `Decodes` sharing + single-barrier merge + Prosecco **HF29 NVIDIA `0xb` BLAS rebuild guard** (`301,794` guarded rebuilds, `466,527` packed index reuses, `-54 MiB` BVH RAM `210→156M`) + DRED opcode decode.
- **Wave D2.8c — DirectStorage O(1) Overtake, RAM Trim, Cache Self-Heal & Hitch Attribution (10/10):**
  - **`D3 / C5 / A17-mini`** Unified `reads.rs` `Queue::Batches` O(1) overtake + 1-slot `URGENT` reservation + `want_help()` busy-worker wakeup + `512 KiB / 8` piece cap (**max read wait halved `59 → 29 ms`**, `11,454` helper reads, `0` late); non-blocking `files_card` `land()`/`collect()` between flights.
  - **`C7 / C8 / C9 / A7 / A8`** `DiscardVirtualMemory` for `≥64 MiB` newly opened `RAM_HEAP`s (**reclaimed `2,413 MiB` boot RAM to `0 MiB` WS**); `PROMISE_LIMIT` commit guard; `filling.rs` prepare OOM quarter-worker retry; `D3DSCache` truncation guard + one-shot stale PSO cache self-heal.
  - **`A19 / A22 / A23 / A24`** Retirement-order-independent `clock.rs` + `tickhold.rs` `hitch:` attribution (proved Vice City 22.9 FPS dip was 100% pure GPU work: `108.6 ms` busy / `0.0 ms` idle); off-lock audio film log, 16 ms idle pad poll, hidden overlay skip, 0-gain convolver skip, DXGI removal decode, stall thread stacks, and Job Object prepare/exit bounds.
- **Preserved Wave D2.5–D2.7.4 Foundations:** 5-Tier WDDM Residency Hierarchy (`MAXIMUM`→`MINIMUM`), Closed-Loop Adaptive `SpillGuard` + zero-margin `multi_pool` surge trim + `16 MiB` over-budget file heaps + async `pc-files-drop` / `pc-texture-drop` / `pc-pso-drop` COM drop workers + `1,904 MiB` low-VA `SECOND` + zero-lock zombie view watch.

---

## Draw-Standardized 720p Matrix & Wave D2.8 Live Telemetry Receipts

<div align="center">
  <img src="docs/assets/04-draw-band-and-d28.png" alt="Darkmode Pure 720p DLSS Quality K FG-OFF Draw-Standardized Matrix and Wave D2.8 Live Telemetry Receipts" width="100%" />
</div>

### Live RTX 4050 GPU `TEQUILA_D3D_DEBUG=1` Verification Receipts (Wave D2.8)

All 33 Wave D2.8 changes passed live hardware D3D12 Debug Layer verification with **`0` D3D12-Debug complaints**:
- **Default-ON Full Workspace Suite:** `larp-loader` **66/66**, `tequila-input` **398/398**, `tequila-overlay` **4/4**, `tequila-sound` **59/59**, `larp` (`native::prepare`) **7/7**, `tequila-pc` full lib suite **100% PASS** (`render::views` `19/19`, `render::looks` `1/1`, `render::guard` `4/4`, isolated `hooks::the_engines_calls_reach` `1/1`).
- **29-Flag Kill-Switch OFF Parity (`TEQUILA_D3D_DEBUG=1`):** **710 / 710 PASS** across all 23 Wave D2.8 `tequila-pc` modules (`252/252`), `tequila-input` (`398/398`), `tequila-sound` (`59/59`), and `tequila-overlay` (`1/1`).

---

## Full Honest Benchmark Report (Darkmode)

View the complete interactive darkmode HTML report at **[`docs/prosecco_v7_honest_benchmark.html`](docs/prosecco_v7_honest_benchmark.html)**, or inspect the full high-resolution infographic below:

<details open>
<summary><strong>Full High-DPI Darkmode Benchmark Infographic (<code>docs/prosecco_v7_honest_benchmark.png</code> — click to zoom)</strong></summary>

<br />

<p align="center">
  <a href="docs/prosecco_v7_honest_benchmark.png">
    <img src="docs/prosecco_v7_honest_benchmark.png" alt="Full Prosecco V7 Wave D2.8 vs D2.7.4 & Stock V7 Darkmode Honest Benchmark Infographic" width="100%" />
  </a>
</p>

</details>

---

## Safe Runtime Kill-Switches

Every single system introduced across Waves A → D2.8 can be toggled off independently via environment variables for instant A/B testing or bisection:

<details>
<summary><strong>Click to expand complete kill-switch table</strong></summary>

| Wave | Environment Variable | Default | Effect When Overridden |
| :--- | :--- | :--- | :--- |
| **D2.8a** | `PROSECCO_ROAD_TILES=0` / `LARP_PC_STATIC_ANISO=0` | `1` / `1` | Disables `V722_ROAD_TILES` compute pass / 16× AF on ~291 static shader samplers |
| **D2.8a** | `LARP_PC_MESH_2EE0=1` / `LARP_TREE_FADE=0` | `0` / `1` | Re-enables `2ee026ab` mesh override / reverts `10 m → 5 m` tree imposter crossfade |
| **D2.8a** | `LARP_PC_SAMPLER_CLAMP=0` / `LARP_SPACE_ORDINARY_AT=0` | `1` / `1` | Disables unwritten sampler clamp / ReBAR `ordinary_at` fallback preservation |
| **D2.8b** | `PROSECCO_HF29_RT_GUARD=0` / `PROSECCO_PIPELINE_PATIENCE=0` | `1` / `1` | Disables NVIDIA `0xb` BLAS rebuild guard (restores refits for A/B) / bounded PSO `Patience` |
| **D2.8b** | `LARP_PC_BUF_SIMD_OPT=0` / `LARP_PC_BARRIER_OPT=0` / `LARP_PC_LIGHTING_OPT=0` | `1` / `1` / `1` | Disables AVX2 dirty-edge trim / bloom barrier & UAV defer / direct placed lighting buffer |
| **D2.8b** | `LARP_PC_RECORD_OPT=0` / `LARP_PC_QUEUE_COALESCE=0` / `LARP_PC_JOB_OPT=0` | `1` / `1` / `1` | Disables stack/cursor recorder / cross-list copy coalescing / 64-bit `wake_mask` jobs |
| **D2.8b** | `LARP_PC_SPACE_OPT=0` / `LARP_PC_FILES_OPT=0` / `LARP_PC_RT_OPT=0` | `1` / `1` / `1` | Disables lock-free `space` bitmap / static `files` schedules / unified RT batch decodes |
| **D2.8c** | `LARP_PC_DSTORAGE_OPT=0` / `PROSECCO_READ_HELP=0` | `1` / `1` | Disables O(1) read overtake & urgent slot / busy-worker read help wakeups |
| **D2.8c** | `PROSECCO_RAM_UNUSED_HEAPS=0` / `PROSECCO_PROMISE_LIMIT=0` | `1` / `1` | Disables `DiscardVirtualMemory` boot RAM reclaim / commit-limit guard |
| **D2.8c** | `PROSECCO_PREPARE_MEMORY_GUARD=0` / `LARP_PC_STALE_CACHE_REPAIR=0` | `1` / `1` | Disables prepare OOM quarter-worker retry / one-shot stale PSO cache self-heal |
| **D2.8c** | `LARP_PC_AUDIO_OPT=0` / `LARP_PAD_IDLE_POLL=0` / `LARP_OVERLAY_HIDDEN_SKIP=0` | `1` / `1` / `1` | Disables off-lock film log / 16 ms idle pad poll / hidden overlay skip |
| **D2.7.4** | `LARP_PC_FILES_ASYNC_DROP=0` | `1` | Reverts `pc-files-drop` async empty-heap & staging-chunk COM drops to inline drop |
| **D2.7.2–D2.7.4** | `LARP_PC_SPILL_TRIM=0` / `LARP_PC_ADAPTIVE_PACE=0` | `1` / `1` | Disables closed-loop physical-VRAM `SpillGuard` / adaptive strain defrag & 16 MiB file heaps |
| **D2.7.1 / D2.7** | `LARP_SPACE_DEALT_NORMAL=1` / `LARP_PC_TEX_ASYNC_DROP=0` | `0` / `1` | Opt-in `space=NORMAL` / disables async texture COM drop worker |
| **D2.5 / D2.6** | `LARP_RESIDENCY_PRIORITY=0` / `LARP_COLD_RTDS_DEMOTE=0` | `1` / `1` | Disables 5-tier WDDM residency hierarchy / cold RT/DS `MINIMUM` demotion |
| **D1 / D2** | `LARP_REBLUR_HITDIST=0` / `LARP_REBLUR_TOKSVIG=0` / `LARP_VIEW_CACHE=0` | `1` / `1` / `1` | Reverts `V716_REBLUR` upgrades / disables ring view cache |
| **Launcher Play** | `LARP_PC_JOB_LOOK` / `LARP_PC_TEXTURE_BIAS` / `LARP_ANISO_ALL` | `15x2` / `soft` / `1` | Any user-set shell/batch env value automatically overrides the launcher default |

</details>

---

## Documentation, Building & Attribution

- **[SETUP.md](SETUP.md)** — Reflection modes (`BEER + REBLUR`), frame generation, troubleshooting, and crash sharing.
- **[V7-BUILD.md](V7-BUILD.md)** — Complete Windows x64 build instructions, DXC shader compilation, and optional NVIDIA NRD v4.18.0 adapter build notes.
- **[TEST-VERSION.md](TEST-VERSION.md)** — Base V7 weather, atmospheric effects, and known limits.
- **[CREDITS.md](CREDITS.md)** & **[native/UPSTREAM-ATTRIBUTION.md](native/UPSTREAM-ATTRIBUTION.md)** — Full upstream attribution (**Prosecco**, **VODKA**, **Tequila**, **Hustler**, **Darner**, **LarpSandwich Native**, **LMB**, **Whiskey**, **NEAT**, **D3D12MA**, **NVIDIA NRD**, and community contributors).
- **[LICENSE](LICENSE)** — Free software under the **GNU General Public License, version 3 (GPL-3.0)**, with no warranty. Independent of the game's developers.

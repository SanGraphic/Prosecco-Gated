<div align="center">

# Prosecco-Gated — Wave D2.7.4 (Prosecco V7 Native `7.0.18`)

**100% Series S+ native fidelity on 6 GB VRAM (RTX 4050 Laptop verified) — Zero visual downgrades, Zero-Trust 8-Gate audited, 661,702 live gameplay frames, 0 crashes.**

[![Version](https://img.shields.io/badge/Prosecco%20V7-7.0.18%20%C2%B7%20Wave%20D2.7.4-43844c?style=for-the-badge)](https://github.com/SanGraphic/Prosecco-Gated/releases)
[![Frames Audited](https://img.shields.io/badge/Frames%20Audited-661%2C702%20%C2%B7%200%20Crashes-2e6b38?style=for-the-badge)](#full-honest-benchmark-report)
[![Preset](https://img.shields.io/badge/Default%20Preset-6%20GB%20Series%20S%201%3A1-242220?style=for-the-badge)](#default-6-gb-series-s-11-preset-plug--play)
[![License: GPL v3](https://img.shields.io/badge/License-GPL--3.0-blue?style=for-the-badge)](LICENSE)

<br />

<a href="docs/prosecco_v7_honest_benchmark.png">
  <img src="docs/assets/01-hero-benchmark.png" alt="Prosecco-Gated Wave D2.7.3 vs Stock Prosecco V7 Hero Benchmark — 28.36 Draw-Std 720p Record, 27.45 FPS >5.85G, -61% Driver Churn, 661,702 Frames, 0 Crashes" width="100%" />
</a>

</div>

---

> [!IMPORTANT]
> **Every single number in this repository is parsed verbatim from live `launcher.log` sessions across 19 runs (`661,702` real gameplay frames, `0` crashes)** on an **RTX 4050 Laptop 6 GB** (`5,920 MiB` physical VRAM / `5,152 MiB` DXGI budget, Driver `610.91`, native ReBAR), **Ryzen 5 8645HS** (6C/12T Zen 4), **16 GB DDR5-5600**, Windows 11 26200. Both wins *and* backfired experiments are documented honestly below.

## Quick Start (Plug & Play Release)

1. Download **`Prosecco-Gated-V7-Windows-x64.zip`** from [**GitHub Releases**](https://github.com/SanGraphic/Prosecco-Gated/releases) and extract it into a new writable folder. *(Standalone `Prosecco-Launcher.exe`, `prosecco.exe`, the clean source archive `Prosecco-Gated-V7-Wave-D2.7.4-source.zip`, and `SHA256SUMS.txt` are also attached to each release.)*
2. Run **`Prosecco-Launcher.exe`** and point it to your own compatible Xbox Series S game copy (`1.0.2.1`).
3. On first run (or under **Graphics preset**), select **`6 GB Series S 1:1`** — the default 6 GB preset is already pre-configured with our exact verified settings, **`native/Prosecco-Reblur.dll`** (NVIDIA NRD v4.18.0 specular denoiser) pre-bundled inside the Windows release ZIP, and all Wave D2.7.4 engine + launcher defaults active automatically (no `.bat` file needed).
4. Click **Prepare shaders** (or **Play** directly). Press **F9** for live FPS/VRAM telemetry and **F10** for live settings.

> [!NOTE]
> **Zero copyrighted game files are included.** `Prosecco-Native-V7.exe`, `render.pack`, and `render.pipelines` are generated locally from your own game files. All forbidden shader-translator/pack/limit files (`crates/larp-shader-native`, `crates/larp-pack`, `native/crates/tequila-pc/src/render/limit.rs`, `native/crates/tequila-pc/src/engine/textures.rs`) remain **byte-for-byte identical** to stock Prosecco V7 (`7.0.18`).

---

## Default `6 GB Series S 1:1` Preset (Plug & Play)

Stock Prosecco V7's 6 GB preset downgraded `draw_scale` to `50%` (and previously hardcoded `lod_scale=0.5`, breaking the draw-distance slider), dropped `texture_detail` to `1 level down` / `-2`, enabled VRS, capped VRAM artificially at `5000 MiB`, used `DLSS Balanced`, and left `BEER + REBLUR` off.

**Prosecco-Gated** replaces the default 6 GB first-run & factory template (`launcher/src/graphics-template.json`, `fit.rs`, `graphics-preset.ts`, `process/environment.rs`) with **`6 GB Series S 1:1`**:

| Category | Stock V7 6 GB Preset | Prosecco-Gated **`6 GB Series S 1:1`** |
| :--- | :--- | :--- |
| **Upscaling & Render Res** | DLSS Balanced (`default`) | **DLSS Quality (`1280×720 → 1080p`, Model `K`)**, sharpening `off` |
| **Textures & Draw Distance** | `1 level down`, `draw_scale=50%`, `autoDraw=true` | **`texture_detail=full`**, **`draw_scale=100%`**, **`autoDraw=false`** (native `lod_scale=1.0`) |
| **Crowds, Traffic & Shadows** | Trimmed (`bvh=low`, `vrs=on`, `local/rt shadows=low`) | **`100%` crowds & traffic**, **`vrs_enabled=off`**, **`shadow_particle_shadows=on`**, **100% native Series S engine quality** |
| **RT Reflections** | `BEER Performance` (no REBLUR) | **`BEER + REBLUR`** (`Prosecco-Reblur.dll` verified SHA-256 + `V716_REBLUR traced+toksvig`) |
| **Frame Pacing & Latency** | `60 FPS` target, Reflex `on`, `cardBudget=5000 MiB` | **`30 FPS` locked** (`frame_rate=30`, `desired_fps=30`), **FG OFF** (XeSS 2× ready on toggle), **Reflex `boost`**, **`cardBudget=Auto`** (native DXGI) |
| **Automatic Play Env Defaults** | Manual `.bat` required | **`LARP_PC_JOB_LOOK=15x2`**, **`LARP_PC_TEXTURE_BIAS=soft`**, **`LARP_ANISO_ALL=1`** (`16× AF all_visual`) injected automatically on native Play (user overrides always win) |

---

## Phase-by-Phase Progression (Very First Build → Wave D2.7.3)

<div align="center">
  <img src="docs/assets/02-progression-chart.png" alt="Phase-by-Phase Progression Chart across 18 Live Sessions — Stock 6GB Preset, 624p Full Fidelity, and Pure 720p DLSS Quality K" width="100%" />
</div>

| Phase / Build | Fidelity & Mode | Frames | Avg / Med FPS | `>5.85 GiB` FPS | Present p99 | CPU Rec | Longs / 10kf | Driver ms/s | Honest Engineering Outcome |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| **Stock V7 #1 (F1)** | `720p M · 2×FG · tex -2 · lod 0.5` | 38,400 | 27.72 / 28.45 | 20.64 | 46.0 ms | 17.0 ms | 61.7 | 988 | **BASELINE** — Downgraded 6 GB preset (half draw dist, no REBLUR); 639 SL warns, 4.87s PSO wait. |
| **Stock V7 #2 (F2)** | `720p M · FG0 · tex -1 · lod 0.5` | 24,600 | 29.07 / 30.00 | — | 34.0 ms | 16.0 ms | 16.3 | 156 | **STOCK FG0** — Stayed `<5.15G` only via `lod 0.5` + `tex -1` + no REBLUR; 60.8% space density. |
| **Phase 0** | `DLSS Perf K · XeSS FG · 25×3` | 18,000 | 28.76 / 29.40 | — | 38.6 ms | 22.9 ms | 17.8 | 223 | **ZERO-CODE** — XeSS FG eliminated all 639 Streamline VRAM warns; still `tex -2` / no REBLUR. |
| **Phase 7.0 (Full)** | `624p Bal K · 100% Full + REBLUR` | 18,900 | 25.10 / 25.05 | 22.86 | 46.7 ms | 24.6 ms | 31.2 | 443 | **FULL ANCHOR** — 1st 100% Series S+ run (4★ cops stress, 7.9k d): 0 `0x80070057`, 16× AF, 32/32 REBLUR. |
| **Wave A + B** | `624p Bal K · 100% Full + REBLUR` | 60,300 | 26.98 / 27.50 | 25.32 | 45.7 ms | 23.6 ms | 68.8 | 205 | **+1.9 FPS** — Stripped stock `lod 0.5` bug; space 97.8% dense; depth twins `-76%`, PSO wait `-57%`. |
| **Wave C** | `624p Bal K · 100% Full + REBLUR` | 33,600 | 24.78 / 24.30 | 22.85 | 49.3 ms | 22.4 ms | 56.8 | 540 | **REGRESSED** — View cache & NT-WC hit 28.4 early, then `cliff_guard` trapped 372 MiB in L0. |
| **Pre-D / C.1** | `624p Bal K · FG OFF · Full` | 31,800 | 29.24 / 30.00 | 28.32 | 34.3 ms | 18.1 ms | 53.1 | 160 | **BREAKTHROUGH** — Fixed L0 cliff (`-750M`); 70.8% locked at 624p; 9.6M tex-global prunes, 1.56M fence skips. |
| **Wave D1** | `624p Bal K · FG OFF · Full` | 37,500 | 28.23 / 29.50 | 26.21 | 42.2 ms | 18.8 ms | 69.3 | 357 | **MIXED** — `-85%` PSO wait, `-193M` boot, 6k UAFs saved; exposed 500ms space locks & 2× files defrag. |
| **Wave D2** | `Mixed 720p/624p · FG OFF · Full` | 23,100 | 25.84 / 26.40 | 23.44 | 52.6 ms | 19.7 ms | 66.2 | 707 | **DEADLOCK** — Killed 500ms locks & unlocked `traced+toksvig` REBLUR; `PAUSE_OVER` trapped `+1 GiB`. |
| **Wave D2.4** | **`100% 720p Quality K · FG OFF`** | 32,400 | 25.02 / 24.90 | 22.04 | 52.7 ms | 18.7 ms | 79.6 | 660 | **720P BASE** — Closed deadlock (`-332M` early), `-91%` PSO evict; broke ring cache (`0`) & hit 5.9G wall. |
| **Wave D2.5** | `100% 720p Quality K · FG OFF` | 49,800 | 27.70 / 28.60 | 26.86 | 45.0 ms | 16.4 ms | 58.0 | 410 | **+2.7 / +4.8 FPS** — Restored ring cache (`128M`), WDDM residency (`+4.8` `>5.85G`); `KEPT=4352` 9.6× PSO evict. |
| **Wave D2.6** | `100% 720p Quality K · FG OFF` | 76,200 | 27.94 / 28.70 | 27.00 | 44.4 ms | 17.0 ms | 42.9 | 349 | **45m SOLID** — Reverted `KEPT=5120`, `pin_range` (`23→0` `0x80070057`); cold RT/DS ping-ponged 97.5%. |
| **Wave D2.7** | `100% 720p Quality K · FG OFF` | 8,728 | 25.95 / 29.30 | 14.43 | 42.7 ms | 16.1 ms | 147.8 | 1,583 | **LOCKUP BUG** — 98 native DXILs + `trim_34fb` crushed `<5.85G`, but `space=NORMAL` caused 4.5 FPS lockup. |
| **Wave D2.7.1** | `100% 720p Quality K · FG OFF` | 28,228 | 27.19 / 27.10 | 26.74 | 49.5 ms | 16.4 ms | 47.1 | 522 | **FIXED LOCKUP** — 0 asleep `≥100ms` stalls & 22.3 min FPS; blind `used>room` SpillGuard churned 650+ trims. |
| **Wave D2.7.2** | `100% 720p Quality K · FG OFF` | 47,428 | 28.44 / 29.30 | 26.58 | 42.0 ms | 13.7 ms | 38.4 | 394 | **CLOSED-LOOP** — SpillGuard (`7` trims), `-25%` drv, `38.4` longs/10k, `27.95` draw-std (`5.7k` avg draws). |
| **Wave D2.7.3** | **`720p Quality K · 30 FPS Segs`** | **39,205** | **28.02 / 28.55** | **27.45** | **45.7 ms** | **16.2 ms** | **53.3** | **384** | **RECORD 28.36** — 4/4 tweaks verified at `7.0k` avg draws (`65% >5.85G`): **28.36 draw-std**, **+1.51 Heavy**, **27.45 >5.85G**, **`0` short fallbacks**, **90.9% files**. *(Mid-run 60 FPS test hit `33.8 avg / 37.5 peak`.)* |

---

## Honest Engineering Scorecard — What Worked, What Was Tuned, What Backfired

<div align="center">
  <img src="docs/assets/03-system-scorecard.png" alt="Honest Engineering Scorecard — Verified Wins, Partial Systems Tuned in Wave D2.7.3, and Backfired Experiments Reverted" width="100%" />
</div>

### Core Architecture Changes Included in Wave D2.7.4

0. **Wave D2.7.4 — All 5 Remaining-Headroom Caveats Closed (`card.rs`, `files_card.rs`, `space.rs`, `textures.rs`, `views.rs`, Build `803365513251-20261228140137`):**
   - **Zero-Margin `multi_pool` `SpillGuard` + `8 MiB` Relief Credit (`card.rs`):** Removed the `+128 MiB` delay when strained above physical VRAM (`5,920 MiB`), cascaded into `space`/`TexPool` whenever `files_mib == 0`, and lowered `MIN_EFFECTIVE_BYTES` (`32 → 8 MiB`) so `16–24 MiB` multi-pool trims relax backoff instead of escalating to `24 s / +384 MiB`.
   - **Heavy-City Streaming & Surge Hitch Closure (`files_card.rs`):** Fixed `Worker::turn()` grave-recycling order so `Self::collect(card)` returns freed stretches *before* `fill()` allocates; blocked on-card defrag from calling `CreateHeap` (`make_existing()`); added **`16 MiB` over-budget heap granularity (`HEAP_BIG_OVER`)**; offloaded empty `ID3D12Heap` & staging `Chunk` WDDM drops onto bounded **`pc-files-drop`** (`LARP_PC_FILES_ASYNC_DROP=0` kill-switch).
   - **`space` Gone-Heap Recycling & Non-Oscillating Tiered Low-Watermarks (`space.rs`):** Both `Space::round()` and `ensure_tiles_for()` (`buffers` hot path) recycle fence-retired local-VRAM `gone` heaps in-place (`~100 ns`, `0` WDDM calls) before `CreateHeap`; aligned low-watermarks cleanly across tiers (`16 MiB` steady `short` = `SPARE_SHORT = 4` to curb `at_once` stalls, stepping to `8 MiB` over physical and `4 MiB` severe in exact lockstep with `SpillGuard`).
   - **Over-Physical Extreme-Scene VRAM Relief (`textures.rs`):** Tightened cold RT/DS `HIGH → MINIMUM` demotion to `300 f` (`10 s`) *only* when `used > physical_vram` (preserving `600 f` steady state and `2×` repromote immunity), and offloaded `TexPool::trim_empties()` / `tidy(false)` heap COM drops onto `pc-texture-drop`.
   - **Zero-Lock `Views` Zombie Reaper Watch (`textures.rs`, `views.rs`):** Gated the 30-frame 64-shard `reap_retired_ours` scan behind an atomic `retained_after_retire` epoch (`~1 ns`, `0` shard locks in normal play) with CAS clear once matured zombies drain.
1. **5-Tier WDDM Residency Hierarchy (`space.rs`, `views.rs`, `textures.rs`, `files_card.rs`, `card.rs`):**
   - `MAXIMUM`: 242 MiB frame arena, BVH, every-draw structural buffers (`views.tables`, `shifts`, `strides`, `kept`, `back_near`, `Mapped::new`).
   - `HIGH`: Active `space` dealt heaps (default; opt-in `LARP_SPACE_DEALT_NORMAL=1`), active RT/DS.
   - `NORMAL`: Placed SRV textures (`TexPool`).
   - `LOW`: Streamed `files_card` heaps.
   - `MINIMUM`: Cold RT/DS (`600f` / `20s`, strictly over-budget gated with `2×` repromote hysteresis — eliminated `97.5%` ping-pong).
2. **Closed-Loop Adaptive `SpillGuard` + Multi-Pool Surge Trim (`card.rs`, `frames.rs`, `pace.rs`, `files_card.rs`, `textures.rs`, `space.rs`, `hooks.rs`):**
   - Anchored to GPU physical VRAM (`5,920 MiB` on RTX 4050) — **0 wasted trims** across `5.15–5.92 GiB` normal 720p play (`>650 → 7` trims/session).
   - Tracks live frame-time EMA vs target FPS (`Pace::set()`); smoothly relaxes exponential backoff below physical VRAM (`used <= base` for ~1.5 s).
   - On strained over-physical surges (`>= phys + 128 MiB`), non-blockingly (`try_lock()`) trims aged empty heaps across `files_card` + `textures::TexPool` + excess `space` dealt heaps while preserving warm spares.
   - `KEPT_OVER_STEADY = 2.0 s` warm-spare TTL + strain-eased defrag `(16, 2M) → (8, 1M)`.
3. **Zero-Trust Audited Upstream Ports (`tequila-v0.8.1` + `Prosecco v7.2.0`):**
   - **98 / 122** BLAKE3-verified `BUILTIN_NATIVE` DXIL overrides + `trim_34fb` GI resolve bounds-trim + vectorized RT unpack / corners4 / clean_pair compute shaders.
   - View ring cache (`26.1M/10kf` hits, `-59%` one-draw transient views), tex-global & RAR barrier pruning, off-lock `space` `CreateHeap`, **`1,904 MiB` low-VA `SECOND`** (`+112 MiB` / `+1,792` low-VA granules live-verified under `SHORT = 0x7fff_0000`), `AVX2` NT-WC writes, `streamed::pin_range()`, 32-shard buffer registry, `mmap` + `RwLock` PSO cache (`KEPT_SMALL_VRAM=5120`), async texture & PSO COM drop workers, 5-worker streaming + `FINER SPEED`, `V716_REBLUR traced+toksvig`, `16× AF all_visual`, and `soft` mipBias.

---

## Draw-Standardized 720p Matrix & Wave D2.7.3 Shipped Tunings

<div align="center">
  <img src="docs/assets/04-draw-band-and-d273.png" alt="Pure 720p DLSS Quality K FG-OFF Draw-Standardized Matrix and 4 Wave D2.7.3 Surgical Adaptive Tunings" width="100%" />
</div>

### Live RTX 4050 GPU `TEQUILA_D3D_DEBUG=1` Verification Receipts (Wave D2.7.4)

All 5 Wave D2.7.4 fixes and Wave D2.7.3 tunings passed live hardware D3D12 Debug Layer tests with **`0` complaints (`129/129` test executions PASS)**:
- `render::card::tests`: **9/9 PASS** (zero-margin strained `multi_pool` at `phys + 30 MiB`, `16 MiB >= 8 MiB` relief credit without false backoff, calm backoff reset)
- `render::files_card::tests`: **16/16 PASS** (`wave_d274_over_budget_16mib_heaps_defrag_no_grow_and_async_drops`, `what_the_card_has_no_room_for_lies_beside_it`, `what_is_left_in_many_heaps_moves_into_few`)
- `render::textures::tests`: **11/11 PASS** (`wave_d274_over_phys_cold_rtds_async_pool_drop_and_retained_watch`, `wave_d273_texpool_trim_empties_respects_age_and_spare`)
- `render::space::tests`: **30/30 PASS** (`wave_d274_recycles_gone_heaps_and_aligns_low_watermarks` + `1,904 MiB` low-VA `SECOND` live-granted below `SHORT = 0x7fff_0000`)
- `render::views::tests`: **15/15 PASS** (`wave_d274_zombie_reaper_zero_lock_fast_path_and_frame_triggered_reap` + `wave_d26_zombie_reaper_frees_retired_ours_safely`)
- `render::frames::tests`: **8/8 PASS** · `render::hooks::the_engines_calls`: **1/1 PASS**
- Kill-switch parity (`LARP_PC_SPILL_TRIM=0`, `LARP_PC_ADAPTIVE_PACE=0`, `LARP_PC_FILES_ASYNC_DROP=0`, `LARP_PC_TEX_ASYNC_DROP=0`, `LARP_COLD_RTDS_DEMOTE=0`, `LARP_REAP_ZOMBIE_VIEWS=0`): **39/39 PASS**
- Launcher frontend (`node --test` + `tsc --noEmit` + `vite build`) & Rust (`cargo test --locked --offline`): **509/509 PASS**

---

## Full Honest Benchmark Report

View the complete interactive HTML report at **[`docs/prosecco_v7_honest_benchmark.html`](docs/prosecco_v7_honest_benchmark.html)**, or inspect the full high-resolution infographic below:

<details open>
<summary><strong>Full High-DPI Benchmark Infographic (<code>docs/prosecco_v7_honest_benchmark.png</code> — click to zoom)</strong></summary>

<br />

<p align="center">
  <a href="docs/prosecco_v7_honest_benchmark.png">
    <img src="docs/prosecco_v7_honest_benchmark.png" alt="Full Prosecco V7 Wave D2.7.2 vs Stock V7 Honest Benchmark Infographic" width="100%" />
  </a>
</p>

</details>

---

## Safe Runtime Kill-Switches

Every single system introduced across Waves A → D2.7.4 can be toggled off independently via environment variables for instant A/B testing or bisection:

<details>
<summary><strong>Click to expand complete kill-switch table</strong></summary>

| Wave | Environment Variable | Default | Effect When Overridden |
| :--- | :--- | :--- | :--- |
| **D2.7.4** | `LARP_PC_FILES_ASYNC_DROP=0` | `1` | Reverts `pc-files-drop` async empty-heap & staging-chunk COM drops to inline drop |
| **D2.7.2 / D2.7.3 / D2.7.4** | `LARP_PC_SPILL_TRIM=0` | `1` | Disables closed-loop physical-VRAM `SpillGuard` + multi-pool surge trimming |
| **D2.7.2 / D2.7.3 / D2.7.4** | `LARP_PC_ADAPTIVE_PACE=0` | `1` | Disables frame-time EMA strain detection, strain-eased defrag & `16 MiB` over-budget file heaps |
| **D2.7.1** | `LARP_SPACE_DEALT_NORMAL=1` | `0` (`HIGH`) | Opt-in demotion of active `space` dealt heaps from `HIGH` to `NORMAL` |
| **D2.7** | `LARP_SPACE_HEAP_MB=1` | `4` MiB | Opt-in A/B test of 1 MiB `space` dealt heap granularity |
| **D2.7** | `LARP_PC_TEX_ASYNC_DROP=0` / `LARP_PC_PSO_ASYNC_DROP=0` | `1` | Reverts async texture / PSO COM object drop workers to inline drop |
| **D2.7** | `LARP_PC_COMPILED_MMAP=0` / `LARP_PC_BUFFER_SHARDS=0` | `1` | Disables `mmap` PSO disk cache / 32-way sharded buffer registry |
| **D2.7** | `LARP_PC_RECORDER_OPT2=0` / `LARP_PC_TRANSFER_OPT=0` | `1` | Disables opt2 command recorder & transfer fast paths |
| **D2.7** | `LARP_PC_PACE_HIRES=0` / `LARP_PC_CARD_POLL_CACHE=0` | `1` | Disables high-res waitable pacing timer / DXGI poll cache |
| **D2.6** | `LARP_COLD_RTDS_DEMOTE=0` / `LARP_REAP_ZOMBIE_VIEWS=0` | `1` | Disables cold RT/DS `MINIMUM` demotion / 24-frame zombie view reaper |
| **D2.5** | `LARP_RESIDENCY_PRIORITY=0` / `LARP_PC_RENDER_PIPELINES=5120` | `1` / `5120` | Disables 5-tier WDDM residency hierarchy / tunes small-VRAM PSO cache cap |
| **D2** | `LARP_REBLUR_HITDIST=0` / `LARP_REBLUR_TOKSVIG=0` | `1` | Reverts `V716_REBLUR` hit-distance & Toksvig specular filtering upgrades |
| **D1 / Pre-D** | `LARP_PRUNE_TEX_GLOBAL_WAIT=0` / `LARP_WC_NT_COPY=0` / `LARP_VIEW_CACHE=0` | `1` | Disables tex-global barrier pruning / AVX2 NT-WC copy / view ring cache |
| **Launcher Play** | `LARP_PC_JOB_LOOK` / `LARP_PC_TEXTURE_BIAS` / `LARP_ANISO_ALL` | `15x2` / `soft` / `1` | Any user-set shell/batch env value automatically overrides the launcher default |

</details>

---

## Documentation, Building & Attribution

- **[SETUP.md](SETUP.md)** — Reflection modes (`BEER + REBLUR`), frame generation, troubleshooting, and crash sharing.
- **[V7-BUILD.md](V7-BUILD.md)** — Complete Windows x64 build instructions (`7.0.18`), DXC shader compilation, and optional NVIDIA NRD v4.18.0 adapter build notes.
- **[TEST-VERSION.md](TEST-VERSION.md)** — Base V7 weather, atmospheric effects, and known limits.
- **[CREDITS.md](CREDITS.md)** & **[native/UPSTREAM-ATTRIBUTION.md](native/UPSTREAM-ATTRIBUTION.md)** — Full upstream attribution (**Prosecco**, **VODKA**, **Tequila**, **Hustler**, **Darner**, **LarpSandwich Native**, **LMB**, **Whiskey**, **NEAT**, **D3D12MA**, **NVIDIA NRD**, and community contributors).
- **[LICENSE](LICENSE)** — Free software under the **GNU General Public License, version 3 (GPL-3.0)**, with no warranty. Independent of the game's developers.

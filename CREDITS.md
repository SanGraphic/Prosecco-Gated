# Prosecco V7 credits

I integrated the D3D12 and program preparation work from recompdev/tequila v0.7.0 (commit 2eb92b69a8be347bbef021afad5c3fdbc74ab874), including work from Hustler by CoinTosser and Darner by C-GDev. See [upstream acknowledgements](native/UPSTREAM-ATTRIBUTION.md) and LICENSE. I retained VODKA and earlier Prosecco contributions in the source. The Windows build uses Native D3D12.

## Changes in V7

**Modification notice dated 26 December 2026.** Update version 7.0.18 incorporates my V7 test changes described below. I added a separate Apex ANR installation, an opt-in diagnostic summary through Sentry, full preparation of the known catalog, a revised F9 display and V7 hardware presets. The tree transition and reflected shadow filtering options were inspired by PengVIn. I kept both optional. The Windows archive excludes game files, third-party frame generation packages and the private REBLUR adapter.

## Earlier reflection work

I adapted the existing Native and LMB reflection paths for an optional full-size game-filtered mode, feedback-controlled opaque sampling, frame-specific selection, GPU timing and diagnostics. I retained the underlying authors’ notices. Automatic quality changes are limited to the selected experimental Adaptive reflection mode. The earlier V7 stability work includes current-frame recovery and guards for resource retirement and geometry input ranges.

I added the BEER+ edge pass and an optional interface for the [NVIDIA Real-Time Denoisers SDK](https://github.com/NVIDIA-RTX/NRD). The separate adapter uses NRD 4.18.0 REBLUR and NRI under their respective terms. The Windows archive does not include that adapter or the NVIDIA SDK. I also added reversible removal of the verified Apex ANR B20 package.

## Changes in Prosecco 6.5.1

**Modification notice dated 26 December 2026.** I modified Prosecco 6.5.0 under GPLv3. This test version adds later VODKA corrections for water, lamp shadows, road and clothes colours, glass, reflections and Ray Reconstruction, engine methods from Darner, and lighting for cards without ray tracing from Darner, PascalVODKA and AURA (all GPL-3.0). The matching source archive is Prosecco-v6.5.1-source.zip and is handed out together with it.

## Changes in Prosecco 6.5.0

On 25 December 2026 I added an optional time-of-day adjustment to the directional shadow cascades. Credit to [Peacerabbit](https://github.com/Peacerabbit/lmb-sun-shadow-fix) for identifying the retail cascade split function and its calling convention. I left the original atlas dimensions, local lights and visibility controls intact. I also changed replay, frame pacing and the launcher. [MFG Unlocker](https://github.com/dashdogy/MFG-Unlocker) by dashdogy, Intel XeSS, NVIDIA Streamline, and the earlier Apex ANR with OptiScaler were separate optional runtimes. I retired ANR in 7.0.16. Their authors retain their rights. Earlier notices follow.

## Changes in Prosecco 6.2.3

**Modification notice dated 25 December 2026.** I modified VODKA 0.8.0 under GPLv3. I adapted vehicle placement and coordinates from LARP Even Better’s bench_route.rs and spawn_spot.rs under GPL-3.0-or-later. The road controller, separate vehicle track and original-frame measurements are Prosecco changes. The matching local source archive is Prosecco-v6.2.3-source.zip. The previous notices follow.

## Changes in Prosecco 6.2.2

**Modification notice dated 24 December 2026.** I modified VODKA 0.8.0 and distribute this version as Prosecco 6.2.2 under the GNU General Public License version 3 (GPLv3). The original credits and licence notices below remain in effect.

- **[larp-more-better](https://github.com/larp-more-better/larp-more-better)** made BEER and BEER+, the ray-traced lighting and reflections. GPL-3.0-or-later.
- The PS5 Pro preset is adapted from **[Tequila](https://github.com/recompdev/tequila)** v0.3.0 by recompdev and from larp-more-better v0.6.3. GPL-3.0.
- **Neural Rendering (DLSS 5)** is work by bangforyourbuck-sudo, somacoder, Git-Uzair, morphberry, Giuseppe Barchetta, Jx275, clshortfuse and 0xNic11, through VODKA. GPL-3.0. Its model is an optional download from the [dlss-unlocked](https://github.com/ShyVortex/dlss-unlocked) project by ShyVortex. It is not bundled with Prosecco.
- **AMER** © 2026 Moriz Brasco, GPL-3.0-or-later. See the [licence](licenses/AMER/LICENSE), [notice](licenses/AMER/NOTICE) and [full credits](licenses/AMER/CREDITS.md).
- **[ViceHook](https://vicehook.com/)** by Ethan Aldrich is available under the MIT licence. It is an optional download fetched directly from the author. I do not bundle it with Prosecco.
- **Outfit** by The Outfit Project Authors and **Figtree** by The Figtree Project Authors are the typefaces, in place of Archivo. Both use the SIL Open Font License 1.1: [Outfit](licenses/Outfit-OFL.txt), [Figtree](licenses/Figtree-OFL.txt).
- The launcher window, the performance display (F9) and the in-game menu (F10) are written for Prosecco. The work underneath them comes from the projects below.

**Source code.** The complete source of this exact version, with the build scripts, is `Prosecco-v6.2.2-source.zip` on the [same release page](https://github.com/angrybirdsoriginaldev/prosecco/releases/tag/v6.2.2) as the Windows package. If you pass Prosecco on, pass the source on too.

## Where Prosecco comes from

I built Prosecco on **[VODKA](https://github.com/skuza-oss/vodka) by skuza and contributors**. They deserve credit for the Windows runtime, launcher, the frame-time line in the F9 display, hardware detection and much of the graphics and memory work behind Prosecco. I maintain Prosecco independently.

## Where the work began

VODKA credits **Marvisak and the [VIctory](https://github.com/Marvisak/VIctory) contributors** for the original compatibility layer, the **[CNF build of larp](https://github.com/roystonfernz21/CNF-larp-GTA-6)** for its direct source base, and **ivall and the XCL contributors** for reference work. Thanks also to the [larpcity/larp](https://github.com/larpcity/larp) and [Community Enhanced larp](https://github.com/gamingwithhomie/larp) contributors.

I inherited work that VODKA credits to TrustNo1 and the Darner team for input and graphics controls, SpaYco and the OceanDrive team for pipeline compilation and Series S upscaling, GIMZZY for audio and memory work, and joshdude’s PengVIn for texture layout caching. The [VODKA README](https://github.com/skuza-oss/vodka/blob/7fc1ea06e380a0159d895c24743615d24f23bcdc/README.md) records more contributors and their individual changes.

## Contributions I adapted

| Contributor | Work brought into Prosecco |
| --- | --- |
| **pitxyqq** · [VODKA #4304](https://github.com/skuza-oss/vodka/pull/4304) | Optional whiter sunlight. The time-of-day data layout and update logic draw on [VISE](https://github.com/letilav0/VISE) by letilav0. The colour temperature variables come from [No Filter](https://github.com/keiranross/nofilter) by keiranross. |
| **Finesse9x** · [VODKA #4272](https://github.com/skuza-oss/vodka/pull/4272) | Photo Mode export of OpenEXR and TIFF files when the scene image is available before tone mapping. |
| **Finesse9x** · [VODKA #4271](https://github.com/skuza-oss/vodka/pull/4271) | Xbox Impulse Trigger feedback on supported controllers. |
| **TrustNo1 and the Darner team** · [Darner b71ed85](https://git.gtahub.st/TrustNo1/Darner) | The estimate of indirect light for cards without ray tracing tier 1.1, and the floor under the light measured for the phone screen. GPL-3.0-or-later. |
| **CheatoOfficial** · [PascalVODKA 2bd4b7f](https://git.gtahub.st/CheatoOfficial/PascalVODKA) | Running the ray programs on those cards with every ray finding nothing, and where a light estimate can go. GPL-3.0. |
| **AURA** · [AURA f135bbb](https://git.gtahub.st/github/nogueiraaaabb--aura) | Ray structure tests that always miss on those cards. GPL-3.0. |

These links identify the original proposals. I adapted them locally, including checks for unsupported hardware and missing image data.

## What I learned from SHADDER

Thanks to **[shadder6 and the SHADDER contributors](https://github.com/shadder6/SHADDER/releases/tag/v11.5)**. I studied the v11.5 source archive, especially how it remembers recently evicted textures and sets a memory budget for 6 GB cards.

I adapted those ideas to Prosecco’s existing memory manager. The texture memory remembers a limited number of identities. After a normal reload, an eligible texture can get a second chance before eviction. The budget respects lower system limits and leaves 160 MiB in reserve at the 4,800 MiB cap, giving a working target of 4,640 MiB. Actual usage can exceed that target.

I also added separate controls for memory growth under pressure, combining tightly packed readback copies, and scheduling an extra ready graphics task. Prosecco includes no SHADDER executables or helper binaries. I haven’t established a gameplay speedup for these changes.

## What I took from Darner

Thanks to **[Darner](https://git.gtahub.st/TrustNo1/Darner)** and its contributors, licensed GPL-3.0-or-later. These engine changes are written after theirs: the title's thread priorities (Jesper-Andersson and grosterr), keeping the game's graphics heap on the card, the frame generation wait, the processor placement of equal chiplets and small fast classes, and joined archive reads (trustno1-coder), and keeping the list of visible objects within its room (grosterr, after a VODKA pull request named in the source). The trial that writes draws down from the engine's own state is mine, and uses where Darner found that state. Prosecco's reflections, ray tracing, textures and shaders are not Darner's.

## The rewritten shaders

The rewritten shaders for NVIDIA cards, included but switched off in this version, are the work of **[LARP Even Better](https://git.gtahub.st/larp-even-better/larp-even-better)** and its contributors, licensed GPL-3.0-or-later. Prosecco carries the files of its `eb-shaders` folder (`swap` and `pairs`, commit `637985b920e0703d7137cfb7bd1bce23c1e85cb3`) unchanged in `even-better`, with their licence. The change that lets the game shrink its shadow maps by drawing, which saves graphics memory, comes from the same project. The benchmark's flying camera is written after its `bench_route.rs` and `spawn_spot.rs`, and where the game keeps its weather types was read by **[El1xr](https://github.com/kylepelham/El1xr)**, GPL-3.0. The engine code that loads the shaders is mine, and so is the list of what each one reads, made with their own translator.

## Named beside the code

Many fixes came from single contributors, and the source says so next to each one. Among them, with their project where one is named: ka1qux (Clancy), nerofrizzy (Whiskey), hodenbaer, recompdev (tequila), TrustNo1 (Darner), iceboerg00 (larp-amd), VGLALALA (vodka-rdna), tomk134 (vodka-fw), lobomfz (VIctory-xmem), Nerr (larp-nerr), SousaTrashBin, CGBJ, jfm1894, cuddlyblanket (larp-frontier), Arkenoz, JamesCicada, MarkPorohnja, PoolBoyVI, TibixDev, lemonteaau, lanjak, lucasreis1, borxR, rinsrevenge, eyyun, pLexiiCoGrapher, somacoder, otormund, iguessrob, DILIH, Spood and the longroad and VIctory-RTX authors. **sov87** wrote the [weather fix](https://github.com/sov87/larp-weather-fix) that Prosecco’s weather repair builds on.

If your work is in here and your name is not, open an issue and it will be put right.

## Components and licences

Thanks to **outcome** for [VI-Ultrawide](https://github.com/outcome/VI-Ultrawide), **AMD** for D3D12 Memory Allocator, **NVIDIA** for NVIDIA Image Scaling, and the **Opus** and **libdeflate** contributors.

VODKA identifies its licence as GPL-3.0-or-later. I distribute my changes under GNU GPL version 3. The source archive includes the licence, the build scripts and the component notices. The Windows package includes the GPL text and a separate `licenses` folder. Third-party components retain their own terms.

# FrameForge Pro

A unified, Rust-native video editor for Windows: **FilmCraft's** nonlinear editing engine
and **EffectCraft's** compositing and motion-graphics engine in one application, with
Premiere Pro-inspired professional workflows.

> **Status (2026-12-20): a working prototype editor, not yet a Resolve competitor.**
> [docs/FEATURE_PARITY.md](docs/FEATURE_PARITY.md) is the authority on what works. Its tables
> have 33 rows verified by a named test or CI run (✅), 31 partly done (🟡) and 16 not started
> (⬜). Nothing is stubbed or faked.

**What works today, with tests in CI:**

- **The core journey.** Import media, edit a multitrack timeline, apply a real effect,
  preview it, save, reopen and export, then re-decode and check the exported file.
- **Projects.** `.ffproj` projects with autosave and crash recovery, an unsaved-changes
  guard, and one undo history shared by timeline and effect edits.
- **Timeline editing.** Targeting, insert/overwrite, ripple/roll/slip/slide, markers,
  In/Out with lift/extract, speed/freeze/reverse, transitions and captions.
- **Tracks.** Visibility, mute and solo change what preview, the mix and the exported file
  contain.
- **Export.** H.264 + AAC, ProRes, DNxHR, Motion-JPEG and WAV, each exported and decoded back
  in CI. Presets, range choice, an export queue, overwrite confirmation and cancel with
  partial-file cleanup.
- **Effects.** 307 EffectCraft effects run through preview and export, with typed
  parameters and scalar keyframes.
- **Workspaces.** Eight workspaces (Editing, Effects, Color, Audio, Compositing, Text &
  Graphics, Masking with its Roto AI tab, and Export), on a dockable panel layout with
  rebindable shortcuts.

**Roto AI is optional and external.** No model weights or Python runtime ship with the app;
the user installs them and consents to any download. Masks publish into a cache that preview
and export read. The app drives these backends:

- **XMem** as a tracker.
- **Cutie** as a tracker. Its worker is written but has never been run.
- **MODNet** for portrait matting on ONNX Runtime's CPU provider.

XMem and MODNet were measured on the target laptop, locally and not in CI. See
[docs/ROTO_ENGINE.md](docs/ROTO_ENGINE.md).

**Measured on the target laptop** (Ryzen 5 7530U, local, not CI), from `bench-1080p`:

- 1080p preview runs at 43–48 fps at full resolution, with slow frames up to about
  125 ms, and at 114–133 fps at half resolution.
- Export runs at about 20–23 fps for H.264 and for ProRes.
- These figures are optimistic, because the source is generated bars re-encoded as H.264.

**Main gaps:**

- Preview quality, proxies and caching.
- Colour scopes, curves and wheels.
- Audio meters and automation.
- HEVC/AV1 export and hardware encoding.
- Multicam, interchange (OTIO/EDL), an installer.

The row-by-row list is in FEATURE_PARITY. [docs/BASELINE_AUDIT.md](docs/BASELINE_AUDIT.md)
is the historical October 2026 audit.

## Command line

| Command | What it does |
|---|---|
| `frameforge-pro` | The application window. |
| `frameforge-pro selftest` | The foundation self-test (CI runs it on every build). |
| `frameforge-pro catalog` | The effects registry as JSON. |
| `frameforge-pro roto-bench [frames]` | Times the Rust frame-export path the roto workers read. |
| `frameforge-pro bench-1080p [frames]` | The 1080p editing, playback and export benchmark. |

## One application, two engines

| Engine | Provides | Upstream |
|---|---|---|
| FilmCraft (`filmcraft-*`) | project model, bins, multitrack timeline, frame-accurate trimming, colour, audio mixing, pure-Rust media codecs, export | [storytold/filmcraft](https://github.com/storytold/filmcraft) |
| EffectCraft (`effectcraft-*`) | layers, keyframes, masks, the effects catalog, text and shapes, tracking, 3D, GPU compositing with CPU fallback | [storytold/effectcraft](https://github.com/storytold/effectcraft) |

Both engines already share the exact same time representation — an integer `Tick` at
254 016 000 000 per second — which is the property the whole integration stands on.
`frameforge-core` owns that shared surface, cross-checks it against both engines
(`verify_foundation`), and grows it as the integration proceeds.

## Branches

| Ref | What it is |
|---|---|
| `frameforge-dev` | The original C++/Qt/QML/MLT application (Kdenlive fork, GPL-3.0). **Preserved unchanged** as the recoverable pre-rewrite state. |
| `frameforge-cpp-legacy` (tag) | Marks the last C++ commit (`2601eb5`) before the rewrite. |
| `frameforge-rust-rewrite` (branch) | **This branch** — the active Rust rewrite. |

The legacy application is not built, bundled, or hidden underneath anything here: it is
gone from this working tree and remains fully recoverable on the refs above.

## Development workflow — cloud builds only

All compilation and testing runs on GitHub Actions; the local machine needs only git
(plus an optional minimal Rust toolchain for formatting).

1. Edit, commit, push to `frameforge-rust-rewrite`.
2. CI (`windows-2025`) runs: rustfmt check, clippy (`-D warnings`), `cargo check`,
   `cargo test`, `cargo build --release`, and the built binary's self-test.
3. Fix what CI reports; iterate.

No local Cargo builds. No Qt, no MSVC Build Tools, no LLVM, no KDE Craft, no CUDA.

## License

MIT OR Apache-2.0 — see [LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE),
[NOTICE](NOTICE) and [docs/PROVENANCE.md](docs/PROVENANCE.md).

No GPL code from the legacy application is included in this branch. FrameForge Pro is
not affiliated with Adobe, KDE, or Blackmagic; no proprietary code or assets are
included.

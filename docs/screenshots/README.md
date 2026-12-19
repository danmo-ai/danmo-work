# Product screenshots

Real UI captures of the **native Rust desktop app** (`native/` + `danmo-ui`) for README and docs. **Prefer the interactive carousel** for bilingual captions; GIF is for GitHub README embed only.

| Asset | Use |
|-------|-----|
| [`carousel.html`](./carousel.html) | **Primary** — screenshot + one-line caption, ZH/EN toggle, auto-play |
| `carousel.gif` | README embed (screenshots only; captions in HTML) |
| `carousel-still.png` | Link preview / social cards (1280px wide, from `ui-workspace.png`) |
| `ui-*.png` | Source screenshots (1440×900, Chinese UI, dark theme unless noted) |

## Slides (13)

1. **Workspace + Plan** — `ui-workspace.png` · native workspace, live turn, Plan panel, composer status chips  
2. **Trajectory** — `ui-trajectory.png` · tools / approvals / specialist delegation timeline  
3. **File Stage · Markdown** — `ui-markdown.png` · project file tree + Markdown preview  
4. **Office · Word** — `ui-office-word.png` · BetterOffice Word surface in the Files tab  
5. **Office · Sheet** — `ui-office-sheet.png` · BetterOffice Sheet surface  
6. **Office · Slides** — `ui-office-slides.png` · BetterOffice Slides surface  
7. **Changes + Diff** — `ui-changes.png` · per-turn file changes with unified / split diff  
8. **Experts & teams** — `ui-experts.png` · Expert team library (Team / builtin / custom)  
9. **Skills library** — `ui-skills.png` · SKILL.md editor, instructions / files / tool bindings  
10. **Connectors / MCP** — `ui-connectors.png` · MCP connector configuration  
11. **Model catalog & providers** — `ui-provider-catalog.png` · models.dev v2 provider picker  
12. **IM channels** — `ui-channel-weixin.png` · WeChat channel settings  
13. **Human-in-the-loop approval** — `ui-request-permission.png` · approval dock before risky shell  

## Extra assets (not in carousel)

| File | Content |
|------|---------|
| `ui-workspace-light.png` | Workspace + Plan in the light theme |
| `ui-board.png` | Session board view |
| `ui-code.png` | Code tree + source viewer |
| `ui-office-pdf.png` | Native PDF viewer |
| `ui-memory.png` | Memory tab |
| `ui-tables.png` | Table Store grid |
| `ui-terminal.png` | Integrated terminal |
| `ui-inspector.png` | Session inspector |
| `ui-request-question.png` | `ask_user` dock with options |
| `ui-skills-market.png` | Skills market |
| `ui-plugins.png` / `ui-plugins-market.png` | Plugin library / market |
| `ui-connectors-market.png` | Connector market |
| `ui-knowledge.png` | Knowledge base Markdown |
| `ui-automations.png` | Automations |
| `ui-usage.png` | Usage dashboard |
| `ui-settings.png` / `ui-settings-provider.png` / `ui-provider-models.png` | Settings · provider connection & model enablement |
| `ui-settings-runtime.png` | Runtime / sandbox settings |
| `ui-channel-feishu.png` | Feishu channel settings |
| `ui-hub.png` | Remote Hub pairing |
| `ui-appearance.png` | Appearance / theme settings |
| `ui-composer-skills.png` | Composer skill picker |
| `ui-browser-panel.png` / `ui-browser-live.png` | Browser panel / Agent browser live preview |
| `ui-computer-window.png` | Computer-use desktop preview window |

## Open locally

```bash
open docs/screenshots/carousel.html
# or
python3 -m http.server -d docs/screenshots 8765
# → http://127.0.0.1:8765/carousel.html?lang=zh
# → http://127.0.0.1:8765/carousel.html?lang=en&fast=1
```

### Query params

| Param | Effect |
|-------|--------|
| `lang=zh\|en` | Caption language |
| `autoplay=0` | Start paused |
| `fast=1` | 3.5s per slide (default 5s) |

## Regenerate

Screenshots come from the offline demo in the native app (`NativeApp::demo`), rendered headlessly with `egui_kittest`:

```bash
# 1. Render the gallery to out/run/readme/*.png
cargo +1.100.1 test --manifest-path native/Cargo.toml --test preview --offline \
  preview_readme_gallery -- --ignored --exact --nocapture

# 2. Copy the shots you need into docs/screenshots/ (names above), then rebuild GIF + still
TMP=/tmp/carousel-build && rm -rf "$TMP" && mkdir -p "$TMP/slides"
SLIDES=(ui-workspace ui-trajectory ui-markdown ui-office-word ui-office-sheet \
  ui-office-slides ui-changes ui-experts ui-skills ui-connectors \
  ui-provider-catalog ui-channel-weixin ui-request-permission)
i=0; for s in "${SLIDES[@]}"; do
  ffmpeg -loglevel error -y -i "docs/screenshots/${s}.png" \
    -vf "scale=1080:-1:flags=lanczos" -pix_fmt rgb24 "$TMP/slides/$(printf '%02d' $i).png"
  i=$((i+1))
done
ffmpeg -loglevel error -y -framerate 1/3.5 -i "$TMP/slides/%02d.png" \
  -vf "split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=5" \
  -loop 0 docs/screenshots/carousel.gif
ffmpeg -loglevel error -y -i docs/screenshots/ui-workspace.png \
  -vf "scale=1280:-1:flags=lanczos" docs/screenshots/carousel-still.png
```

The preview test also covers composer pickers, settings tabs, channels, browser / computer windows, and all module pages; run it with `--nocapture` to list every written file.

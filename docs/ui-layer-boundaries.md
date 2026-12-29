# Native UI layer boundaries

The native workspace composes product behavior from the shared Danmo UI layer. The same shared crates can serve short drama, work-agent, novel, audio/video and other AI productivity tools without importing any product domain.

| Layer | Owns | Examples |
| --- | --- | --- |
| danmo-ui-core | JSON theme assets, semantic tokens, typography metrics, radii, motion presets | Theme, ThemeInfo, ThemeSwatch, motion |
| danmo-ui-egui | Reusable themed controls and workspace surfaces | WorkspacePane, buttons, inputs, tabs, cards |
| danmo-shell-egui | Product-neutral desktop shell primitives | Inspector, command palette, preference forms, generic tool cards |
| Document crates | Document rendering/editing surfaces, not product persistence | Markdown, code/diff, PDF, Word, Sheet, Slides, WebView |
| danmo-work/native | Window policy and product composition | Native traffic lights/caption buttons, session tabs, panel tabs, projects/sessions, Agent panels, API data |
| danmo-work/native widgets | Work-specific Composer and Agent workflow | Composer surface, skill/expert pickers, pending queue, approvals, model/agent/effort state, attachments, plan mode |

## Rules

- Shared widgets never import danmo-work or product domain types.
- Product code chooses layout, routing, persistence and API behavior; shared code owns reusable visual/theme primitives.
- Use Theme::named, all_themes, ThemeInfo::swatch and WorkspacePane rather than hardcoded product colors, radii or shadows.
- Surfaces follow the system-blue ladder: content cards and grouped sections use `bg_group`; floating Composer, pickers, approvals and popups use `bg_popover`. Readable captions use `label_tertiary`; `label_quaternary` stays on decorative marks.
- Session and settings sidebars use `ListRow::sidebar(true)`. Filter fields use `TextInput::search(true)`. Title-bar chrome groups related icon buttons in `ToolbarGroup`.
- The central conversation is one panel. The product-owned Composer is overlaid by the host; model and Agent state stay in danmo-work.
- Composer, its pickers and queue live in native/src/widgets/composer*.rs. Session/Agent activity, message, approval and tool workflow types also remain in native/src/widgets.
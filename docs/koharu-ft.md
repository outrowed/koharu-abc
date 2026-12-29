# koharu-ft notes

koharu-ft is a fork of koharu-rs/koharu. koharu-abc inherits what it added. This page lists behaviour that is specific to koharu-ft so it is not mistaken for upstream, and so the koharu docs in [packages/docs](../packages/docs/index.mdx) are not read as the whole story.

Upstream's documentation describes the base editor. Where a feature below is missing from it, this page is the reference; where upstream still fits, prefer the upstream page.

## Interface and appearance

- **Color themes**: a palette picker with `koharu`, `aniswipe`, `ocean`, and `matcha`, saved in local storage.
- **Interface animations**: a toggle; when off, transitions snap instead of animating.
- **Hardware panel**: a Settings tab showing the runtime's device and acceleration state.
- **Settings → Renderer**: per-script default styles (font, weight, italic) for new projects; see the upstream [Settings](../packages/docs/reference/settings.mdx) page.

## Editor

- **Page navigation**: arrow keys turn pages; Page Up / Page Down are bindable in Settings → Keyboard.
- **Chapter markers**: a chapter name per page, edited in the page rail; the page rail and gallery group a series' chapters.
- **Merge into spread**: joins pages into a two-page spread from the page rail.
- **Rectangle layer selection** and marquee selection.
- **Copy and paste text layers**.
- **Find and replace translations**: a find panel lists matches with replacement previews and can rewrite all of them in one undo step.
- **Live font previews** for selected text, keyboard navigation in the font picker.

## Translation

- **Project glossary**: names and terms with the translation each always takes, stored in project metadata. The model receives the entries that match the page. Open it from the title bar's **Glossary** menu; edits save in one undo step.
- **Manga OCR CPT-flex** as an OCR model, alongside upstream's models.

## Export

- **Batch export dialog**: format, page scope (all or selected), filename templates, optional subfolders, and cancellation.
- **Exports run as background jobs** and appear in the activity center.
- **ComicInfo.xml** is written into a CBZ, with series, page count, and reading direction.
- **Ask before replacing files** when the picked folder already holds files the export would overwrite.

## Server side

The processing server (`koharu-server`) and its whole-run wire are a koharu-ft addition; koharu-abc extends them with per-stage inference. See [Architecture](architecture.md) for how the two fit together.

## Models

The inpainting model set in this tree includes PowerPaint, MI-GAN, the Manga inpainter, and FLUX.3 Klein, on top of LaMa. The accepted names and aliases are in the [model catalog](remote-execution.md#model-names).

## Build and CI differences

- The fork's workflows are lint and test only; release and PR automation are upstream's.

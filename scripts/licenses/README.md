# Licence sources for packaged dependencies

`scripts/bundle-notices.py` uses licence files from Cargo's locked target
dependencies and the packages reported by Vite. `fallbacks.json` maps exact
package versions to texts omitted from the published archives. When updating
a mapped package, check its new archive and upstream licence before moving its
entry.

| File | Source |
| --- | --- |
| `JetBrainsMono-OFL.txt` | JetBrains Mono `OFL.txt` at the commit in `JetBrainsMono.rev`. `scripts/fetch-fonts.sh` verifies the three webfonts against that commit's SHA-256 values. |
| `alloc-stdlib-LICENSE.txt` | [Dropbox's repository at the crate's published revision](https://github.com/dropbox/rust-alloc-no-stdlib/blob/0a81fd6928ea3b33c8cd484aa4575d50ffb98012/LICENSE) |
| `objc2-LICENSE.md` | [objc2's upstream statement](https://github.com/madsmtm/objc2/blob/8852b424193ca41602281b3d7540d7c8ed51e49a/LICENSE.md), byte-identical across the four revisions recorded by the mapped crates |
| `MIT.txt` | [SPDX's MIT text](https://github.com/spdx/license-list-data/blob/v3.26.0/text/MIT.txt) supplements the objc2 licence statement and the MIT declarations of the original `block` and `malloc_buf` crates. The generator lists the declared authors separately. |
| `uiw-LICENSE.txt` | [UIW monorepo at the npm release revision](https://github.com/uiwjs/react-codemirror/blob/bd413cc5e714c0c7331b242f286d06fa4f1899b4/LICENSE) |
| `OverlayScrollbars-LICENSE.txt` | Identical text at the [OverlayScrollbars](https://github.com/KingSora/OverlayScrollbars/blob/ade6e45d84e434355e075ed58add75c431eb3b3e/LICENSE) and [OverlayScrollbars Solid](https://github.com/KingSora/OverlayScrollbars/blob/cd8ebccfa651b9d69c618c1444026d2667dcd6b4/LICENSE) release revisions |
| `vscode-icons-LICENSE.txt` | [VSCode Icons 12.17.0](https://github.com/vscode-icons/vscode-icons/blob/v12.17.0/LICENSE), the icon set packaged by `@iconify-json/vscode-icons` 1.2.45 |

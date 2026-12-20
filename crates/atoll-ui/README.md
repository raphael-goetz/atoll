# Atoll Studio components

For a fixed preview, mount `UiRoot` once with a `Theme`. It supplies the generated tokens and component CSS. Studio serves `atoll_ui::stylesheet()` and sets class `ui` on the body. With no root `data-theme`, the stylesheet follows the system palette live. Use `ThemePicker` with `ThemePreference` to offer System, Light and Dark. Save only explicit choices and supply a fixed root `data-theme` before first paint for Light or Dark. Both palettes work offline with the token fallback fonts.

## Integration

- Keep the `AppShell` mounted and update `route` on committed navigation. Supply permitted destinations and commands, recent first. Route links use real URLs. Pass `CommandIntent::Review` to a new `ReviewDialog`. Mount dialogs conditionally and remove them on dismissal. The browser handles the modal top layer. The panel restores its invoker on removal. On success the owner can focus the updated record after closing.
- Use stable, document-unique HTML IDs. Supply localized labels, time zones, units and formatted readings. Assign chart slots by series identity and use `None` for missing samples. Queue arriving rows in the owner until `TableIntent::ShowNewRows`.
- Bind `Draft<T>` to one immutable `Scope`. Use increasing request IDs, call `submit` before dispatch, and pass the server outcome to `acknowledge`. Compare the indicated saved revision and call `resolve` only after explicit resolution. Keep drafts and permissions in the owner. Recheck authorization, target and revision on the server.
- Keep input values and errors in the form. Validate on blur and submission, recheck invalid fields on edit, and call `focus_first_invalid` after rendering submission errors on WASM.
- Feed only authorized, redacted records to `LogWindow` and `ConsoleSession`. The console's direct command list is an exact allowlist. The owner handles review, history, clipboard-safe data and separately authorized export. Cancel transport subscriptions when the view changes scope or unmounts. The log viewer batches the local feed and freezes a snapshot while paused.
- Keep a `ToastQueue` in the view or dialog that owns the feedback. Dismiss by ID on `ToastIntent::Dismiss`. Use `ToastKind::Copy` only when the outcome remains visible elsewhere.

## Review

`cargo xtask tokens` projects `design/tokens.json` into `design/tokens.css`. Check drift with `cargo xtask tokens --check`. The xtask tests also verify projection, theme parity, contrast, and the gallery's ID references.

`cargo xtask ui-gallery` writes `target/ui-gallery/index.html`. The preview links switch between independent 1280px-or-wider, 390px and 320px documents in both themes. For narrow captures in a desktop browser use `#phone-dark` or `#mobile-dark` on the index, or the corresponding light links. The frames set the layout width independently of the outer browser window. Open `dark.html` or `light.html` directly for arbitrary viewport widths. The gallery is static native SSR. Dialogs, open menus and toasts are presented in flow with transitions disabled for screenshots. Live event handlers require a mounted Dioxus app.

For standalone mobile checks, open `dark.html#viewport` or `light.html#viewport` and confirm the CSS viewport matches the capture width. At 320px and 390px the heading actions move below the title, tiles stack, and the plot fits inside the card. Check that the document's scroll width equals its client width. The named sample and record regions can scroll independently.

Run `cargo test -p atoll-ui` to check the native HTML snapshots. After an intentional change, regenerate with `ATOLL_UPDATE_SNAPSHOTS=1 cargo test -p atoll-ui --test ssr` and review the HTML diffs. The interface glyphs are original drawings. The island mark follows the master in `design/specimen.html`.

# Text Editor

The SplashOS text editor, written in Rust with GTK 4, libadwaita and
GtkSourceView. It works like GNOME Text Editor; the code is new.

- **Tabs**, recent files, files dropped on the window.
- **Nothing is lost**: unsaved documents and changes are kept as drafts every
  few seconds and come back when the editor is started again. Closing a
  single tab asks.
- **Search and replace** with match case, whole words and regular
  expressions (`Ctrl+F`, `Ctrl+H`).
- **Highlighting** for every language GtkSourceView knows, light and dark.
- **Careful with files**: the encoding (UTF-8, UTF-16, Windows-1252), line
  ends and the last newline stay as they were; files that another program
  changed are not overwritten without asking.

Not there (GNOME Text Editor has them): spell checking, printing, a choice
of encoding and colour schemes.

| File | What |
|------|------|
| `src/text.rs` | bytes to text and back |
| `src/session.rs` | the open tabs and drafts between runs |
| `src/page.rs` | a document and its file |
| `src/search.rs` | the search bar |
| `src/gui.rs` | the window |

Drafts: `~/.local/state/splash-text-editor`.

## Building

```sh
cargo build --release
```

Needs GTK 4.12+ and libadwaita 1.5+ and GtkSourceView 5. On SplashOS that libadwaita is
[SplashAdwaita](https://github.com/MVDW-SplashOS/SplashAdwaita), a drop-in
replacement: the app gets the SplashOS look from it without any code of its
own. To see that look on another distribution, build against SplashShell's
`.devdeps` (see its README).

`packaging/` is the SplashBuilder recipe. `.github/workflows/package.yml`
publishes the source tarball with the vendored crates as
`v<version>`. For `configuration/upstream-sources.yml`:

```yaml
splash_text_editor:
  url: "https://github.com/MVDW-SplashOS/SplashTextEditor/releases/download/v{VERSION}/splash_text_editor-{VERSION}.tar.xz"
  subdir: true
```

## Tests

```sh
cargo test --lib
env -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a cargo test --test gui
```

The GUI test opens the real window; without unsetting `WAYLAND_DISPLAY` it
would open on your own desktop. `SPLASH_SHOTS=<dir>` saves pictures of it.

## License

GPL-3.0-or-later.

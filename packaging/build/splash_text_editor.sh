# splash-text-editor - SplashOS Text Editor. Needs gtk4, splash_adwaita, gtksourceview5.
# Crates are vendored in the release tarball: offline build.
export CARGO_HOME="$PWD/.cargo-home"
cargo build --release --offline

install -v -D -m755 target/release/splash-text-editor /usr/bin/splash-text-editor
install -v -D -m644 data/com.splashos.TextEditor.desktop /usr/share/applications/com.splashos.TextEditor.desktop
install -v -D -m644 data/com.splashos.TextEditor.svg /usr/share/icons/hicolor/scalable/apps/com.splashos.TextEditor.svg

# an older cache would hide the icon
gtk4-update-icon-cache -qtf /usr/share/icons/hicolor

# the file types it opens
update-desktop-database -q /usr/share/applications

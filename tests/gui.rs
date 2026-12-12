//! The window under Xvfb, on files of its own.

use adw::prelude::*;
use gtk::{gio, glib};
use sourceview::prelude::*;
use splash_text_editor::gui::{self, file, Window};
use splash_text_editor::session::Session;
use splash_text_editor::ui;
use std::future::Future;

fn settle(ms: u64) {
    let ctx = glib::MainContext::default();
    let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < end {
        while ctx.iteration(false) {}
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// `SPLASH_SHOTS=<dir>`: keep pictures of the windows.
fn shot(w: &impl IsA<gtk::Widget>, name: &str) {
    if let Some(dir) = std::env::var_os("SPLASH_SHOTS") {
        let path = std::path::Path::new(&dir).join(format!("{name}.png"));
        w.queue_draw();
        assert!((0..40).any(|_| {
            settle(50);
            ui::screenshot(w, &path)
        }));
    }
}

/// Warnings and criticals from GTK fail the test.
fn strict() {
    glib::log_set_writer_func(|level, fields| {
        if matches!(level, glib::LogLevel::Critical | glib::LogLevel::Warning) {
            let msg = fields.iter().find(|f| f.key() == "MESSAGE").and_then(|f| f.value_str()).unwrap_or("").to_string();
            // the test display has no portals and no notification daemon
            if !["portal", "Vulkan", "EGL", "a11y", "accessib", "dconf", "org.freedesktop.Notifications"].iter().any(|s| msg.contains(s)) {
                eprintln!("GTK complained: {msg}");
                std::process::abort();
            }
        }
        glib::LogWriterOutput::Handled
    });
}

/// Run a window action: `win.name`.
fn act(w: &adw::ApplicationWindow, name: &str, arg: Option<&str>) {
    gtk::prelude::WidgetExt::activate_action(w, name, arg.map(|a| a.to_variant()).as_ref()).unwrap_or_else(|_| panic!("no action {name}"));
}

fn wait<T>(f: impl Future<Output = T>) -> T {
    glib::MainContext::default().block_on(f)
}

fn main() {
    strict();
    let home = std::env::temp_dir().join(format!("splash-text-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    // the recent files list and the settings
    std::env::set_var("XDG_DATA_HOME", home.join("data"));
    std::env::set_var("XDG_CONFIG_HOME", home.join("config"));
    std::fs::create_dir_all(home.join("data")).unwrap();
    glib::set_prgname(Some("splash-text-editor"));
    adw::init().expect("a display");
    let app = adw::Application::builder().application_id("com.splashos.TextEditor.Test").flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_startup(gui::startup);
    app.register(gio::Cancellable::NONE).unwrap();
    let state = home.join("state");
    let rust = include_str!("../src/session.rs");
    std::fs::write(home.join("session.rs"), rust).unwrap();
    std::fs::write(home.join("dos.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
    std::fs::write(home.join("program"), b"\x7fELF\0\0\0").unwrap();
    let read = |n: &str| std::fs::read_to_string(home.join(n)).unwrap();

    let w = Window::new(&app, state.clone());
    w.window.present();
    wait(w.ready());
    w.new_tab();
    // a file takes the place of the untouched document; a second is a tab
    wait(w.open(file(&home, "session.rs")));
    wait(w.open(file(&home, "dos.txt")));
    wait(w.open(file(&home, "session.rs")));
    assert_eq!(w.tabs.n_pages(), 2);
    let p = w.current().unwrap();
    assert_eq!(p.buffer.language().unwrap().id(), "rust");
    assert_eq!(p.text() + "\n", rust);
    assert!(!p.is_modified());
    settle(500);
    shot(&w.window, "editor");
    // no text: refused
    wait(w.open(file(&home, "program")));
    wait(w.open(file(&home, "missing")));
    assert_eq!(w.tabs.n_pages(), 2);

    // search and replace
    let total = rust.to_lowercase().matches("draft").count();
    w.search.open(true);
    w.search.entry.set_text("draft");
    settle(500);
    assert_eq!(w.search.status.label(), format!("1 of {total}"));
    w.search.step(true);
    assert_eq!(w.search.status.label(), format!("2 of {total}"));
    w.search.step(false);
    w.search.step(false);
    assert_eq!(w.search.status.label(), format!("{total} of {total}"));
    shot(&w.window, "search");
    w.search.replacement.set_text("sketch");
    w.search.replace_all.emit_clicked();
    settle(200);
    assert_eq!(w.search.status.label(), "No results");
    assert!(p.text().contains("sketch-") && p.is_modified());
    p.buffer.undo();
    assert_eq!(p.text() + "\n", rust);
    assert!(!p.is_modified());
    w.search.close();

    // Windows line ends stay
    wait(w.open(file(&home, "dos.txt")));
    let p = w.current().unwrap();
    assert_eq!(p.text(), "one\ntwo\nthree");
    p.buffer.insert(&mut p.buffer.end_iter(), "\nfour");
    assert!(wait(w.save(&p, false)));
    assert_eq!(read("dos.txt"), "one\r\ntwo\r\nthree\r\nfour\r\n");
    assert!(!p.is_modified());

    // somebody else writes it: saving must ask, reloading shows it
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(home.join("dos.txt"), "theirs\n").unwrap();
    wait(p.check_file());
    assert!(p.warned());
    p.buffer.set_text("mine");
    let (w2, p2) = (w.clone(), p.clone());
    let saving = glib::spawn_future_local(async move { w2.save(&p2, false).await });
    settle(500);
    shot(&w.window, "conflict");
    w.window.visible_dialog().expect("the overwrite question").downcast::<adw::AlertDialog>().unwrap().close();
    assert!(!wait(saving).unwrap());
    assert_eq!(read("dos.txt"), "theirs\n");
    wait(p.reload()).unwrap();
    assert_eq!(p.text(), "theirs");
    assert!(!p.warned() && !p.is_modified());

    // an unsaved document and a changed one come back after a restart
    let new = w.new_tab();
    new.buffer.set_text("# Groceries\nmilk ☕");
    settle(100);
    assert_eq!(w.tabs.selected_page().unwrap().title(), "• Groceries");
    p.buffer.insert(&mut p.buffer.end_iter(), " and mine");
    p.go_to(0, 3);
    w.window.close();
    settle(100);
    assert!(app.windows().is_empty());
    assert_eq!(Session::load(&state).tabs.len(), 3);
    assert_eq!(read("dos.txt"), "theirs\n");
    drop((w, p, new));
    let w = Window::new(&app, state.clone());
    w.window.present();
    wait(w.ready());
    assert_eq!(w.tabs.n_pages(), 3);
    assert_eq!(w.current().unwrap().text(), "# Groceries\nmilk ☕");
    w.tabs.set_selected_page(&w.tabs.nth_page(1));
    let p = w.current().unwrap();
    assert_eq!((p.text().as_str(), p.is_modified(), p.position()), ("theirs and mine", true, (0, 3)));
    assert!(wait(w.save(&p, false)));
    assert_eq!(read("dos.txt"), "theirs and mine\n");

    // closing a changed tab asks
    w.tabs.set_selected_page(&w.tabs.nth_page(2));
    act(&w.window, "win.close-tab", None);
    settle(400);
    shot(&w.window, "close");
    let d = w.window.visible_dialog().expect("the save question").downcast::<adw::AlertDialog>().unwrap();
    d.emit_by_name::<()>("response", &[&"discard"]);
    d.force_close();
    settle(400);
    assert_eq!(w.tabs.n_pages(), 2);

    w.tabs.set_selected_page(&w.tabs.nth_page(0));
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    w.preferences();
    settle(600);
    shot(&w.window, "dark");
    w.window.visible_dialog().unwrap().force_close();
    settle(300);
    w.choose_language();
    settle(400);
    w.window.visible_dialog().unwrap().force_close();
    settle(300);
    w.window.close();
    settle(100);
    // what was discarded left no draft behind
    assert_eq!(std::fs::read_dir(&state).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(home);
    println!("gui: all passed");
}

//! The window: documents in tabs, and everything the menu can do.

use crate::page::{Failure, Page};
use crate::search::SearchBar;
use crate::session::{self, Session};
use crate::ui::{self, Settings};
use crate::APP_ID;
use adw::prelude::*;
use gtk::{gio, glib};
use sourceview::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

pub fn startup(app: &adw::Application) {
    // the list of recent files wants one
    glib::set_application_name("Text Editor");
    sourceview::init();
    ui::style(include_str!("style.css"));
    ui::about!(app, APP_ID, "Text Editor");
    let a = app.clone();
    // through the window, which keeps the session
    ui::action(app, app, "app", "quit", &["<Control>q"], move || a.windows().iter().for_each(|w| w.close()));
}

thread_local! {
    static WINDOW: RefCell<Option<Weak<Window>>> = const { RefCell::new(None) };
}

pub fn activate(app: &adw::Application, files: &[gio::File]) {
    let w = WINDOW.with_borrow(|w| w.as_ref().and_then(Weak::upgrade)).unwrap_or_else(|| {
        let w = Window::new(app, session::default_dir());
        WINDOW.set(Some(Rc::downgrade(&w)));
        w
    });
    w.window.present();
    let files = files.to_vec();
    glib::spawn_future_local(async move {
        w.ready().await;
        for f in files {
            w.open(f).await;
        }
        if w.tabs.n_pages() == 0 {
            w.new_tab();
        }
    });
}

pub struct Window {
    pub window: adw::ApplicationWindow,
    pub tabs: adw::TabView,
    pub search: Rc<SearchBar>,
    pages: RefCell<Vec<Rc<Page>>>,
    app: adw::Application,
    title: adw::WindowTitle,
    toasts: adw::ToastOverlay,
    position: gtk::Label,
    format: gtk::Label,
    language: gtk::Button,
    recent: gio::Menu,
    font: gtk::CssProvider,
    settings: RefCell<Settings>,
    dir: PathBuf,
    /// uris of closed tabs, the last one last
    closed: RefCell<Vec<String>>,
    /// the session on disk is behind
    stale: Cell<bool>,
    restored: Cell<bool>,
    open: Cell<bool>,
}

const FONT: i32 = 11;

impl Window {
    pub fn new(app: &adw::Application, dir: PathBuf) -> Rc<Window> {
        let title = adw::WindowTitle::new("Text Editor", "");
        let header = adw::HeaderBar::builder().title_widget(&title).build();
        let recent = gio::Menu::new();
        let open = adw::SplitButton::builder().label("Open").menu_model(&recent).action_name("win.open").tooltip_text("Open a File").dropdown_tooltip("Recent Files").build();
        header.pack_start(&open);
        let new = ui::icon_button("tab-new-symbolic", "New Document");
        new.set_action_name(Some("win.new"));
        header.pack_start(&new);
        let menu = gio::Menu::new();
        for section in [
            &[("_Save", "win.save"), ("Save _As…", "win.save-as"), ("_Discard Changes", "win.discard")][..],
            &[("_Find…", "win.find"), ("Find and _Replace…", "win.replace"), ("_Go to Line…", "win.go-to-line")],
            &[("Larger Text", "win.zoom-in"), ("Smaller Text", "win.zoom-out"), ("Normal Text Size", "win.zoom-reset")],
            &[("_Preferences", "win.preferences"), ("_About Text Editor", "app.about")],
        ] {
            let m = gio::Menu::new();
            for (label, action) in section {
                m.append(Some(label), Some(action));
            }
            menu.append_section(None, &m);
        }
        header.pack_end(&gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).tooltip_text("Main Menu").primary(true).build());
        let save = ui::icon_button("document-save-symbolic", "Save");
        save.set_action_name(Some("win.save"));
        header.pack_end(&save);

        let tabs = adw::TabView::new();
        let bar = adw::TabBar::builder().view(&tabs).build();
        let search = SearchBar::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&tabs));

        let language = gtk::Button::builder().label("Plain Text").action_name("win.language").tooltip_text("Change the Language").build();
        let format = gtk::Label::builder().css_classes(["dim-label"]).build();
        let position = gtk::Button::builder().action_name("win.go-to-line").tooltip_text("Go to Line").build();
        let position_label = gtk::Label::builder().css_classes(["numeric"]).build();
        position.set_child(Some(&position_label));
        let status = gtk::Box::builder().spacing(6).build();
        status.add_css_class("statusbar");
        status.append(&language);
        status.append(&gtk::Box::builder().hexpand(true).build());
        status.append(&format);
        status.append(&position);
        for b in [&language, &position] {
            b.add_css_class("flat");
        }

        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.add_top_bar(&bar);
        view.add_top_bar(&search.root);
        view.set_content(Some(&toasts));
        view.add_bottom_bar(&status);
        let window = adw::ApplicationWindow::builder().application(app).title("Text Editor").default_width(820).default_height(680).width_request(360).height_request(300).content(&view).build();

        let font = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(&gtk::prelude::WidgetExt::display(&window), &font, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        let w = Rc::new(Window {
            window, tabs, search, title, toasts, position: position_label, format, language, recent, font, dir,
            app: app.clone(),
            pages: RefCell::default(),
            settings: RefCell::new(Settings::open("splash-text-editor")),
            closed: RefCell::default(), stale: Cell::new(false), restored: Cell::new(false), open: Cell::new(true),
        });
        w.actions();
        w.wire();
        w.set_font();
        w.fill_recent();
        let this = w.clone();
        glib::spawn_future_local(async move { this.restore().await });
        w
    }

    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.tabs.connect_selected_page_notify(move |_| {
            if let Some(w) = weak.upgrade() {
                w.selected();
            }
        });
        let weak = Rc::downgrade(self);
        self.tabs.connect_close_page(move |tabs, tab| {
            let Some(w) = weak.upgrade() else { return glib::Propagation::Proceed };
            let (tabs, tab) = (tabs.clone(), tab.clone());
            glib::spawn_future_local(async move {
                let page = w.page_of(&tab);
                let go = match &page {
                    Some(p) if p.is_modified() && !p.is_blank() => w.ask_save(p).await,
                    _ => true,
                };
                tabs.close_page_finish(&tab, go);
                if let Some(p) = page.filter(|_| go) {
                    if let Some(f) = p.file() {
                        w.closed.borrow_mut().push(f.uri().into());
                    }
                    w.pages.borrow_mut().retain(|x| !Rc::ptr_eq(x, &p));
                    w.stale.set(true);
                    // the last one: the window goes with it
                    if w.tabs.n_pages() == 0 {
                        w.window.close();
                    }
                }
            });
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |win| {
            if let Some(w) = weak.upgrade().filter(|_| win.is_active()) {
                w.check_files();
            }
        });
        // nothing is lost: what was not saved is back the next time
        let keep = RefCell::new(Some(self.clone()));
        self.window.connect_close_request(move |_| {
            if let Some(w) = keep.take() {
                w.open.set(false);
                if w.restored.get() {
                    w.keep_session();
                }
                gtk::style_context_remove_provider_for_display(&gtk::prelude::WidgetExt::display(&w.window), &w.font);
            }
            glib::Propagation::Proceed
        });
        // after a crash too
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local(3, move || match weak.upgrade().filter(|w| w.open.get()) {
            Some(w) => {
                if w.restored.get() && (w.stale.get() || w.pages.borrow().iter().any(|p| p.unsaved_draft.get() && p.is_modified())) {
                    w.keep_session();
                }
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        let weak = Rc::downgrade(self);
        let style = adw::StyleManager::default();
        style.connect_dark_notify(move |_| {
            if let Some(w) = weak.upgrade() {
                w.pages.borrow().iter().for_each(|p| w.apply(p));
            }
        });
        let weak = Rc::downgrade(self);
        gtk::RecentManager::default().connect_changed(move |_| {
            if let Some(w) = weak.upgrade() {
                w.fill_recent();
            }
        });
        // files dropped on the window open
        let drop = gtk::DropTarget::new(gtk::gdk::FileList::static_type(), gtk::gdk::DragAction::COPY);
        drop.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |_, v, _, _| {
            let (Some(w), Ok(list)) = (weak.upgrade(), v.get::<gtk::gdk::FileList>()) else { return false };
            glib::spawn_future_local(async move {
                for f in list.files() {
                    w.open(f).await;
                }
            });
            true
        });
        self.window.add_controller(drop);
    }

    fn actions(self: &Rc<Self>) {
        let on = |name: &str, keys: &[&str], f: fn(&Rc<Window>)| {
            let weak = Rc::downgrade(self);
            ui::action(&self.app, &self.window, "win", name, keys, move || {
                if let Some(w) = weak.upgrade() {
                    f(&w);
                }
            });
        };
        on("new", &["<Control>t", "<Control>n"], |w| {
            w.new_tab();
        });
        on("open", &["<Control>o"], |w| w.open_dialog());
        on("save", &["<Control>s"], |w| w.spawn_save(false));
        on("save-as", &["<Control><Shift>s"], |w| w.spawn_save(true));
        on("close-tab", &["<Control>w"], |w| {
            if let Some(t) = w.tabs.selected_page() {
                w.tabs.close_page(&t);
            }
        });
        on("reopen", &["<Control><Shift>t"], |w| {
            if let Some(uri) = w.closed.borrow_mut().pop() {
                let w = w.clone();
                glib::spawn_future_local(async move { w.open(gio::File::for_uri(&uri)).await });
            }
        });
        on("discard", &[], |w| {
            let (w, Some(p)) = (w.clone(), w.current()) else { return };
            glib::spawn_future_local(async move {
                if let Err(e) = p.reload().await {
                    w.say(&e);
                }
            });
        });
        on("find", &["<Control>f"], |w| w.search.open(false));
        on("replace", &["<Control>h"], |w| w.search.open(true));
        on("find-next", &["<Control>g", "F3"], |w| w.search.step(true));
        on("find-previous", &["<Control><Shift>g", "<Shift>F3"], |w| w.search.step(false));
        on("go-to-line", &["<Control>i"], |w| w.go_to_line());
        on("language", &[], |w| w.choose_language());
        on("preferences", &["<Control>comma"], |w| w.preferences());
        on("zoom-in", &["<Control>plus", "<Control>equal", "<Control>KP_Add"], |w| w.zoom(1));
        on("zoom-out", &["<Control>minus", "<Control>KP_Subtract"], |w| w.zoom(-1));
        on("zoom-reset", &["<Control>0", "<Control>KP_0"], |w| w.zoom(0));
        let recent = gio::SimpleAction::new("open-recent", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(self);
        recent.connect_activate(move |_, v| {
            if let (Some(w), Some(uri)) = (weak.upgrade(), v.and_then(|v| v.str()).map(String::from)) {
                glib::spawn_future_local(async move { w.open(gio::File::for_uri(&uri)).await });
            }
        });
        self.window.add_action(&recent);
    }

    pub fn say(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(&glib::markup_escape_text(text)));
    }

    // ---- tabs ----

    pub fn current(&self) -> Option<Rc<Page>> {
        self.tabs.selected_page().and_then(|t| self.page_of(&t))
    }

    fn page_of(&self, tab: &adw::TabPage) -> Option<Rc<Page>> {
        let child = tab.child();
        self.pages.borrow().iter().find(|p| p.root.upcast_ref::<gtk::Widget>() == &child).cloned()
    }

    /// The last session is open (or there was none).
    pub async fn ready(&self) {
        while !self.restored.get() {
            glib::timeout_future(std::time::Duration::from_millis(5)).await;
        }
    }

    async fn restore(self: Rc<Self>) {
        let s = Session::load(&self.dir);
        for t in &s.tabs {
            let draft = t.draft.as_ref().and_then(|d| Session::draft(&self.dir, d));
            if draft.is_none() && t.uri.is_none() {
                continue;
            }
            let p = Page::new(&self.search.settings);
            match p.restore(t, draft).await {
                Ok(()) => {
                    self.append(&p);
                }
                Err(e) => self.say(&e),
            }
        }
        if let Some(p) = self.pages.borrow().get(s.selected) {
            self.tabs.set_selected_page(&self.tabs.page(&p.root));
        }
        self.restored.set(true);
    }

    fn append(self: &Rc<Self>, p: &Rc<Page>) -> adw::TabPage {
        self.pages.borrow_mut().push(p.clone());
        self.apply(p);
        let tab = self.tabs.append(&p.root);
        let (weak, page) = (Rc::downgrade(self), Rc::downgrade(p));
        p.connect_changed(move || {
            if let (Some(w), Some(p)) = (weak.upgrade(), page.upgrade()) {
                w.stale.set(true);
                w.titles(&p);
            }
        });
        let (weak, page) = (Rc::downgrade(self), Rc::downgrade(p));
        p.buffer.connect_cursor_position_notify(move |_| {
            if let (Some(w), Some(p)) = (weak.upgrade(), page.upgrade()) {
                if w.current().is_some_and(|c| Rc::ptr_eq(&c, &p)) {
                    w.show_position(&p);
                }
            }
        });
        self.titles(p);
        tab
    }

    pub fn new_tab(self: &Rc<Self>) -> Rc<Page> {
        let p = Page::new(&self.search.settings);
        let tab = self.append(&p);
        self.tabs.set_selected_page(&tab);
        p.view.grab_focus();
        p
    }

    pub async fn open(self: &Rc<Self>, file: gio::File) {
        // already open: go there
        if let Some(p) = self.pages.borrow().iter().find(|p| p.file().is_some_and(|f| f.equal(&file))) {
            self.tabs.set_selected_page(&self.tabs.page(&p.root));
            return;
        }
        let blank = self.current().filter(|p| p.is_blank());
        let p = blank.clone().unwrap_or_else(|| Page::new(&self.search.settings));
        if let Err(e) = p.load(&file).await {
            self.say(&e);
            return;
        }
        gtk::RecentManager::default().add_item(&file.uri());
        if blank.is_none() {
            let tab = self.append(&p);
            self.tabs.set_selected_page(&tab);
        }
        self.selected();
        p.view.grab_focus();
    }

    /// Another document is in view, or the one in view became another.
    fn selected(&self) {
        let p = self.current();
        self.search.set_page(p.clone());
        if let Some(p) = p {
            self.titles(&p);
            self.show_position(&p);
        }
        self.stale.set(true);
    }

    fn titles(&self, p: &Rc<Page>) {
        if !self.pages.borrow().iter().any(|x| Rc::ptr_eq(x, p)) {
            return;
        }
        let title = format!("{}{}", if p.is_modified() { "• " } else { "" }, p.title());
        let tab = self.tabs.page(&p.root);
        tab.set_title(&title);
        tab.set_tooltip(&glib::markup_escape_text(&p.file().map(|f| f.parse_name().into()).unwrap_or_else(|| p.title())));
        if !self.current().is_some_and(|c| Rc::ptr_eq(&c, p)) {
            return;
        }
        self.title.set_title(&title);
        self.title.set_subtitle(&if p.file().is_some() { p.folder() } else { "Not saved yet".into() });
        self.window.set_title(Some(&format!("{} - Text Editor", p.title())));
        self.window.action_set_enabled("win.save", p.is_modified() || p.file().is_none());
        self.window.action_set_enabled("win.discard", p.is_modified() && p.file().is_some());
        self.format.set_label(&p.format_label());
        self.language.set_label(&p.buffer.language().map_or("Plain Text".into(), |l| l.name()));
    }

    fn show_position(&self, p: &Page) {
        let (line, column) = p.position();
        self.position.set_label(&format!("Ln {}, Col {}", line + 1, column + 1));
    }

    fn check_files(&self) {
        for p in self.pages.borrow().iter().cloned() {
            glib::spawn_future_local(async move { p.check_file().await });
        }
    }

    pub fn keep_session(&self) {
        let pages: Vec<Rc<Page>> = (0..self.tabs.n_pages()).filter_map(|i| self.page_of(&self.tabs.nth_page(i))).filter(|p| !p.is_blank()).collect();
        let current = self.current();
        let session = Session { tabs: pages.iter().map(|p| p.to_tab()).collect(), selected: pages.iter().position(|p| current.as_ref().is_some_and(|c| Rc::ptr_eq(c, p))).unwrap_or(0) };
        let drafts: Vec<(String, String)> = pages.iter().filter(|p| p.is_modified() && p.unsaved_draft.get()).map(|p| (p.draft.clone(), p.text())).collect();
        match session.save(&self.dir, &drafts) {
            Ok(()) => {
                self.stale.set(false);
                pages.iter().for_each(|p| p.unsaved_draft.set(false));
            }
            Err(e) => glib::g_warning!("splash-text-editor", "cannot keep the session: {e}"),
        }
    }

    // ---- files ----

    fn fill_recent(&self) {
        self.recent.remove_all();
        let mut items = gtk::RecentManager::default().items();
        items.retain(|i| i.applications().iter().any(|a| a.contains("text-editor") || Some(a.as_str()) == glib::application_name().as_deref()) && i.exists());
        items.sort_by_key(|i| std::cmp::Reverse(i.modified().to_unix()));
        for i in items.iter().take(12) {
            let item = gio::MenuItem::new(Some(&i.display_name().replace('_', "__")), None);
            item.set_action_and_target_value(Some("win.open-recent"), Some(&i.uri().as_str().to_variant()));
            self.recent.append_item(&item);
        }
        if items.is_empty() {
            self.recent.append(Some("No Recent Files"), Some("win.none"));
        }
    }

    fn open_dialog(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title("Open").build();
        if let Some(d) = self.current().and_then(|p| p.file()).and_then(|f| f.parent()) {
            dialog.set_initial_folder(Some(&d));
        }
        let w = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(list) = dialog.open_multiple_future(Some(&w.window)).await {
                for f in list.iter::<gio::File>().flatten() {
                    w.open(f).await;
                }
            }
        });
    }

    fn spawn_save(self: &Rc<Self>, other: bool) {
        let (w, Some(p)) = (self.clone(), self.current()) else { return };
        glib::spawn_future_local(async move { w.save(&p, other).await });
    }

    /// True when the document is in its file.
    pub async fn save(self: &Rc<Self>, p: &Rc<Page>, other: bool) -> bool {
        let to = if other || p.file().is_none() {
            let dialog = gtk::FileDialog::builder().title("Save As").build();
            match p.file() {
                Some(f) => dialog.set_initial_file(Some(&f)),
                None => dialog.set_initial_name(Some(&format!("{}.txt", p.title().replace('/', "-")))),
            }
            // cancelled
            let Ok(f) = dialog.save_future(Some(&self.window)).await else { return false };
            Some(f)
        } else {
            None
        };
        let mut force = false;
        loop {
            match p.save(to.clone(), force).await {
                Ok(note) => {
                    if let Some(n) = note {
                        self.say(n);
                    }
                    if let Some(f) = p.file() {
                        gtk::RecentManager::default().add_item(&f.uri());
                    }
                    return true;
                }
                Err(Failure::Conflict) => {
                    let d = adw::AlertDialog::new(Some("Overwrite the Newer File?"), Some(&format!("Another program changed “{}” since you opened it. Saving replaces that version with yours.", p.title())));
                    d.add_responses(&[("cancel", "_Cancel"), ("save", "_Overwrite")]);
                    d.set_response_appearance("save", adw::ResponseAppearance::Destructive);
                    d.set_close_response("cancel");
                    if d.choose_future(&self.window).await != "save" {
                        return false;
                    }
                    force = true;
                }
                Err(Failure::Other(e)) => {
                    let d = adw::AlertDialog::new(Some("The Document Was Not Saved"), Some(&e));
                    d.add_response("ok", "_OK");
                    d.choose_future(&self.window).await;
                    return false;
                }
            }
        }
    }

    /// Before closing a tab with changes; false keeps it open.
    async fn ask_save(self: &Rc<Self>, p: &Rc<Page>) -> bool {
        let d = adw::AlertDialog::new(Some("Save Changes?"), Some(&format!("“{}” has changes that are not saved. They are lost if you discard them.", p.title())));
        d.add_responses(&[("cancel", "_Cancel"), ("discard", "_Discard"), ("save", "_Save")]);
        d.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        d.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("save"));
        d.set_close_response("cancel");
        match d.choose_future(&self.window).await.as_str() {
            "discard" => true,
            "save" => self.save(p, false).await,
            _ => false,
        }
    }

    // ---- appearance ----

    fn apply(&self, p: &Page) {
        let s = self.settings.borrow();
        let v = &p.view;
        v.set_show_line_numbers(s.bool("line-numbers", true));
        v.set_highlight_current_line(s.bool("highlight-line", true));
        v.set_wrap_mode(if s.bool("wrap", true) { gtk::WrapMode::WordChar } else { gtk::WrapMode::None });
        v.set_auto_indent(s.bool("auto-indent", true));
        v.set_insert_spaces_instead_of_tabs(s.bool("spaces", false));
        v.set_tab_width(s.int("tab-width", 4).clamp(1, 32) as u32);
        let scheme = if adw::StyleManager::default().is_dark() { "Adwaita-dark" } else { "Adwaita" };
        p.buffer.set_style_scheme(sourceview::StyleSchemeManager::default().scheme(scheme).as_ref());
    }

    fn set_font(&self) {
        let size = self.settings.borrow().int("font-size", FONT).clamp(6, 48);
        self.font.load_from_string(&format!("textview.editor {{ font-size: {size}pt; }}"));
    }

    fn zoom(&self, by: i32) {
        let size = self.settings.borrow().int("font-size", FONT);
        self.settings.borrow_mut().set_int("font-size", if by == 0 { FONT } else { (size + by).clamp(6, 48) });
        self.set_font();
    }

    pub fn preferences(self: &Rc<Self>) {
        let page = adw::PreferencesPage::new();
        let switch = |group: &adw::PreferencesGroup, title: &str, subtitle: &str, key: &'static str, default: bool| {
            let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).active(self.settings.borrow().bool(key, default)).build();
            let weak = Rc::downgrade(self);
            row.connect_active_notify(move |r| {
                if let Some(w) = weak.upgrade() {
                    w.settings.borrow_mut().set_bool(key, r.is_active());
                    w.pages.borrow().iter().for_each(|p| w.apply(p));
                }
            });
            group.add(&row);
        };
        let spin = |group: &adw::PreferencesGroup, title: &str, key: &'static str, default: i32, min: f64, max: f64| {
            let row = adw::SpinRow::with_range(min, max, 1.0);
            row.set_title(title);
            row.set_value(self.settings.borrow().int(key, default) as f64);
            let weak = Rc::downgrade(self);
            row.connect_value_notify(move |r| {
                if let Some(w) = weak.upgrade() {
                    w.settings.borrow_mut().set_int(key, r.value() as i32);
                    w.set_font();
                    w.pages.borrow().iter().for_each(|p| w.apply(p));
                }
            });
            group.add(&row);
        };
        let look = adw::PreferencesGroup::builder().title("Appearance").build();
        spin(&look, "Text Size", "font-size", FONT, 6.0, 48.0);
        switch(&look, "Line Numbers", "", "line-numbers", true);
        switch(&look, "Highlight Current Line", "", "highlight-line", true);
        switch(&look, "Wrap Long Lines", "", "wrap", true);
        let typing = adw::PreferencesGroup::builder().title("Typing").build();
        switch(&typing, "Automatic Indentation", "A new line starts below the one before it", "auto-indent", true);
        switch(&typing, "Spaces for Tabs", "The Tab key types spaces", "spaces", false);
        spin(&typing, "Tab Width", "tab-width", 4, 1.0, 16.0);
        page.add(&look);
        page.add(&typing);
        let d = adw::PreferencesDialog::new();
        d.add(&page);
        d.present(Some(&self.window));
    }

    fn go_to_line(self: &Rc<Self>) {
        let Some(p) = self.current() else { return };
        let entry = adw::EntryRow::builder().title("Line, or line:column").activates_default(true).build();
        let group = adw::PreferencesGroup::new();
        group.add(&entry);
        let d = adw::AlertDialog::new(Some("Go to Line"), None);
        d.set_extra_child(Some(&group));
        d.add_responses(&[("cancel", "_Cancel"), ("go", "_Go")]);
        d.set_response_appearance("go", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("go"));
        d.set_close_response("cancel");
        let e = entry.clone();
        d.connect_response(Some("go"), move |_, _| {
            if let Some((line, column)) = parse_position(&e.text()) {
                p.go_to(line, column);
                p.view.grab_focus();
            }
        });
        d.present(Some(&self.window));
        entry.grab_focus();
    }

    pub fn choose_language(self: &Rc<Self>) {
        let Some(p) = self.current() else { return };
        let manager = sourceview::LanguageManager::default();
        let mut all: Vec<(String, Option<sourceview::Language>)> = manager.language_ids().iter().filter_map(|id| manager.language(id)).filter(|l| !l.is_hidden()).map(|l| (l.name().to_string(), Some(l))).collect();
        all.sort_by_key(|(n, _)| n.to_lowercase());
        all.insert(0, ("Plain Text".into(), None));
        let entry = gtk::SearchEntry::builder().placeholder_text("Search for a language").hexpand(true).build();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).valign(gtk::Align::Start).build();
        list.add_css_class("boxed-list");
        let now = p.buffer.language().map(|l| l.id());
        for (name, l) in &all {
            let row = adw::ActionRow::builder().title(glib::markup_escape_text(name)).activatable(true).build();
            if l.as_ref().map(|l| l.id()) == now {
                row.add_suffix(&gtk::Image::from_icon_name("object-select-symbolic"));
            }
            list.append(&row);
        }
        let names: Vec<String> = all.iter().map(|(n, _)| n.to_lowercase()).collect();
        let e = entry.clone();
        list.set_filter_func(move |row| names.get(row.index() as usize).is_some_and(|n| n.contains(&e.text().to_lowercase())));
        let l = list.clone();
        entry.connect_search_changed(move |_| l.invalidate_filter());
        let header = adw::HeaderBar::builder().title_widget(&entry).build();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        let clamp = adw::Clamp::builder().child(&list).margin_top(12).margin_bottom(12).margin_start(12).margin_end(12).build();
        view.set_content(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&clamp).build()));
        let d = adw::Dialog::builder().title("Language").content_width(380).content_height(480).child(&view).build();
        let (weak, dialog) = (Rc::downgrade(self), d.clone());
        list.connect_row_activated(move |_, row| {
            p.buffer.set_language(all[row.index() as usize].1.as_ref());
            if let Some(w) = weak.upgrade() {
                w.titles(&p);
                w.stale.set(true);
            }
            dialog.close();
        });
        let l = list.clone();
        entry.connect_activate(move |_| {
            if let Some(row) = (0..).map_while(|i| l.row_at_index(i)).find(|r| r.is_child_visible()) {
                row.emit_by_name::<()>("activate", &[]);
            }
        });
        d.present(Some(&self.window));
        entry.grab_focus();
    }
}

/// "12" or "12:5", as people count: from one.
pub fn parse_position(text: &str) -> Option<(i32, i32)> {
    let (line, column) = text.trim().split_once(':').unwrap_or((text.trim(), "1"));
    Some((line.trim().parse::<i32>().ok()?.max(1) - 1, column.trim().parse::<i32>().unwrap_or(1).max(1) - 1))
}

/// For the tests: a file in `dir`.
pub fn file(dir: &Path, name: &str) -> gio::File {
    gio::File::for_path(dir.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions() {
        assert_eq!(parse_position(" 12 "), Some((11, 0)));
        assert_eq!(parse_position("12:5"), Some((11, 4)));
        assert_eq!(parse_position("0"), Some((0, 0)));
        assert_eq!(parse_position("x"), None);
    }
}

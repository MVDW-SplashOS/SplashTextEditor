//! One document: its text, its file, and keeping the two together.

use crate::session::Tab;
use crate::text::{self, Charset, Format};
use adw::prelude::*;
use gtk::{gio, glib};
use sourceview::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// More makes the text widget too slow to be of use.
const MAX_BYTES: i64 = 100 << 20;
/// Highlighting a minified megabyte takes all day.
const MAX_HIGHLIGHT: usize = 4 << 20;

pub struct Page {
    pub root: gtk::Box,
    pub view: sourceview::View,
    pub buffer: sourceview::Buffer,
    pub search: sourceview::SearchContext,
    banner: adw::Banner,
    file: RefCell<Option<gio::File>>,
    /// the version of the file the text came from
    etag: RefCell<Option<String>>,
    format: Cell<Format>,
    pub draft: String,
    /// the draft on disk is behind the text
    pub unsaved_draft: Cell<bool>,
    /// counts the changes: was there one during a save?
    changes: Cell<u64>,
    /// a save in progress
    busy: Cell<bool>,
    /// called when the title, the language or the state changes
    changed: RefCell<Box<dyn Fn()>>,
}

pub enum Failure {
    /// the file is newer than the text
    Conflict,
    Other(String),
}

impl Page {
    pub fn new(settings: &sourceview::SearchSettings) -> Rc<Page> {
        let buffer = sourceview::Buffer::new(None);
        let view = sourceview::View::builder()
            .buffer(&buffer)
            .monospace(true)
            .left_margin(8)
            .right_margin(8)
            .top_margin(8)
            .bottom_margin(64)
            .smart_backspace(true)
            .smart_home_end(sourceview::SmartHomeEndType::Before)
            .build();
        view.add_css_class("editor");
        let scroll = gtk::ScrolledWindow::builder().child(&view).vexpand(true).hexpand(true).build();
        let banner = adw::Banner::new("");
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&banner);
        root.append(&scroll);
        let search = sourceview::SearchContext::new(&buffer, Some(settings));
        search.set_highlight(false);
        let page = Rc::new(Page {
            root, view, buffer, search, banner,
            file: RefCell::default(), etag: RefCell::default(), format: Cell::default(),
            draft: format!("draft-{}", glib::uuid_string_random()),
            unsaved_draft: Cell::new(false), changes: Cell::new(0), busy: Cell::new(false),
            changed: RefCell::new(Box::new(|| ())),
        });
        let weak = Rc::downgrade(&page);
        page.buffer.connect_changed(move |_| {
            if let Some(p) = weak.upgrade() {
                p.changes.set(p.changes.get() + 1);
                p.unsaved_draft.set(true);
                // an untitled document is named after its first line
                if p.file.borrow().is_none() {
                    p.notify();
                }
            }
        });
        let weak = Rc::downgrade(&page);
        page.buffer.connect_modified_changed(move |_| {
            if let Some(p) = weak.upgrade() {
                p.notify();
            }
        });
        let weak = Rc::downgrade(&page);
        page.banner.connect_button_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                glib::spawn_future_local(async move {
                    let _ = p.reload().await;
                });
            }
        });
        page
    }

    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        *self.changed.borrow_mut() = Box::new(f);
    }

    fn notify(&self) {
        let f = self.changed.borrow();
        f();
    }

    pub fn file(&self) -> Option<gio::File> {
        self.file.borrow().clone()
    }

    pub fn text(&self) -> String {
        let (a, b) = self.buffer.bounds();
        self.buffer.text(&a, &b, true).into()
    }

    pub fn title(&self) -> String {
        match self.file().and_then(|f| f.basename()) {
            Some(n) => n.to_string_lossy().into_owned(),
            None => {
                let (a, mut b) = (self.buffer.start_iter(), self.buffer.start_iter());
                b.forward_chars(400);
                text::title(&self.buffer.text(&a, &b, true))
            }
        }
    }

    /// The folder, with ~ for the home folder.
    pub fn folder(&self) -> String {
        let Some(dir) = self.file().and_then(|f| f.parent()) else { return String::new() };
        let Some(path) = dir.path() else { return dir.uri().into() };
        match path.strip_prefix(glib::home_dir()) {
            Ok(p) if p.as_os_str().is_empty() => "~".into(),
            Ok(p) => format!("~/{}", p.display()),
            Err(_) => path.display().to_string(),
        }
    }

    pub fn is_modified(&self) -> bool {
        self.buffer.is_modified()
    }

    /// New, untouched: opening a file may take its place.
    pub fn is_blank(&self) -> bool {
        self.file.borrow().is_none() && self.buffer.char_count() == 0
    }

    pub fn format_label(&self) -> String {
        let f = self.format.get();
        let c = match f.charset {
            Charset::Utf8 => "UTF-8",
            Charset::Utf8Bom => "UTF-8 (BOM)",
            Charset::Utf16Le | Charset::Utf16Be => "UTF-16",
            Charset::Windows1252 => "Windows-1252",
        };
        format!("{c}{}", if f.crlf { ", CRLF" } else { "" })
    }

    async fn read(file: &gio::File) -> Result<(String, Format, Option<String>), String> {
        let name = || file.basename().map(|n| n.display().to_string()).unwrap_or_default();
        let say = |e: glib::Error| match e.kind::<gio::IOErrorEnum>() {
            Some(gio::IOErrorEnum::NotFound) => format!("“{}” does not exist", name()),
            Some(gio::IOErrorEnum::PermissionDenied) => format!("You may not read “{}”", name()),
            Some(gio::IOErrorEnum::IsDirectory) => format!("“{}” is a folder", name()),
            _ => format!("“{}” could not be opened: {}", name(), e.message()),
        };
        let info = file.query_info_future("standard::size,standard::type", gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await.map_err(say)?;
        match info.file_type() {
            gio::FileType::Directory => return Err(format!("“{}” is a folder", name())),
            // a pipe or device could wait or go on forever
            gio::FileType::Special => return Err(format!("“{}” is not a regular file", name())),
            _ => {}
        }
        if info.size() > MAX_BYTES {
            return Err(format!("“{}” is too large to edit ({})", name(), glib::format_size(info.size() as u64)));
        }
        let (bytes, etag) = file.load_contents_future().await.map_err(say)?;
        let (text, format) = text::decode(&bytes).map_err(|_| format!("“{}” is not a text file", name()))?;
        Ok((text, format, etag.map(Into::into)))
    }

    /// Show `file`; the text it had is gone.
    pub async fn load(self: &Rc<Self>, file: &gio::File) -> Result<(), String> {
        let (text, format, etag) = Page::read(file).await?;
        self.file.replace(Some(file.clone()));
        self.etag.replace(etag);
        self.format.set(format);
        self.replace_text(&text, false);
        self.guess_language();
        self.notify();
        Ok(())
    }

    fn replace_text(&self, text: &str, undoable: bool) {
        if undoable {
            self.buffer.begin_user_action();
            let (mut a, mut b) = self.buffer.bounds();
            self.buffer.delete(&mut a, &mut b);
            self.buffer.insert(&mut a, text);
            self.buffer.end_user_action();
        } else {
            self.buffer.begin_irreversible_action();
            self.buffer.set_text(text);
            self.buffer.end_irreversible_action();
        }
        self.buffer.set_highlight_syntax(text.len() < MAX_HIGHLIGHT);
        self.buffer.set_modified(false);
        self.unsaved_draft.set(false);
        self.buffer.place_cursor(&self.buffer.start_iter());
        self.banner.set_revealed(false);
    }

    /// What the file has now; undo brings the text back.
    pub async fn reload(self: &Rc<Self>) -> Result<(), String> {
        let Some(file) = self.file() else { return Ok(()) };
        let at = self.position();
        let (text, format, etag) = Page::read(&file).await?;
        self.etag.replace(etag);
        self.format.set(format);
        self.replace_text(&text, true);
        self.go_to(at.0, at.1);
        self.notify();
        Ok(())
    }

    pub fn guess_language(&self) {
        let Some(name) = self.file().and_then(|f| f.basename()) else { return };
        let (a, mut b) = (self.buffer.start_iter(), self.buffer.start_iter());
        b.forward_chars(1024);
        let start = self.buffer.text(&a, &b, true);
        let (kind, unsure) = gio::content_type_guess(Some(&name), start.as_bytes());
        let l = sourceview::LanguageManager::default().guess_language(Some(&name), (!unsure).then_some(kind.as_str()));
        self.buffer.set_language(l.as_ref());
    }

    /// Write to `to`, or the document's own file. `force` writes over a
    /// version that has not been seen. Returns something to tell the user.
    pub async fn save(self: &Rc<Self>, to: Option<gio::File>, force: bool) -> Result<Option<&'static str>, Failure> {
        let own = self.file();
        let same = to.is_none() || own.as_ref().zip(to.as_ref()).is_some_and(|(a, b)| a.equal(b));
        let Some(file) = to.or(own) else { return Err(Failure::Other("The document has no file".into())) };
        if self.busy.replace(true) {
            return Err(Failure::Other("The document is being saved".into()));
        }
        let mut note = None;
        let mut format = self.format.get();
        let text = self.text();
        let bytes = text::encode(&text, format).unwrap_or_else(|| {
            note = Some("Saved as UTF-8: the old encoding lacks some of the characters");
            format.charset = Charset::Utf8;
            text::encode(&text, format).expect("UTF-8 has everything")
        });
        let seen = self.changes.get();
        let etag = self.etag.borrow().clone().filter(|_| same && !force);
        let r = file.replace_contents_future(bytes, etag.as_deref(), false, gio::FileCreateFlags::NONE).await;
        self.busy.set(false);
        match r {
            Ok((_, etag)) => {
                self.etag.replace(Some(etag.into()));
                self.format.set(format);
                self.file.replace(Some(file));
                self.banner.set_revealed(false);
                // typed on in the meantime: still modified
                if self.changes.get() == seen {
                    self.buffer.set_modified(false);
                }
                if !same && self.buffer.language().is_none() {
                    self.guess_language();
                }
                self.notify();
                Ok(note)
            }
            Err((_, e)) if e.matches(gio::IOErrorEnum::WrongEtag) => Err(Failure::Conflict),
            Err((_, e)) if e.matches(gio::IOErrorEnum::PermissionDenied) => Err(Failure::Other("You may not write there. Save it somewhere else with “Save As…”.".into())),
            Err((_, e)) => Err(Failure::Other(e.message().to_string())),
        }
    }

    /// Did something else change the file? Says so above the text.
    pub async fn check_file(self: &Rc<Self>) {
        let (Some(file), false) = (self.file(), self.busy.get()) else { return };
        let now = file.query_info_future("etag::value", gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await;
        if self.busy.get() {
            return;
        }
        let known = self.etag.borrow().clone();
        match now {
            Ok(i) if i.etag().map(String::from) != known && known.is_some() => {
                self.banner.set_title("Another program changed this file");
                self.banner.set_button_label(Some(if self.is_modified() { "_Discard Yours and Reload" } else { "_Reload" }));
                self.banner.set_revealed(true);
            }
            Err(e) if e.matches(gio::IOErrorEnum::NotFound) => {
                self.banner.set_title("This file was moved or deleted. Saving creates it again.");
                self.banner.set_button_label(None);
                self.banner.set_revealed(true);
                // closing the tab should ask
                self.buffer.set_modified(true);
                self.etag.replace(None);
            }
            _ => {}
        }
    }

    pub fn warned(&self) -> bool {
        self.banner.is_revealed()
    }

    /// Line and column of the cursor, from zero.
    pub fn position(&self) -> (i32, i32) {
        let i = self.buffer.iter_at_mark(&self.buffer.get_insert());
        (i.line(), i.line_offset())
    }

    pub fn go_to(&self, line: i32, column: i32) {
        let mut i = self.buffer.iter_at_line(line).unwrap_or(self.buffer.end_iter());
        let mut end = i;
        if !end.ends_line() {
            end.forward_to_line_end();
        }
        i.forward_chars(column.clamp(0, end.line_offset()));
        self.buffer.place_cursor(&i);
        // once the view has its size
        let view = self.view.clone();
        glib::idle_add_local_once(move || view.scroll_to_mark(&view.buffer().get_insert(), 0.15, false, 0.0, 0.5));
    }

    pub fn to_tab(&self) -> Tab {
        let (line, column) = self.position();
        Tab {
            uri: self.file().map(|f| f.uri().into()),
            draft: self.is_modified().then(|| self.draft.clone()),
            etag: self.etag.borrow().clone(),
            format: Some(self.format.get()),
            language: self.buffer.language().map(|l| l.id().into()),
            line,
            column,
        }
    }

    /// A tab of the last session; `draft` is its unsaved text.
    pub async fn restore(self: &Rc<Self>, tab: &Tab, draft: Option<String>) -> Result<(), String> {
        let file = tab.uri.as_ref().map(|u| gio::File::for_uri(u));
        match (draft, file) {
            (Some(text), file) => {
                self.replace_text(&text, false);
                self.file.replace(file);
                self.etag.replace(tab.etag.clone());
                self.format.set(tab.format.unwrap_or_default());
                self.buffer.set_modified(true);
                // under its new name
                self.unsaved_draft.set(true);
                self.guess_language();
                self.check_file().await;
            }
            (None, Some(file)) => self.load(&file).await?,
            (None, None) => {}
        }
        if let Some(l) = tab.language.as_ref().and_then(|l| sourceview::LanguageManager::default().language(l)) {
            self.buffer.set_language(Some(&l));
        }
        self.go_to(tab.line, tab.column);
        self.notify();
        Ok(())
    }
}

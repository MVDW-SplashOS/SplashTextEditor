//! The search and replace bar.

use crate::page::Page;
use crate::ui;
use adw::prelude::*;
use gtk::{gdk, glib};
use sourceview::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct SearchBar {
    pub root: gtk::Revealer,
    pub settings: sourceview::SearchSettings,
    pub entry: gtk::SearchEntry,
    pub replacement: gtk::Entry,
    pub replace_all: gtk::Button,
    pub status: gtk::Label,
    replace_row: gtk::Box,
    page: RefCell<Option<Rc<Page>>>,
    watch: RefCell<Option<(sourceview::SearchContext, glib::SignalHandlerId)>>,
    /// where the search started: typing more letters starts there again
    from: Cell<i32>,
}

impl SearchBar {
    pub fn new() -> Rc<SearchBar> {
        let settings = sourceview::SearchSettings::builder().wrap_around(true).build();
        let entry = gtk::SearchEntry::builder().placeholder_text("Find").hexpand(true).search_delay(60).build();
        let status = gtk::Label::builder().width_chars(9).css_classes(["dim-label", "caption", "numeric"]).build();
        let (up, down) = (ui::icon_button("go-up-symbolic", "Previous Match"), ui::icon_button("go-down-symbolic", "Next Match"));
        let toggles = gtk::Box::builder().build();
        toggles.add_css_class("linked");
        for (label, tip, property) in [("Aa", "Match Case", "case-sensitive"), ("ab|", "Whole Words", "at-word-boundaries"), (".*", "Regular Expression", "regex-enabled")] {
            let t = gtk::ToggleButton::builder().label(label).tooltip_text(tip).build();
            t.bind_property("active", &settings, property).sync_create().build();
            toggles.append(&t);
        }
        let close = ui::icon_button("window-close-symbolic", "Close");
        close.add_css_class("flat");
        close.add_css_class("circular");
        let first = gtk::Box::builder().spacing(6).build();
        for w in [entry.upcast_ref::<gtk::Widget>(), status.upcast_ref(), up.upcast_ref(), down.upcast_ref(), toggles.upcast_ref(), close.upcast_ref()] {
            first.append(w);
        }
        let replacement = gtk::Entry::builder().placeholder_text("Replace with").hexpand(true).build();
        let replace = gtk::Button::with_label("Replace");
        let replace_all = gtk::Button::with_label("Replace All");
        let replace_row = gtk::Box::builder().spacing(6).visible(false).build();
        for w in [replacement.upcast_ref::<gtk::Widget>(), replace.upcast_ref(), replace_all.upcast_ref()] {
            replace_row.append(w);
        }
        let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).margin_top(6).margin_bottom(6).margin_start(8).margin_end(8).build();
        column.append(&first);
        column.append(&replace_row);
        let root = gtk::Revealer::builder().child(&adw::Clamp::builder().maximum_size(760).child(&column).build()).build();
        let bar = Rc::new(SearchBar { root, settings, entry, replacement, replace_all, status, replace_row, page: RefCell::default(), watch: RefCell::default(), from: Cell::new(0) });

        let on = |f: fn(&Rc<SearchBar>)| {
            let weak = Rc::downgrade(&bar);
            move || {
                if let Some(b) = weak.upgrade() {
                    f(&b);
                }
            }
        };
        let f = on(|b| b.typed());
        bar.entry.connect_search_changed(move |_| f());
        let f = on(|b| b.step(true));
        bar.entry.connect_activate(move |_| f());
        let f = on(|b| b.step(true));
        bar.entry.connect_next_match(move |_| f());
        let f = on(|b| b.step(false));
        bar.entry.connect_previous_match(move |_| f());
        let f = on(|b| b.close());
        bar.entry.connect_stop_search(move |_| f());
        let f = on(|b| b.close());
        close.connect_clicked(move |_| f());
        let f = on(|b| b.step(false));
        up.connect_clicked(move |_| f());
        let f = on(|b| b.step(true));
        down.connect_clicked(move |_| f());
        let f = on(|b| b.replace());
        replace.connect_clicked(move |_| f());
        let f = on(|b| b.replace());
        bar.replacement.connect_activate(move |_| f());
        let f = on(|b| b.replace_everything());
        bar.replace_all.connect_clicked(move |_| f());
        let keys = gtk::EventControllerKey::new();
        let f = on(|b| b.close());
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                f();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        bar.replacement.add_controller(keys);
        bar
    }

    /// Search in this document from now on.
    pub fn set_page(self: &Rc<Self>, page: Option<Rc<Page>>) {
        if let Some((context, id)) = self.watch.take() {
            context.disconnect(id);
            context.set_highlight(false);
        }
        if let Some(p) = &page {
            p.search.set_highlight(self.root.reveals_child());
            let weak = Rc::downgrade(self);
            let id = p.search.connect_occurrences_count_notify(move |_| {
                if let Some(b) = weak.upgrade() {
                    b.count();
                }
            });
            self.watch.replace(Some((p.search.clone(), id)));
        }
        self.page.replace(page);
        self.count();
    }

    fn page(&self) -> Option<Rc<Page>> {
        self.page.borrow().clone()
    }

    pub fn is_open(&self) -> bool {
        self.root.reveals_child()
    }

    pub fn open(&self, replace: bool) {
        let Some(p) = self.page() else { return };
        self.replace_row.set_visible(replace);
        // the selected word is what to look for
        if let Some((a, b)) = p.buffer.selection_bounds().filter(|(a, b)| a.line() == b.line()) {
            self.from.set(a.offset());
            self.entry.set_text(&p.buffer.text(&a, &b, false));
        } else {
            self.from.set(p.buffer.cursor_position());
        }
        self.root.set_reveal_child(true);
        p.search.set_highlight(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
        self.typed();
    }

    pub fn close(&self) {
        self.root.set_reveal_child(false);
        if let Some(p) = self.page() {
            p.search.set_highlight(false);
            p.view.grab_focus();
        }
    }

    fn typed(&self) {
        let text = self.entry.text();
        let regex = self.settings.is_regex_enabled();
        // \n and \t are understood in plain text too
        let text = if regex { text.to_string() } else { sourceview::utils_unescape_search_text(&text).to_string() };
        self.settings.set_search_text((!text.is_empty()).then_some(text.as_str()));
        if let Some(p) = self.page().filter(|_| !text.is_empty() && self.is_open()) {
            let i = p.buffer.iter_at_offset(self.from.get());
            if let Some((a, b, _)) = p.search.forward(&i) {
                select(&p, &a, &b);
            }
        }
        self.count();
    }

    pub fn step(&self, forward: bool) {
        let Some(p) = self.page() else { return };
        let (a, b) = p.buffer.selection_bounds().unwrap_or_else(|| {
            let i = p.buffer.iter_at_mark(&p.buffer.get_insert());
            (i, i)
        });
        let found = if forward { p.search.forward(&b) } else { p.search.backward(&a) };
        if let Some((a, b, _)) = found {
            self.from.set(a.offset());
            select(&p, &a, &b);
        }
        self.count();
    }

    fn replace(&self) {
        let Some(p) = self.page() else { return };
        if let Some((mut a, mut b)) = p.buffer.selection_bounds() {
            // only a match; otherwise this goes to the next one
            if p.search.occurrence_position(&a, &b) > 0 {
                if let Err(e) = p.search.replace(&mut a, &mut b, &self.replacement.text()) {
                    self.status.set_label(e.message());
                    return;
                }
                p.buffer.place_cursor(&b);
            }
        }
        self.step(true);
    }

    fn replace_everything(&self) {
        if let Some(p) = self.page() {
            if let Err(e) = p.search.replace_all(&self.replacement.text()) {
                self.status.set_label(e.message());
            }
        }
    }

    /// "2 of 7"
    fn count(&self) {
        let Some(p) = self.page() else { return };
        let n = p.search.occurrences_count();
        let at = p.buffer.selection_bounds().map_or(0, |(a, b)| p.search.occurrence_position(&a, &b));
        let invalid = p.search.regex_error().is_some();
        let nothing = n == 0 && !self.entry.text().is_empty();
        self.status.set_label(&match (n, at) {
            _ if invalid => "Invalid".to_string(),
            _ if nothing => "No results".to_string(),
            // -1: still counting
            (..=0, _) => String::new(),
            (n, 1..) => format!("{at} of {n}"),
            (n, _) => format!("{n} found"),
        });
        if nothing || invalid { self.entry.add_css_class("error") } else { self.entry.remove_css_class("error") }
    }
}

fn select(p: &Page, a: &gtk::TextIter, b: &gtk::TextIter) {
    p.buffer.select_range(a, b);
    p.view.scroll_to_mark(&p.buffer.get_insert(), 0.2, false, 0.0, 0.5);
}

//! In a page host the browser hands files to the host: a Save of the document the host opened goes
//! out under the host's file name, a Save As under the document's own name. A host that confirms
//! what it stores leaves the document unsaved until it answers.

use std::sync::{Arc, Mutex};

use figcraft_engine::Session;
use serde_json::json;

use crate::{FigApp, Services};

type Saved = Arc<Mutex<Vec<String>>>;

/// The tab (document uid) the host's file opened as.
type Owner = std::rc::Rc<std::cell::Cell<Option<u64>>>;

/// The file in front is the one the host opened (as its bridge records once the file is in front).
fn host_opened(app: &FigApp, owner: &Owner) {
    owner.set(Some(app.session.ds().unwrap().uid));
}

/// Services that save by downloads, with a document file the host opened.
struct Host {
    got: Saved,
    file: Option<&'static str>,
    owner: Owner,
}

impl Services for Host {
    fn downloads(&self) -> bool {
        true
    }
    fn download(&mut self, name: &str, _bytes: &[u8]) -> bool {
        self.got.lock().unwrap().push(name.to_string());
        true
    }
    fn deliver_document(&mut self, name: &str, bytes: &[u8], _: figcraft_engine::cmd::file::FileSnapshot, _: bool) -> crate::Delivery {
        // Legacy hosts explicitly treat receipt as final; this isn't a browser download.
        if self.download(name, bytes) { crate::Delivery::Saved } else { crate::Delivery::Refused }
    }
    fn host_file(&self, doc: u64) -> Option<String> {
        self.file.filter(|_| self.owner.get() == Some(doc)).map(str::to_string)
    }
}

fn app(file: Option<&'static str>) -> (FigApp, Saved) {
    let got = Saved::default();
    let owner = Owner::default();
    let mut app = FigApp::new(Session::empty(), Box::new(Host { got: got.clone(), file, owner: owner.clone() }));
    app.session.execute("file.new", &json!({"name": "Original"})).unwrap();
    host_opened(&app, &owner);
    (app, got)
}

#[test]
fn save_keeps_the_name_the_host_opened() {
    let (mut app, got) = app(Some("client.figcraft"));
    app.save();
    assert_eq!(got.lock().unwrap().as_slice(), ["client.figcraft"]);
}

#[test]
fn save_as_uses_the_document_s_own_name() {
    let (mut app, got) = app(Some("client.figcraft"));
    app.save_as_dialog();
    assert_eq!(got.lock().unwrap().as_slice(), ["Original.figcraft"]);
}

#[test]
fn without_a_host_file_or_for_a_copy_format_save_is_a_save_as() {
    for file in [None, Some("design.json"), Some("export.fig")] {
        let (mut app, got) = app(file);
        app.save();
        assert_eq!(got.lock().unwrap().as_slice(), ["Original.figcraft"], "{file:?}");
    }
}

#[test]
fn cancelling_a_browser_download_leaves_the_document_unsaved() {
    use crate::windows::{CloseAnswer, TabClose, answer_close_tab, ask_close_tab, confirm_close_tab};

    struct DownloadOnly(Saved);
    impl Services for DownloadOnly {
        fn downloads(&self) -> bool {
            true
        }
        fn download(&mut self, name: &str, _: &[u8]) -> bool {
            self.0.lock().unwrap().push(name.to_owned());
            true // The handoff succeeded, but the user cancels and no file exists.
        }
    }
    let got = Saved::default();
    let mut app = FigApp::new(Session::empty(), Box::new(DownloadOnly(got.clone())));
    app.session.execute("file.new", &json!({"name": "Original"})).unwrap();
    app.session.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 10, "height": 10})).unwrap();
    app.save();
    assert_eq!(got.lock().unwrap().as_slice(), ["Original.figcraft"]);
    assert!(app.session.ds().unwrap().is_dirty(), "handoff must leave the close warning armed");
    assert!(!toast(&app).starts_with("Saved"));

    #[derive(Default)]
    struct Picker {
        pending: Documents,
        kept: std::rc::Rc<std::cell::RefCell<Option<String>>>,
    }
    impl Services for Picker {
        fn downloads(&self) -> bool { true }
        fn standalone_browser_saves(&self) -> bool { true }
        fn browser_file(&self, _: u64) -> Option<String> { self.kept.borrow().clone() }
        fn browser_save_pending(&self, doc: u64) -> bool {
            self.pending.borrow().iter().any(|(_, file, _)| file.uid() == doc)
        }
        fn deliver_document(&mut self, name: &str, _: &[u8], file: figcraft_engine::cmd::file::FileSnapshot, save_as: bool) -> crate::Delivery {
            self.pending.borrow_mut().push((name.into(), file, save_as));
            crate::Delivery::Pending
        }
    }
    let picker = Picker::default();
    let (pending, kept) = (picker.pending.clone(), picker.kept.clone());
    app.services = Box::new(picker);
    let ctx = egui::Context::default();
    let close_by_saving = |app: &mut FigApp| {
        ask_close_tab(app, 0);
        answer_close_tab(app, &ctx, CloseAnswer::Save);
        confirm_close_tab(app, &ctx);
    };
    let uid = app.session.ds().unwrap().uid;
    close_by_saving(&mut app);
    assert_eq!(app.ui.close_tab, Some(TabClose::AfterSaveAs(uid)));
    confirm_close_tab(&mut app, &ctx);
    assert_eq!(app.session.docs.len(), 1, "do not close while the browser is choosing or writing");
    let (_, _, save_as) = pending.borrow_mut().pop().unwrap();
    assert!(save_as);
    app.browser_save_unconfirmed(uid);
    confirm_close_tab(&mut app, &ctx);
    assert!(app.ui.close_tab.is_none() && app.session.ds().unwrap().is_dirty());

    app.save_as_dialog();
    let (_, snapshot, save_as) = pending.borrow_mut().pop().unwrap();
    assert!(save_as);
    app.session.execute("shape.rectangle", &json!({"x": 20, "y": 0, "width": 10, "height": 10})).unwrap();
    let selected = "Trail map (1).figcraft";
    assert!(app.document_stored(selected, snapshot));
    assert!(app.session.ds().unwrap().is_dirty(), "the later rectangle wasn't written");
    *kept.borrow_mut() = Some(selected.into());
    close_by_saving(&mut app);
    let (name, snapshot, save_as) = pending.borrow_mut().pop().unwrap();
    assert_eq!(name, selected);
    assert!(!save_as);
    assert!(app.document_stored(&name, snapshot));
    confirm_close_tab(&mut app, &ctx);
    assert!(app.session.docs.is_empty(), "the confirmed write finishes closing");
}

#[test]
fn a_pending_browser_write_blocks_tab_close_even_after_undo_to_clean() {
    use figcraft_engine::cmd::file::FileSnapshot;
    struct Pending(std::rc::Rc<std::cell::Cell<Option<u64>>>);
    impl Services for Pending {
        fn browser_save_pending(&self, doc: u64) -> bool { self.0.get() == Some(doc) }
    }
    let pending = std::rc::Rc::new(std::cell::Cell::new(None));
    let mut app = FigApp::new(Session::empty(), Box::new(Pending(pending.clone())));
    app.run("file.new", json!({"name": "Layout"})).unwrap();
    app.run("shape.rectangle", json!({"x": 0, "y": 0, "width": 10, "height": 10})).unwrap();
    app.run("file.markSaved", json!({})).unwrap();
    app.run("shape.rectangle", json!({"x": 20, "y": 0, "width": 10, "height": 10})).unwrap();
    let doc = app.session.ds().unwrap();
    let snapshot = FileSnapshot::of(doc);
    pending.set(Some(doc.uid));
    app.run("edit.undo", json!({})).unwrap();
    assert!(!app.session.ds().unwrap().is_dirty(), "Undo returned to the old file");
    crate::windows::ask_close_tab(&mut app, 0);
    assert!(app.ui.close_tab.is_none());
    assert_eq!(toast(&app), "A save is already in progress");
    crate::menus::invoke(&mut app, "file.close");
    assert_eq!(app.session.docs.len(), 1);
    pending.set(None);
    assert!(app.document_stored("Layout.figcraft", snapshot));
    assert!(app.session.ds().unwrap().is_dirty(), "the open tab keeps the older revision");
}

#[derive(Default)]
struct BrowserPicker {
    writes: Documents,
    open_calls: std::rc::Rc<std::cell::Cell<u32>>,
    file_to_open: Option<(String, Vec<u8>)>,
}

impl Services for BrowserPicker {
    fn downloads(&self) -> bool { true }
    fn standalone_browser_saves(&self) -> bool { true }
    fn browser_save_pending(&self, uid: u64) -> bool { self.writes.borrow().iter().any(|(_, file, _)| file.uid() == uid) }
    fn deliver_document(&mut self, name: &str, _: &[u8], file: figcraft_engine::cmd::file::FileSnapshot, save_as: bool) -> crate::Delivery {
        self.writes.borrow_mut().push((name.to_owned(), file, save_as));
        crate::Delivery::Pending
    }
    fn pick_open_contents(&mut self, _: &str, _: &[&str]) -> Option<crate::ContentsFuture> {
        self.open_calls.set(self.open_calls.get() + 1);
        Some(Box::pin(std::future::ready(self.file_to_open.take().map(Ok))))
    }
}

#[test]
fn new_waits_for_a_pending_standalone_browser_save() {
    let browser = BrowserPicker::default();
    let writes = browser.writes.clone();
    let mut app = FigApp::new(Session::new(), Box::new(browser));
    let original = app.session.ds().unwrap().uid;
    app.save_as_dialog();
    assert_eq!(writes.borrow().len(), 1);
    crate::menus::invoke(&mut app, "file.new");
    assert_eq!(app.session.docs.len(), 1, "New must wait for the browser write");
    assert_eq!(app.session.ds().unwrap().uid, original);

    let (name, file, _) = writes.borrow_mut().pop().unwrap();
    assert!(app.document_stored(&name, file));
    crate::menus::invoke(&mut app, "file.new");
    assert_eq!(app.session.docs.len(), 2);
    assert_ne!(app.session.ds().unwrap().uid, original);
}

#[test]
fn open_does_not_start_a_picker_until_a_standalone_browser_save_settles() {
    let browser = BrowserPicker::default();
    let (writes, open_calls) = (browser.writes.clone(), browser.open_calls.clone());
    let mut app = FigApp::new(Session::new(), Box::new(browser));
    app.save_as_dialog();
    assert_eq!(writes.borrow().len(), 1);
    crate::menus::invoke(&mut app, "file.open");
    assert_eq!(open_calls.get(), 0, "Open must not start another browser picker");

    let (_, file, _) = writes.borrow_mut().pop().unwrap();
    app.browser_save_unconfirmed(file.uid());
    crate::menus::invoke(&mut app, "file.open");
    assert_eq!(open_calls.get(), 1, "the picker works after Save is canceled");
}

#[test]
fn a_pick_already_read_by_the_browser_opens_after_the_write_settles() {
    use base64::Engine as _;
    let mut session = Session::new();
    let bytes = session.execute("file.saveAs", &json!({"data": true})).unwrap();
    let bytes = base64::engine::general_purpose::STANDARD.decode(bytes["data"].as_str().unwrap()).unwrap();
    let browser = BrowserPicker { file_to_open: Some(("Other.figcraft".into(), bytes)), ..BrowserPicker::default() };
    let writes = browser.writes.clone();
    let mut app = FigApp::new(session, Box::new(browser));
    let ctx = crate::framework::headless_context();
    app.open_dialog();
    app.save_as_dialog();
    assert_eq!(writes.borrow().len(), 1);
    app.poll_dialog(&ctx);
    let paint_open_card = |app: &mut FigApp| {
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| crate::pending_open::pending_opens(app, ui.ctx()));
        out.textures_delta.clear();
    };
    for _ in 0..4 {
        paint_open_card(&mut app);
    }
    assert_eq!(app.session.docs.len(), 1, "the picked document must not open during the write");

    let (name, file, _) = writes.borrow_mut().pop().unwrap();
    assert!(app.document_stored(&name, file));
    for _ in 0..4 {
        paint_open_card(&mut app);
    }
    assert_eq!(app.session.docs.len(), 2, "the completed pick is not lost");
}

#[test]
fn a_failed_standalone_browser_write_does_not_finish_save_and_close() {
    use crate::windows::{CloseAnswer, answer_close_tab, ask_close_tab, confirm_close_tab};

    let browser = BrowserPicker::default();
    let writes = browser.writes.clone();
    let mut app = FigApp::new(Session::new(), Box::new(browser));
    app.run("shape.rectangle", json!({"x": 0, "y": 0, "width": 10, "height": 10})).unwrap();
    let uid = app.session.ds().unwrap().uid;
    let ctx = egui::Context::default();
    ask_close_tab(&mut app, 0);
    answer_close_tab(&mut app, &ctx, CloseAnswer::Save);
    confirm_close_tab(&mut app, &ctx);
    let (name, file, _) = writes.borrow_mut().pop().unwrap();
    app.browser_save_unconfirmed(file.uid());
    app.document_not_stored(&name, "The writable stream failed.");
    confirm_close_tab(&mut app, &ctx);
    let original = app.session.ds().unwrap();
    assert_eq!(original.uid, uid, "failure must keep the original tab");
    assert!(original.is_dirty());
    assert!(toast(&app).contains("The writable stream failed."));
}

/// A host that answers later whether it stored a document file ([`crate::Delivery::Pending`]):
/// the files it was handed wait here; exports still arrive as plain downloads.
#[derive(Default)]
struct Confirming {
    documents: Documents,
    downloads: Saved,
    owner: Owner,
}

impl Services for Confirming {
    fn downloads(&self) -> bool {
        true
    }
    fn download(&mut self, name: &str, _bytes: &[u8]) -> bool {
        self.downloads.lock().unwrap().push(name.to_string());
        true
    }
    fn deliver_document(&mut self, name: &str, _bytes: &[u8], file: figcraft_engine::cmd::file::FileSnapshot, save_as: bool) -> crate::Delivery {
        self.documents.borrow_mut().push((name.to_string(), file, save_as));
        crate::Delivery::Pending
    }
    fn host_file(&self, doc: u64) -> Option<String> {
        (self.owner.get() == Some(doc)).then(|| "client.figcraft".into())
    }
}

type Documents = std::rc::Rc<std::cell::RefCell<Vec<(String, figcraft_engine::cmd::file::FileSnapshot, bool)>>>;

fn confirming() -> (FigApp, Documents, Saved) {
    let host = Confirming::default();
    let (documents, downloads, owner) = (host.documents.clone(), host.downloads.clone(), host.owner.clone());
    let mut app = FigApp::new(Session::empty(), Box::new(host));
    app.session.execute("file.new", &json!({"name": "Original"})).unwrap();
    host_opened(&app, &owner);
    app.session.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 10, "height": 10})).unwrap();
    (app, documents, downloads)
}

fn toast(app: &FigApp) -> String {
    app.ui.toast.as_ref().map(|t| t.0.clone()).unwrap_or_default()
}

#[test]
fn save_as_command_requests_a_new_file_even_when_the_name_matches() {
    let (mut app, documents, _) = confirming();
    app.session.doc_mut().unwrap().name = "client".into();
    for (command, save_as) in [("file.saveAs", true), ("file.save", false)] {
        crate::menus::invoke(&mut app, command);
        let (name, file, requested) = documents.borrow_mut().pop().unwrap();
        assert_eq!(name, "client.figcraft");
        assert_eq!(requested, save_as);
        app.document_stored(&name, file);
    }
}

#[test]
fn a_save_the_host_has_not_confirmed_keeps_the_unsaved_changes() {
    let (mut app, documents, downloads) = confirming();
    app.save_as_dialog();
    assert_eq!(documents.borrow().len(), 1, "the document file went to the host");
    assert!(downloads.lock().unwrap().is_empty(), "not as a plain download");
    assert!(app.session.ds().unwrap().is_dirty(), "nothing is saved until the host says so");
    assert!(!toast(&app).starts_with("Saved"), "the user isn't told it is saved yet: {}", toast(&app));
    let (name, file, _) = documents.borrow_mut().remove(0);
    app.document_stored(&name, file);
    assert!(!app.session.ds().unwrap().is_dirty());
    assert_eq!(toast(&app), "Saved Original.figcraft");
}

#[test]
fn edits_made_before_the_host_confirms_stay_unsaved() {
    let (mut app, documents, _) = confirming();
    app.save_as_dialog();
    app.session.execute("shape.rectangle", &json!({"x": 20, "y": 0, "width": 10, "height": 10})).unwrap();
    let (name, file, _) = documents.borrow_mut().remove(0);
    app.document_stored(&name, file);
    assert!(app.session.ds().unwrap().is_dirty(), "the second rectangle never reached the host");
}

#[test]
fn a_save_the_host_did_not_store_stays_unsaved_and_says_why() {
    let (mut app, documents, _) = confirming();
    app.save_as_dialog();
    let (name, _file, _) = documents.borrow_mut().remove(0);
    app.document_not_stored(&name, "you can only view this file");
    assert!(app.session.ds().unwrap().is_dirty());
    let error = app.ui.last_error.clone().unwrap_or_default();
    assert!(error.contains("Original.figcraft") && error.contains("you can only view this file"), "{error}");
}

#[test]
fn exports_are_never_document_saves() {
    let (mut app, documents, downloads) = confirming();
    let id = app.session.ds().unwrap().selection[0];
    crate::export_panel::save_one(&mut app, &[id], &figcraft_doc::ExportSetting::default(), "Rectangle.png");
    assert!(documents.borrow().is_empty());
    assert_eq!(downloads.lock().unwrap().as_slice(), ["Rectangle.png"]);
    assert!(app.session.ds().unwrap().is_dirty(), "an export saves nothing");
}

/// #1025: a host-confirmed save of a file whose font record may be incomplete says so too.
#[test]
fn a_host_confirmed_save_says_when_its_font_record_may_be_incomplete() {
    let (mut app, documents, _) = confirming();
    let s = &mut app.session;
    let text = s.execute("text.create", &json!({"text": "Hamburgefonstiv", "x": 0, "y": 0})).unwrap()["id"].clone();
    let text = figcraft_engine::params::id_of(&text).unwrap();
    // Two collections of 65 modes: more combinations than a save checks.
    let modes: Vec<String> = (0..65).map(|i| format!("M{i}")).collect();
    for (collection, var, key) in [("Families", "Family", "fontFamily"), ("Styles", "Style", "fontStyle")] {
        s.execute("variable.createCollection", &json!({"name": collection, "modes": modes})).unwrap();
        s.execute("variable.create", &json!({"collection": collection, "name": var, "type": "string", "value": "Regular"})).unwrap();
        let id = s.doc().unwrap().variables.get(var).unwrap().id.clone();
        s.doc_mut().unwrap().get_mut(text).unwrap().bound.insert(key.into(), id);
    }
    app.save_as_dialog();
    let (name, file, _) = documents.borrow_mut().remove(0);
    app.document_stored(&name, file);
    assert!(toast(&app).starts_with("Saved Original.figcraft. Some fonts may be missing"), "{}", toast(&app));
}

/// `file.save` with no `path` sent over the control channel, as a page host's script sends it.
fn control_save(app: &mut FigApp, params: serde_json::Value) -> Result<serde_json::Value, String> {
    crate::control::handle(app, &egui::Context::default(), "engine.execute", &json!({"command": "file.save", "params": params}))
}

/// #3195: a programmatic Save of the document the host opened hands it to the host as the user's
/// Save does, instead of asking for a path no browser has.
#[test]
fn a_programmatic_save_hands_the_host_opened_document_to_the_host() {
    let (mut app, got) = app(Some("client.figcraft"));
    app.session.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 10, "height": 10})).unwrap();
    let r = control_save(&mut app, json!({})).unwrap();
    assert_eq!(got.lock().unwrap().as_slice(), ["client.figcraft"]);
    assert_eq!(r["name"], "client.figcraft");
    assert_eq!(r["saved"], true);
    assert!(r.get("data").is_none(), "the file's bytes went to the host, not back to the caller");
    assert!(!app.session.ds().unwrap().is_dirty());
}

#[test]
fn a_programmatic_save_the_host_must_confirm_is_pending() {
    let (mut app, documents, downloads) = confirming();
    let r = control_save(&mut app, json!({})).unwrap();
    assert_eq!((r["saved"].clone(), r["pending"].clone()), (json!(false), json!(true)));
    assert_eq!(documents.borrow().len(), 1);
    assert_eq!(documents.borrow()[0].0, "client.figcraft");
    assert!(downloads.lock().unwrap().is_empty());
    assert!(app.session.ds().unwrap().is_dirty(), "nothing is saved until the host says so");
    let (name, file, _) = documents.borrow_mut().remove(0);
    app.document_stored(&name, file);
    assert!(!app.session.ds().unwrap().is_dirty());
}

/// A host that takes no file.
struct Refusing(Owner);

impl Services for Refusing {
    fn downloads(&self) -> bool {
        true
    }
    fn host_file(&self, doc: u64) -> Option<String> {
        (self.0.get() == Some(doc)).then(|| "client.figcraft".into())
    }
}

#[test]
fn a_programmatic_save_the_host_did_not_take_says_so() {
    let owner = Owner::default();
    let mut app = FigApp::new(Session::empty(), Box::new(Refusing(owner.clone())));
    app.session.execute("file.new", &json!({"name": "Original"})).unwrap();
    host_opened(&app, &owner);
    app.session.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 10, "height": 10})).unwrap();
    let error = control_save(&mut app, json!({})).unwrap_err();
    assert!(error.contains("client.figcraft") && error.contains("wasn't saved"), "{error}");
    assert!(app.session.ds().unwrap().is_dirty());
}

#[test]
fn without_a_host_file_a_programmatic_save_still_needs_a_path() {
    for file in [None, Some("export.fig")] {
        let (mut app, got) = app(file);
        let error = control_save(&mut app, json!({})).unwrap_err();
        assert!(error.contains("no path yet"), "{file:?}: {error}");
        assert!(got.lock().unwrap().is_empty(), "{file:?}");
    }
}

#[test]
fn a_programmatic_save_of_another_tab_is_not_the_host_file() {
    let (mut app, got) = app(Some("client.figcraft"));
    let first = app.session.ds().unwrap().uid;
    app.session.execute("file.new", &json!({"name": "Second"})).unwrap();
    let r = crate::control::handle(
        &mut app,
        &egui::Context::default(),
        "engine.execute",
        &json!({"command": "file.save", "params": {}, "document": first}),
    );
    assert!(r.is_err(), "{r:?}");
    assert!(got.lock().unwrap().is_empty());
}

/// Another document in front (a new file, or one opened since) is never handed over under the
/// host's file name, so it can't replace the host's file: neither by a programmatic Save nor by
/// the user's.
#[test]
fn a_save_of_another_document_in_front_never_replaces_the_host_file() {
    let (mut app, got) = app(Some("client.figcraft"));
    app.session.execute("file.new", &json!({"name": "Second"})).unwrap();
    app.session.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 10, "height": 10})).unwrap();
    let error = control_save(&mut app, json!({})).unwrap_err();
    assert!(error.contains("no path yet"), "{error}");
    assert!(got.lock().unwrap().is_empty(), "nothing went to the host");
    app.save();
    assert_eq!(got.lock().unwrap().as_slice(), ["Second.figcraft"], "the user's Save is a Save As under its own name");
    // Back on the host's document, a Save is of the host's file again.
    app.session.active = 0;
    control_save(&mut app, json!({})).unwrap();
    assert_eq!(got.lock().unwrap().last().map(String::as_str), Some("client.figcraft"));
}

/// A queued file (as a page host queues the file it sends) learns the tab its own open made, and
/// only that: a file dropped behind it in the same queue, or a host file that fails to open, never
/// hands its tab to another.
#[test]
fn a_queued_open_learns_the_tab_it_made_and_no_other() {
    type Learned = std::rc::Rc<std::cell::RefCell<Vec<(&'static str, Option<u64>)>>>;
    fn svg(width: u32) -> Vec<u8> {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="20"><rect width="{width}" height="20"/></svg>"#).into_bytes()
    }
    fn queue(u: &mut crate::layers_drag_tests::Ui, name: &str, bytes: Vec<u8>, learned: Option<(&'static str, &Learned)>) {
        let opened = learned.map(|(tag, learned)| {
            let learned = learned.clone();
            Box::new(move |_: &mut FigApp, doc: Option<u64>| learned.borrow_mut().push((tag, doc))) as crate::pending_open::Opened
        });
        u.app.ui.pending_opens.push(crate::pending_open::PendingOpen {
            label: name.into(),
            params: json!({"name": name}),
            command: "file.open",
            target: None,
            read: Some(Box::pin(std::future::ready(Ok(bytes)))),
            opened,
        });
    }
    let learned = Learned::default();
    let mut u = crate::layers_drag_tests::Ui::new(Session::new());
    let before: Vec<u64> = u.app.session.docs.iter().map(|d| d.uid).collect();
    queue(&mut u, "Host.svg", svg(40), Some(("host", &learned)));
    queue(&mut u, "Dropped.svg", svg(80), None);
    queue(&mut u, "Broken.figcraft", b"not a document".to_vec(), Some(("broken", &learned)));
    for _ in 0..6 {
        u.frame(vec![]);
    }
    assert!(u.app.ui.pending_opens.is_empty());
    let made: Vec<u64> = u.app.session.docs.iter().map(|d| d.uid).filter(|uid| !before.contains(uid)).collect();
    assert_eq!(made.len(), 2, "the two SVGs opened");
    assert_eq!(learned.borrow().as_slice(), [("host", Some(made[0])), ("broken", None)]);
    let host = u.app.session.docs.iter().find(|d| d.uid == made[0]).unwrap();
    assert!(host.doc.nodes().any(|n| matches!(n.kind, figcraft_doc::NodeKind::Rectangle) && (n.width - 40.0).abs() < 0.5), "the host's own file");
}

/// Parameters `file.save` doesn't take are refused as the engine refuses them, before anything
/// is handed to the host.
#[test]
fn a_programmatic_save_with_unknown_parameters_is_refused() {
    let (mut app, got) = app(Some("client.figcraft"));
    app.session.execute("shape.rectangle", &json!({"x": 0, "y": 0, "width": 10, "height": 10})).unwrap();
    for params in [json!({"pth": "a.figcraft"}), json!({"overwrite": true, "force": true})] {
        let error = control_save(&mut app, params.clone()).unwrap_err();
        assert!(error.contains("unknown parameter"), "{params}: {error}");
    }
    assert!(got.lock().unwrap().is_empty(), "nothing went to the host");
    assert!(app.session.ds().unwrap().is_dirty());
}

//! Confirm standalone document saves only after the browser closes the file's writable stream.
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use figcraft_engine::cmd::file::FileSnapshot;
use figcraft_ui_egui::{Delivery, FigApp, i18n};

use crate::browser_write_queue::{self, Destination, DownloadBaseline, Error, Intent, Outcome, Request, SaveMode};

#[derive(Clone, Default)]
pub(crate) struct Saves(Rc<RefCell<State>>);

#[derive(Default)]
struct State {
    pending: HashSet<u64>,
    names: HashMap<u64, String>,
    finished: Vec<((String, FileSnapshot), Outcome)>,
}

impl Saves {
    pub fn name(&self, uid: u64) -> Option<String> {
        self.0.borrow().names.get(&uid).cloned()
    }

    pub fn pending(&self) -> bool {
        !self.0.borrow().pending.is_empty()
    }

    pub fn pending_for(&self, uid: u64) -> bool {
        self.0.borrow().pending.contains(&uid)
    }

    pub fn start(&self, name: &str, bytes: &[u8], file: FileSnapshot, save_as: bool, ctx: egui::Context) -> Delivery {
        let document = file.uid();
        if !self.0.borrow_mut().pending.insert(document) {
            // A close that answers Save while the same document is writing waits for that
            // write. Its newer edits, if any, will still prevent closing.
            return Delivery::Pending;
        }
        // For Save, use the picker-returned name verbatim; sanitize only the new suggestion.
        let suggested = if save_as { name.replace(['/', '\\'], "_") } else { name.to_owned() };
        let saves = self.clone();
        browser_write_queue::submit(
            Request {
                ticket: (name.to_string(), file),
                intent: Intent::Save {
                    document,
                    mode: if save_as { SaveMode::SaveAs } else { SaveMode::Save },
                    download_baseline: DownloadBaseline::KeepLastFile,
                },
                destination: Destination::Pick,
                name: suggested,
                kind: "Aha Thread".into(),
                bytes: bytes.to_vec(),
            },
            |name, bytes| crate::web::download(name, bytes).map_err(|e| format!("{e:?}")),
            move |ticket, outcome| {
                saves.0.borrow_mut().finished.push((ticket, outcome));
                ctx.request_repaint();
            },
        );
        Delivery::Pending
    }

    pub fn take_finished(&self, app: &mut FigApp) {
        let finished = std::mem::take(&mut self.0.borrow_mut().finished);
        for ((name, file), outcome) in finished {
            let uid = file.uid();
            let mut state = self.0.borrow_mut();
            state.pending.remove(&uid);
            match outcome {
                Outcome::File { name, suggested_name, displaced } => {
                    if let Some(other) = displaced {
                        state.names.remove(&other);
                        if let Some(tab) = app.session.docs.iter_mut().find(|d| d.uid == other) {
                            tab.browser_file_replaced();
                        }
                    }
                    if app.document_stored(&name, file) {
                        state.names.insert(uid, suggested_name.unwrap_or(name));
                    } else {
                        state.names.remove(&uid);
                        app.browser_save_unconfirmed(uid);
                    }
                }
                Outcome::Downloaded(_) => {
                    app.browser_save_unconfirmed(uid);
                    app.toast(i18n::tr("Download"));
                }
                Outcome::Cancelled => {
                    app.browser_save_unconfirmed(uid);
                    app.document_not_stored(&name, "Save canceled");
                }
                Outcome::Failed(error) => {
                    app.browser_save_unconfirmed(uid);
                    app.document_not_stored(
                        &name,
                        &match error {
                            Error::IdentityUnknown => "The browser could not verify which file was chosen.".into(),
                            Error::FileChanged => "The document's file changed. Please save again.".into(),
                            Error::Browser(error) => error,
                        },
                    );
                }
            }
        }
        self.0.borrow_mut().names.retain(|uid, _| app.session.docs.iter().any(|doc| doc.uid == *uid));
    }
}

//! Viewer mode (web only): `?viewer=<place url>` turns the page into a bare
//! game view for embedding (e.g. in an iframe).
//!
//! - The place at `viewer` is downloaded and opened (the Castle demo and the
//!   Start Page are skipped).
//! - Every `model=<url>` parameter (repeatable) is downloaded and its
//!   instances are inserted into ReplicatedStorage, in order.
//! - The page's whole query string is put in
//!   `ReplicatedStorage.ViewerQuery` (a StringValue) so the place's scripts
//!   can read their parameters.
//! - Play starts on its own once the view has a size, and only the 3D view
//!   is drawn (no dock, ribbon or panels).
//!
//! Relative URLs resolve against the page, so the embedding site can serve
//! the place from the same origin as the rustudio build.

use std::cell::RefCell;
use std::rc::Rc;

use rbx_dom_weak::types::Variant;
use rbx_dom_weak::InstanceBuilder;

use crate::app::Editor;

#[derive(Default)]
struct Loaded {
    place: Option<Result<Vec<u8>, String>>,
    models: Vec<Result<(String, Vec<u8>), String>>,
    done: bool,
}

pub struct Viewer {
    query: String,
    loaded: Rc<RefCell<Loaded>>,
    stage: Stage,
}

#[derive(PartialEq, Eq)]
enum Stage {
    Downloading,
    WaitingForView,
    Playing,
    Failed,
}

fn search() -> String {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default()
}

fn params() -> Option<web_sys::UrlSearchParams> {
    web_sys::UrlSearchParams::new_with_str(&search()).ok()
}

/// Whether this page asked for viewer mode (`?viewer=<url>`).
pub fn requested() -> bool {
    params().and_then(|p| p.get("viewer")).is_some_and(|v| !v.is_empty())
}

impl Viewer {
    /// Starts downloading the place and models named in the page's URL.
    pub fn start(ctx: egui::Context) -> Option<Self> {
        let p = params()?;
        let place_url = p.get("viewer").filter(|v| !v.is_empty())?;
        let model_urls: Vec<String> = p
            .get_all("model")
            .iter()
            .filter_map(|v| v.as_string())
            .filter(|v| !v.is_empty())
            .collect();
        let loaded = Rc::new(RefCell::new(Loaded::default()));
        let sink = loaded.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let place = rustudio_core::studio_vfs::fetch_url_bytes(&place_url)
                .await
                .map_err(|e| format!("{place_url}: {e}"));
            sink.borrow_mut().place = Some(place);
            for url in model_urls {
                let r = rustudio_core::studio_vfs::fetch_url_bytes(&url)
                    .await
                    .map(|b| (url.clone(), b))
                    .map_err(|e| format!("{url}: {e}"));
                sink.borrow_mut().models.push(r);
            }
            sink.borrow_mut().done = true;
            ctx.request_repaint();
        });
        Some(Viewer { query: search(), loaded, stage: Stage::Downloading })
    }
}

impl Editor {
    /// Viewer mode's per-frame work: open the downloads, then press Play.
    pub(crate) fn viewer_tick(&mut self, ctx: &egui::Context) {
        let Some(v) = self.viewer.as_mut() else { return };
        match v.stage {
            Stage::Downloading => {
                ctx.request_repaint();
                if !v.loaded.borrow().done {
                    return;
                }
                let loaded = std::mem::take(&mut *v.loaded.borrow_mut());
                let query = v.query.clone();
                let place = match loaded.place {
                    Some(Ok(b)) => b,
                    Some(Err(e)) => return self.viewer_fail(format!("viewer: couldn't download the place ({e})")),
                    None => return self.viewer_fail("viewer: no place downloaded".into()),
                };
                let doc = match rustudio_core::doc::Document::from_place_bytes(&place, "Viewer".into()) {
                    Ok(d) => d,
                    Err(e) => return self.viewer_fail(format!("viewer: couldn't open the place ({e})")),
                };
                self.set_document(doc);
                let root = self.game.doc.dom.root_ref();
                let Some(storage) = self.game.doc.find_child(root, "ReplicatedStorage") else {
                    return self.viewer_fail("viewer: the place has no ReplicatedStorage".into());
                };
                for m in loaded.models {
                    match m {
                        Ok((url, bytes)) => {
                            if let Err(e) = self.game.doc.try_paste(&bytes, storage, "Viewer model") {
                                self.error(format!("viewer: couldn't insert {url} ({e})"));
                            }
                        }
                        Err(e) => self.error(format!("viewer: couldn't download a model ({e})")),
                    }
                }
                let r = self.game.doc.dom.insert(
                    storage,
                    InstanceBuilder::new("StringValue")
                        .with_name("ViewerQuery")
                        .with_property("Value", Variant::String(query)),
                );
                self.game.doc.mark_tree(r);
                self.game.doc.clear_history();
                if let Some(v) = self.viewer.as_mut() {
                    v.stage = Stage::WaitingForView;
                }
            }
            Stage::WaitingForView => {
                ctx.request_repaint();
                if self.game.viewport_rect.is_positive() && self.game.frame_no >= 2 && !self.place_loading() {
                    if let Some(v) = self.viewer.as_mut() {
                        v.stage = Stage::Playing;
                    }
                    self.start_play(rustudio_engine::runtime::RunMode::Play);
                }
            }
            Stage::Playing | Stage::Failed => {}
        }
    }

    fn viewer_fail(&mut self, message: String) {
        self.error(message.clone());
        log::error!("{message}");
        if let Some(v) = self.viewer.as_mut() {
            v.stage = Stage::Failed;
        }
    }
}

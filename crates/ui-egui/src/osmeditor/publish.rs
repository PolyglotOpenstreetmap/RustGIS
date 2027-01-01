//! Sign-in and upload are desktop user gestures. No project or command can invoke them.
use super::*;
use crate::i18n::fmt;
use rustgis_osm_editor::api::{Account, Authorization, Preview, Receipt};

#[derive(Default)]
pub(super) struct Publish {
    client: String,
    code: String,
    auth: Option<Authorization>,
    account: Option<Account>,
    comment: String,
    preview: Option<Preview>,
    lines: Vec<std::ops::Range<usize>>,
    confirmed: bool,
    /// The changeset section is shown in the panel, as the OSM tab's Changeset button asked.
    pub(super) open: bool,
    pub(super) uploading: bool,
    pub(super) uncertain: bool,
}

impl Publish {
    pub(super) fn reviewing(&self) -> bool {
        self.preview.is_some()
    }
    pub(super) fn review(&mut self, preview: Preview, lines: Vec<std::ops::Range<usize>>) {
        self.preview = Some(preview);
        self.lines = lines;
        self.confirmed = false;
    }
    #[cfg(test)]
    pub(super) fn say(&mut self, comment: &str) {
        self.comment = comment.into();
    }
    pub(super) fn signed_in(&mut self, account: Account) {
        self.account = Some(account);
    }
}

impl Panel {
    pub(super) fn publish_controls(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.job.is_some()
            || self.basic.pending()
            || self.review.is_some()
            || self.operation.is_some()
            || !self.vertices.is_empty()
            || self.proposed.is_some()
        {
            return;
        }
        let Some(editor) = &self.editor else { return };
        if self.publish.uncertain {
            ui.label(tl!("Upload status needs verification. Check your OSM changesets before reopening this data."));
            return;
        }
        if !self.publish.open {
            return;
        }
        let (mut exchange, mut preview) = (None, None);
        ui.separator();
        ui.strong(tl!("OpenStreetMap changeset"));
        ui.scope(|ui| {
            let p = &mut self.publish;
            if p.account.is_some() {
                if ui.button(tl!("Sign out of OpenStreetMap")).clicked() {
                    p.account = None;
                }
            } else if p.auth.is_some() {
                let name = ui.label(tl!("Paste the one-time authorization code from OpenStreetMap."));
                ui.add(egui::TextEdit::singleline(&mut p.code).password(true)).labelled_by(name.id);
                if ui.button(tl!("Complete sign-in")).clicked() && !p.code.trim().is_empty() {
                    exchange = p.auth.take().map(|auth| (auth, std::mem::take(&mut p.code)));
                } else if ui.button(tl!("Cancel sign-in")).clicked() {
                    p.auth = None;
                    p.code.clear();
                }
            } else {
                let name = ui.label(tl!("OSM public OAuth client ID (out-of-band redirect)"));
                ui.text_edit_singleline(&mut p.client).labelled_by(name.id);
                if ui.button(tl!("Authorize editing in browser")).clicked() {
                    match Authorization::begin(&p.client) {
                        Ok((auth, url)) => {
                            p.auth = Some(auth);
                            ctx.open_url(egui::OpenUrl::new_tab(url));
                        }
                        Err(e) => self.message = e,
                    }
                }
            }
            let name = ui.label(tl!("Public changeset comment"));
            ui.add(egui::TextEdit::singleline(&mut p.comment).char_limit(255)).labelled_by(name.id);
            if ui.button(tl!("Preview changeset")).clicked() {
                preview = Some((editor.clone(), p.comment.clone()));
            }
        });
        if let Some((copy, comment)) = preview {
            self.message.clear();
            self.start(ctx, false, move |cancel| {
                let preview = Preview::new(&copy, &comment, cancel)?;
                let mut lines = vec![];
                let mut start = 0;
                for (end, _) in preview.diff().match_indices('>') {
                    lines.push(start..end + 1);
                    start = end + 1;
                }
                Ok(Done::Preview(copy, Box::new(preview), lines))
            });
        } else if let Some((auth, code)) = exchange {
            self.start(ctx, false, move |_| auth.exchange(&code).map(Done::Authorized));
        }
    }

    pub(super) fn preview_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = &mut self.publish;
        let Some(plan) = &p.preview else { return };
        ui.heading(tl!("Review live OpenStreetMap upload"));
        ui.label(format!("{} objects · {}", plan.count(), plan.comment()));
        ui.label(tl!(
            "Includes pending edits from the source file. Successful upload resets local history. Save a session first to retain it, but don't upload from that session afterwards."
        ));
        let height = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::ScrollArea::both().id_salt("osm-diff").max_height(240.).show_rows(ui, height, p.lines.len(), |ui, rows| {
            for i in rows {
                ui.add(egui::Label::new(egui::RichText::new(&plan.diff()[p.lines[i].clone()]).monospace()).extend());
            }
        });
        if ui.button(tl!("Back to editing")).clicked() {
            p.preview = None;
            return;
        }
        if p.account.is_none() {
            ui.label(tl!("Sign in before uploading."));
            return;
        }
        ui.checkbox(&mut p.confirmed, tl!("I reviewed these edits and have permission to publish them."));
        if ui.add_enabled(p.confirmed, egui::Button::new(tl!("Upload to live OpenStreetMap"))).clicked()
            && let (Some(plan), Some(account), Some(copy)) = (p.preview.take(), p.account.take(), self.editor.clone())
        {
            p.uploading = true;
            p.uncertain = true;
            self.start(ctx, true, move |_| match plan.upload(&copy, &account) {
                Ok(receipt) => Ok(Done::Uploaded(receipt)),
                Err(e) if e.uncertain => Err(e.why),
                Err(e) => Ok(Done::Refused(e.why)),
            });
            if self.job.is_none() {
                self.publish.uploading = false;
                self.publish.uncertain = false;
            }
        }
    }

    /// The server saved nothing, so it can be tried again.
    pub(super) fn refused(&mut self, why: &str) {
        self.publish.uncertain = false;
        self.message = fmt("Nothing was uploaded, and your changes are still here. {why}", &[("why", why)]);
    }

    pub(super) fn uploaded(&mut self, r: Receipt) {
        let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut) else {
            // Still marked as not known, so it can't be uploaded again.
            self.message = fmt(
                "Uploaded changeset {id}, but this copy could not take over the new numbers. Close it and download the area again.",
                &[("id", &r.changeset.to_string())],
            );
            return;
        };
        editor.uploaded(r.changed);
        let snapshot = &editor.document().snapshot;
        let now = |id: ObjectId| r.remapped.get(&id).copied().unwrap_or(id);
        let selected = self.id.map(now).filter(|id| snapshot.get(*id).is_some());
        for route in [&mut self.route_editor.route, &mut self.route_editor.from].into_iter().flatten() {
            if let ObjectId::Relation(id) = now(ObjectId::Relation(*route)) {
                *route = id;
            }
        }
        self.publish = Publish::default();
        self.touched();
        self.changes_open = false;
        self.choose(selected);
        self.upload_unsaved = true;
        self.message = fmt(
            "Uploaded changeset {id}. {closed} Save a new copy now, and don't upload the old file again: its new objects would be made twice.",
            &[
                ("id", &r.changeset.to_string()),
                ("closed", if r.closed { tl!("Changeset closed.") } else { tl!("Close not confirmed. Check OpenStreetMap.") }),
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn upload_acknowledgement_moves_selection_and_clears_old_history() -> Result<(), String> {
        let mut panel = Panel::default();
        panel.select(&serde_json::json!({"object":"node -1","text":"<osm version='0.6'><node id='-1' lat='1' lon='2'/></osm>"}))?;
        panel.edit_for_test();
        let old = ObjectId::Node(NodeId(-1));
        let new = ObjectId::Node(NodeId(55));
        let uploaded = || -> Result<Receipt, String> {
            let doc = xml::read(b"<osm version='0.6'><node id='55' lat='1' lon='2' version='1'/></osm>").map_err(|e| e.to_string())?;
            let changed = vec![(old, None), (new, doc.snapshot.get(new).cloned())];
            Ok(Receipt { changeset: 123, closed: false, changed, remapped: BTreeMap::from([(old, new)]) })
        };
        panel.publish.uncertain = true;
        // Held elsewhere it can't be changed: then it isn't uploaded again either.
        let held = panel.editor.clone();
        panel.uploaded(uploaded()?);
        assert!(panel.publish.uncertain && panel.message.contains("123") && panel.id == Some(old));
        drop(held);
        panel.uploaded(uploaded()?);
        assert_eq!(panel.id, Some(new));
        assert!(panel.message.contains("123") && panel.message.contains("not confirmed"));
        assert!(!panel.dirty() && panel.needs_save() && !panel.publish.uncertain, "the old file would be uploaded twice");
        assert!(panel.holds_close() && panel.confirm);
        Ok(())
    }
}

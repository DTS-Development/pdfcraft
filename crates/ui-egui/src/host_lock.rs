//! The host lock ("메뉴 막기"): a build made for an embedding page (cargo feature `host-lock`,
//! turned on by `ppm/build-web.sh`) opens only what that page sends, and does nothing that
//! reaches the user's own files, printers or the web.
//!
//! The lock is a compile-time value ([`HOST_LOCK`]); nothing at run time lifts it. It is held
//! where the work happens (opening, picking, dropping, downloading, opening links), so a
//! shortcut, a right-click or a drag is stopped the same as a menu item. The command list below
//! decides what the menus show and is checked for drift by a test: a command that is in none of
//! the lists fails it, and is denied until someone classifies it.

use pdfcraft_engine::commands::COMMANDS;
use pdfcraft_engine::{EditClass, EditClasses, EditScope, Ownership};

/// Whether this build is made for an embedding page.
pub const HOST_LOCK: bool = cfg!(feature = "host-lock");

/// The lock a new app starts with: the build's, except in this crate's unit tests. Those start
/// unlocked in either build, as the upstream suite expects, and set `host_lock` to try the lock.
/// Only the start differs: blocked downloads (`editing.rs`), the JavaScript dialogs (`js_ui.rs`)
/// and the system language (`i18n`) still follow [`HOST_LOCK`], the same value in a real build. No
/// unit test depends on them following `host_lock`. `tests/host_lock_build.rs` checks the start.
pub(crate) const STARTS_LOCKED: bool = HOST_LOCK && !cfg!(test);

/// `pdfcraft:open` `mode`: `"builder"` lets everything not locked for every host through, and
/// anything else, including no mode or a value of another type, is the narrowest, `"viewer"`.
pub fn parse_mode(mode: Option<&str>) -> EditScope {
    match mode {
        Some("builder") => EditScope::All,
        _ => EditScope::Viewer,
    }
}

/// The edit scope to open a document with, given the `mode` the host sent. A build without the
/// lock has no modes: it edits as it always did.
pub fn open_scope(mode: Option<&str>) -> EditScope {
    if HOST_LOCK { parse_mode(mode) } else { EditScope::All }
}

/// `policy` of a `pdfcraft:open` or `pdfcraft:compare` message, as JSON: `{ overrides: { id: bool } }`.
/// Anything in the wrong shape (no policy, a policy or `overrides` that is not an object) is no
/// overrides, and so is a value that is not a boolean; the rest of the map still counts.
pub fn policy_overrides(policy: &serde_json::Value) -> Vec<(String, bool)> {
    let Some(overrides) = policy.get("overrides").and_then(|o| o.as_object()) else { return Vec::new() };
    overrides.iter().filter_map(|(id, on)| Some((id.clone(), on.as_bool()?))).collect()
}

/// Commands a viewer may run (and a builder too): comments, filling in, looking around.
pub(crate) const VIEWER: &[&str] = &[
    // Settings that only change how the app looks and behaves; the ones that would bring back
    // what is locked are left out of the dialog.
    "app.preferences",
    "ui.dock.reset",
    "file.save",
    "file.word_count",
    "edit.undo",
    "edit.redo",
    "edit.find",
    "edit.advanced_search",
    "edit.copy",
    "view.palette",
    "view.layout.single",
    "view.layout.two_up",
    "view.continuous",
    "view.layout.cover",
    "view.fit_width_scrolling",
    "view.fit_one_page",
    "view.fit_visible",
    "view.marquee_zoom",
    "view.full_screen",
    "view.read_mode",
    "view.next_tab",
    "view.previous_tab",
    "view.previous_view",
    "view.next_view",
    "view.focus_page_input",
    "view.theme",
    "view.theme.system",
    "view.theme.light",
    "view.theme.dark",
    "comment.list",
    "comment.note",
    "comment.freetext",
    "comment.highlight",
    "comment.underline",
    "comment.strikeout",
    "comment.squiggly",
    "comment.ink",
    "comment.line",
    "comment.arrow",
    "comment.square",
    "comment.circle",
    "comment.polygon",
    "comment.polyline",
    "comment.cloud",
    "comment.callout",
    "comment.caret",
    "comment.replace",
    "comment.eraser",
    "comment.hide_all",
    // Makes a new tab from the comments; nothing leaves the page.
    "comment.summarize",
    "form.fields",
    "form.clear",
    "sign.panel",
    "sign.validate",
    "help.shortcuts",
    "help.about",
];

/// Commands only a builder may run that a viewer's policy can turn on: editing the document
/// itself, in the kinds the engine can open for a viewer (see [`EDIT_CMDS`]), plus Fill & Sign and
/// what only reads or marks. Anything else is [`BUILDER_ONLY`].
pub(crate) const BUILDER: &[&str] = &[
    // Putting a file into the document is an edit, not a way out of it.
    "comment.attach",
    "page.combine",
    "page.insert",
    "page.replace",
    "edit.image",
    "form.add.image",
    "doc.compare",
    "sign.fill.text",
    "sign.fill.check",
    "sign.fill.cross",
    "sign.fill.dot",
    "sign.fill.line",
    "sign.fill.date",
    "sign.fill.signature",
    "sign.fill.initials",
    "measure.distance",
    "measure.perimeter",
    "measure.area",
    "measure.scale",
    "measure.info",
    "measure.snap",
    "page.copy",
    "page.cut",
    "page.paste",
    "file.properties",
    "edit.column_select",
    "edit.snapshot",
    "comment.stamp",
    "edit.text",
    "edit.edit_text",
    "edit.link",
    "edit.links_from_urls",
    "edit.remove_links",
    "redact.mark",
    "redact.pages",
    "redact.search",
    "redact.properties",
    "sign.fill.signature.change",
    "sign.fill.signature.remove",
    "sign.fill.initials.remove",
    "sign.fill.initials.change",
    "a11y.check",
    "a11y.find_untagged",
    "a11y.report",
    "a11y.reading_options",
    "a11y.tags",
    "page.organize",
    "page.rotate",
    "page.rotate_ccw",
    "page.delete",
    "page.insert_blank",
    "page.rotate_dialog",
    "page.duplicate",
    "page.reverse",
    "page.crop",
    "page.boxes",
    "page.extract",
    "page.number",
];

/// Commands only a builder may run, and no policy gives a viewer: the engine refuses their edits
/// to a viewer (form building, redaction, protection, watermarks, bookmarks, digital signing,
/// OCR, importing data), so turning one on would show a command that only ever fails.
pub(crate) const BUILDER_ONLY: &[&str] = &[
    "comment.import",
    "form.import_data",
    "form.merge_data",
    "comment.flatten",
    "form.flatten",
    "form.detect",
    "form.prepare",
    "form.tab_order.row",
    "form.tab_order.column",
    "form.tab_order.structure",
    "form.field.properties",
    "form.add.text",
    "form.add.checkbox",
    "form.add.radio",
    "form.add.combo",
    "form.add.list",
    "form.add.button",
    "form.add.date",
    "form.add.signature",
    "standards.pdfa",
    "edit.bates",
    "redact.apply",
    "redact.clear",
    "protect.remove_hidden",
    "redact.sanitize",
    "optimize.reduce",
    "optimize.advanced",
    "ocr.recognize",
    "a11y.autotag",
    "a11y.alt_text",
    "a11y.autotag_fields",
    "edit.header_footer",
    "edit.header_footer.update",
    "edit.header_footer.remove",
    "edit.watermark",
    "edit.watermark.update",
    "edit.watermark.remove",
    "edit.background",
    "edit.background.update",
    "edit.background.remove",
    "bookmark.add",
    "bookmark.from_structure",
];

/// Commands no policy can turn on: they open the user's files, start a new document, close or
/// revert the one the host gave (the parent's file could be overwritten with an empty or old
/// one), keep a document in the browser, run scripts, or change its security or signatures.
// Read by the drift test only: a command in no list is locked anyway.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const LOCKED: &[&str] = &[
    "file.open",
    "file.open_recent",
    "file.clear_recent",
    "file.pin_folder",
    "file.close",
    "file.close_all",
    "file.revert",
    "create.blank",
    "create.file",
    "create.multiple",
    "create.multiple_separate",
    "create.images",
    "create.clipboard",
    "tools.js_console",
    "tools.document_js",
    // A document's security and digital signatures are not the builder's to change either:
    // PPM keeps the file as the author made it. Fill & Sign stays on.
    "protect.password",
    "protect.remove",
    "protect.unlock",
    "protect.properties",
    "sign.digital",
    "sign.certify",
    "sign.certify_invisible",
];

/// The commands behind a digital signature (a signing rectangle, a signature field, an
/// invisible signature). Signing is no edit, so the work itself checks them.
pub(crate) const SIGN_CMDS: &[&str] = &["sign.digital", "sign.certify", "sign.certify_invisible"];

/// Commands that are off in every host build until the host's policy turns them on: they save
/// or export to the user's disk, print, or reach the web.
// Read by the drift test only.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const OFF: &[&str] = &[
    "file.save_as",
    "measure.export",
    "print.dialog",
    "comment.export",
    "form.export_data",
    "actions.wizard",
    "actions.distribution",
    "actions.optimize_scans",
    "export.image",
    "export.text",
    "export.docx",
    "export.pptx",
    "export.html",
    "export.rtf",
    "export.all_images",
    "ocr.enhance_camera",
    "ocr.recognize_batch",
    "page.split",
    "help.discord",
    "help.app_page",
    "help.github",
    "help.website",
    "help.check_updates",
];

/// The commands that reach the user's disk (save, export, download, a folder to write to).
/// Turning any of them on lets the platform functions behind them work.
// Read by the native file pickers only.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) const EXPORT_CMDS: &[&str] = &[
    "file.save_as",
    "measure.export",
    "comment.export",
    "form.export_data",
    "actions.wizard",
    "actions.distribution",
    "actions.optimize_scans",
    "export.image",
    "export.text",
    "export.docx",
    "export.pptx",
    "export.html",
    "export.rtf",
    "export.all_images",
    "ocr.enhance_camera",
    "ocr.recognize_batch",
    "page.split",
];

/// The Help menu's commands that open a web page (a document's links are [`DOCUMENT_LINKS`]).
#[cfg(test)]
pub(crate) const LINK_CMDS: &[&str] = &["help.discord", "help.app_page", "help.github", "help.website", "help.check_updates"];

/// The viewer-off commands each kind of edit comes from. A viewer's policy turning one of them on
/// opens its kind in the engine (see [`EditClass`]).
pub(crate) const EDIT_CMDS: &[(EditClass, &[&str])] = &[
    (
        EditClass::Page,
        &[
            "page.copy",
            "page.cut",
            "page.paste",
            "page.organize",
            "page.rotate",
            "page.rotate_ccw",
            "page.delete",
            "page.insert_blank",
            "page.rotate_dialog",
            "page.duplicate",
            "page.reverse",
            "page.crop",
            "page.boxes",
            "page.extract",
            "page.number",
            "page.combine",
            "page.insert",
            "page.replace",
        ],
    ),
    (EditClass::Content, &["edit.text", "edit.edit_text", "edit.link", "edit.links_from_urls", "edit.remove_links", "edit.image", "form.add.image"]),
    (EditClass::Measure, &["measure.distance", "measure.perimeter", "measure.area", "measure.scale", "measure.info", "measure.snap"]),
];

/// The commands an interface edit comes from. A locked build applies a page or content edit only
/// when one of them is on, so a screen that offers more than its command (the page grid's delete,
/// move and duplicate, a drag, a key) cannot do what the administrator turned off. `None`: the
/// edit isn't one of these kinds, or has no single owner, and the engine's own limit decides.
pub(crate) fn edit_commands(edit: &pdfcraft_engine::Edit) -> Option<&'static [&'static str]> {
    use pdfcraft_engine::Edit as E;
    Some(match edit {
        E::RotatePages { .. } => &["page.rotate", "page.rotate_ccw", "page.rotate_dialog"],
        E::DeletePages { .. } => &["page.delete", "page.cut"],
        E::MovePages { .. } => &["page.organize"],
        E::ReversePages { .. } => &["page.reverse"],
        E::InsertBlankPage { .. } => &["page.insert_blank"],
        E::DuplicatePages { .. } => &["page.duplicate", "page.paste"],
        E::ReplacePages { .. } => &["page.replace"],
        E::SetPageBox { .. } => &["page.crop", "page.boxes"],
        E::InsertPagesFrom { .. } => &["page.insert", "page.paste", "page.combine"],
        E::NumberPages { .. } => &["page.number"],
        E::Protect(_) => &["protect.password"],
        E::RemoveProtection => &["protect.remove"],
        // Text, pictures and links each have their own commands: turning one on opens its own edits only.
        E::EditTextLine { .. } | E::EditTextBlock { .. } | E::AddText { .. } | E::RegisterTextFont { .. } => &["edit.text", "edit.edit_text"],
        E::EditPageImage { .. } => &["edit.image"],
        E::AddImage { .. } | E::ReplaceImage { .. } => &["edit.image", "form.add.image"],
        E::AddLink { .. } | E::SetLink { .. } | E::AddLinks { .. } => &["edit.link", "edit.links_from_urls"],
        E::DeleteLink { .. } | E::RemoveLinks { .. } => &["edit.link", "edit.remove_links"],
        // MoveObjects, UpdateContent and DeleteContent name an object, so the kind is found from
        // the document: see `PdfCraftApp::host_edit_allowed`.
        _ => return None,
    })
}

/// A setting the administrator can turn on that is no menu command: it has an id, a label and a
/// default, and the interface asks [`PdfCraftApp::host_allows`] about it where the thing happens.
pub(crate) struct PolicyOnly {
    pub id: &'static str,
    pub label: &'static str,
    pub label_ko: &'static str,
}

/// Off for viewers and builders alike until the policy turns them on.
pub(crate) const POLICY_ONLY: &[PolicyOnly] =
    &[PolicyOnly { id: DOCUMENT_LINKS, label: "Open document links", label_ko: "문서 안 링크 열기" }];

/// Links inside a document (a link annotation, a button's address, a script's `app.launchURL`).
/// Not tied to the Help menu's links.
pub(crate) const DOCUMENT_LINKS: &str = "link.document";

/// How a command stands by default in a host build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Grade {
    /// No policy turns it on.
    Locked,
    /// Off until the policy turns it on.
    Off,
    /// On until the policy turns it off.
    On,
}

impl Grade {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Grade::Locked => "locked",
            Grade::Off => "off",
            Grade::On => "on",
        }
    }
}

/// Commands the admin screen (`ppm/commands.json`) lists as on for both screens while the editor
/// keeps its own grade. The host runs them from a panel of its own (export to XFDF, import) and
/// reads the policy key as that panel's switch, so "on" by default lets turning one off be saved
/// as `false`. The editor's own menu item and its work stay as [`grade`] says: the export leaves
/// the page only when the policy turns it on, and a viewer is never offered the import the engine
/// refuses it.
pub(crate) const LISTED_ON: &[&str] = &["comment.export", "comment.import"];

/// The grade `ppm/commands.json` shows for `id`: [`grade`], except [`LISTED_ON`].
pub(crate) fn listed_grade(id: &str, scope: EditScope) -> Grade {
    if LISTED_ON.contains(&id) { Grade::On } else { grade(id, scope) }
}

/// The grade of `id` for documents of `scope`. A command in no list is locked.
pub(crate) fn grade(id: &str, scope: EditScope) -> Grade {
    if VIEWER.contains(&id) {
        Grade::On
    } else if BUILDER.contains(&id) {
        if scope == EditScope::All { Grade::On } else { Grade::Off }
    } else if BUILDER_ONLY.contains(&id) {
        if scope == EditScope::All { Grade::On } else { Grade::Locked }
    } else if OFF.contains(&id) || POLICY_ONLY.iter().any(|p| p.id == id) {
        Grade::Off
    } else {
        Grade::Locked
    }
}

/// Whether the host's policy `overrides` leave `id` on, for a document of `scope`.
pub(crate) fn enabled(id: &str, scope: EditScope, overrides: &[(String, bool)]) -> bool {
    match grade(id, scope) {
        Grade::Locked => false,
        g => overrides.binary_search_by(|(k, _)| k.as_str().cmp(id)).map_or(g == Grade::On, |i| overrides[i].1),
    }
}

/// The commands whose files may leave the page (a download, a save to disk); a download is told
/// which of them it is for ([`downloads_allow`]).
pub(crate) const DOWNLOAD_CMDS: &[&str] = &[
    "file.save_as",
    "print.dialog",
    "page.split",
    "measure.export",
    "comment.export",
    "form.export_data",
    "actions.wizard",
    "actions.distribution",
    "actions.optimize_scans",
    "export.image",
    "export.text",
    "export.docx",
    "export.pptx",
    "export.html",
    "export.rtf",
    "export.all_images",
    "ocr.enhance_camera",
    "ocr.recognize_batch",
];

/// Which of [`DOWNLOAD_CMDS`] the document being shown has on. Platform code that cannot reach
/// the app reads it.
static DOWNLOADS_ALLOWED: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn set_downloads_allowed(allowed: Vec<&'static str>) {
    if let Ok(mut now) = DOWNLOADS_ALLOWED.lock() {
        *now = allowed;
    }
}

/// Whether a file for one of the commands `cmds` may leave: any of them is on.
// Read by the web build's download only.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn downloads_allow(cmds: &[&str]) -> bool {
    DOWNLOADS_ALLOWED.lock().is_ok_and(|now| any_listed(&now, cmds))
}

fn any_listed(on: &[&str], cmds: &[&str]) -> bool {
    cmds.iter().any(|c| on.contains(c))
}

/// Whether work of `class` may be done on a document with `own`: a builder's always, a viewer's
/// when its policy opened that kind of edit.
pub(crate) fn scope_allows(own: &Ownership, class: EditClass) -> bool {
    own.scope == EditScope::All || own.allow.has(class)
}

/// `own` with the host's `policy.overrides` applied: the commands it names (unknown ids and
/// anything not true or false are dropped by the caller or here), and for a viewer the edit
/// kinds its turned-on commands open. A missing or malformed policy is no overrides.
pub fn with_policy(mut own: Ownership, overrides: Vec<(String, bool)>) -> Ownership {
    let mut known: Vec<(String, bool)> = Vec::new();
    for (id, on) in overrides {
        if COMMANDS.iter().any(|c| c.id == id) || POLICY_ONLY.iter().any(|p| p.id == id) {
            known.retain(|(k, _)| *k != id);
            known.push((id, on));
        }
    }
    known.sort();
    own.allow = EditClasses::default();
    if own.scope == EditScope::Viewer {
        for (class, ids) in EDIT_CMDS {
            if ids.iter().any(|id| grade(id, EditScope::Viewer) == Grade::Off && enabled(id, EditScope::Viewer, &known)) {
                own.allow = own.allow.with(*class);
            }
        }
    }
    own.overrides = known;
    own
}

/// The list of commands the admin screen shows (`ppm/commands.json`): id, the label the app
/// shows (English: the app has no Korean catalog), the top-level menu if any, and the grade for
/// a viewer's and a builder's documents. Built from the engine's command table, and a test holds
/// the checked-in file to it.
pub fn commands_manifest() -> String {
    // The Korean catalogue is the one source of every label the admin screen shows in Korean.
    let ko = crate::i18n::Lang::from_code("ko").unwrap_or(crate::i18n::Lang::EN);
    let commands: Vec<serde_json::Value> = COMMANDS
        .iter()
        .map(|c| {
            serde_json::json!({
                "id": c.id,
                "label": c.label,
                "labelKo": crate::i18n::tr(ko, c.label),
                "location": c.menu.map(|m| vec![m]).unwrap_or_default(),
                "grades": {
                    "viewer": listed_grade(c.id, EditScope::Viewer).name(),
                    "builder": listed_grade(c.id, EditScope::All).name(),
                },
            })
        })
        .chain(POLICY_ONLY.iter().map(|p| {
            serde_json::json!({
                "id": p.id,
                "label": p.label,
                "labelKo": p.label_ko,
                "location": Vec::<&str>::new(),
                "grades": { "viewer": listed_grade(p.id, EditScope::Viewer).name(), "builder": listed_grade(p.id, EditScope::All).name() },
            })
        }))
        .collect();
    let mut out = serde_json::to_string_pretty(&serde_json::json!({ "app": "pdf", "schema": 1, "commands": commands })).unwrap_or_default();
    out.push('\n');
    out
}

/// The rules of a document the host opened without naming any: a viewer's, the narrowest.
pub(crate) fn viewer_ownership() -> pdfcraft_engine::Ownership {
    pdfcraft_engine::Ownership { scope: EditScope::Viewer, ..Default::default() }
}

/// Shown by [`open_in_ppm_screen`]. As [`HOST_OFF`], not a `tl!` literal.
pub(crate) const OPEN_IN_PPM: &str = "Open this in PPM";

/// The page every host build shows, and nothing else, when no embedding page is connected.
pub(crate) fn open_in_ppm_screen(ui: &mut egui::Ui) {
    egui::CentralPanel::default().show(ui, |ui| {
        ui.centered_and_justified(|ui| {
            ui.label(egui::RichText::new(crate::i18n::t(OPEN_IN_PPM)).size(22.0));
        });
    });
}

use crate::PdfCraftApp;

/// What a refused action says. Not a `tl!` literal, so the 23 other catalogs need no entry for a
/// text only a host build shows; the host's languages (Korean and Japanese) have it.
pub(crate) const HOST_OFF: &str = "The administrator has turned this off.";

/// [`HOST_OFF`] in the current language.
pub(crate) fn host_off_text() -> &'static str {
    crate::i18n::t(HOST_OFF)
}

impl PdfCraftApp {
    pub(crate) fn notify_host_off(&mut self) {
        self.notify(host_off_text().to_string());
    }

    /// This build is made for an embedding page (see [`HOST_LOCK`]).
    pub fn host_locked(&self) -> bool {
        self.host_lock
    }

    /// Whether the top tab strip is drawn. A host build shows its one document without it (the
    /// host picks the document; Discord, help and theme do not belong on its screen). With more
    /// than one tab, an attachment or the combine tab, the strip stays: it is the way back to the
    /// other document, and file.close is locked there; it then holds the tabs alone (chrome::tab_strip leaves Home, Open, theme, help and Discord out of a host build). A window that draws its own frame needs the
    /// strip for the window buttons.
    pub(crate) fn tab_strip_shown(&self) -> bool {
        !self.host_lock || self.views.len() > 1 || self.combine_tab.open || self.draws_window_frame()
    }

    /// The scope of the active document; a viewer's when there is none.
    fn host_scope(&self) -> EditScope {
        self.active_ids().and_then(|(_, id)| self.session.get(id)).map_or(EditScope::Viewer, |d| d.ownership().scope)
    }

    /// Whether every open document's policy has `id` on (the active document's, with none open).
    /// For what can't tell which document asked: a download, a link from a script.
    pub(crate) fn host_allows_in_all_documents(&self, id: &str) -> bool {
        if !self.host_lock {
            return true;
        }
        let mut docs = self.views.iter().filter_map(|v| self.session.get(v.id)).map(|d| d.ownership()).peekable();
        if docs.peek().is_none() {
            return enabled(id, EditScope::Viewer, &[]);
        }
        docs.all(|o| enabled(id, o.scope, &o.overrides))
    }

    /// The downloads every open document's policy allows. A file may be asked for by a task that
    /// finishes after the user went to another tab, and a download can't tell which document it
    /// came from, so one document's policy never opens what another's keeps shut.
    pub(crate) fn host_downloads_allowed(&self) -> Vec<&'static str> {
        DOWNLOAD_CMDS.iter().copied().filter(|id| self.host_allows_in_all_documents(id)).collect()
    }

    /// Whether the commands behind `edit` (and each edit inside a `Batch`) are on. An edit that
    /// names an object (move, change, delete) is judged by the object's kind, text or picture; one
    /// whose kind can't be found is refused.
    pub(crate) fn host_edit_allowed(&self, edit: &pdfcraft_engine::Edit) -> bool {
        use pdfcraft_engine::{Edit, ObjectKind};
        const TEXT: &[&str] = &["edit.text", "edit.edit_text"];
        const PICTURE: &[&str] = &["edit.image"];
        let added_kind = |page: usize, index: usize| {
            let doc = self.active_ids().and_then(|(_, id)| self.session.get(id))?;
            match &doc.added().iter().filter(|a| a.page == page).nth(index)?.content {
                pdfcraft_engine::AddedContent::Text(_) => Some(TEXT),
                pdfcraft_engine::AddedContent::Image(_) => Some(PICTURE),
            }
        };
        let judged = |cmds: Option<&[&str]>| cmds.is_some_and(|c| self.host_any(c));
        match edit {
            Edit::Batch { edits, .. } => edits.iter().all(|e| self.host_edit_allowed(e)),
            Edit::MoveObjects { page, objects, .. } => objects.iter().all(|o| {
                judged(match o.kind {
                    ObjectKind::Text => Some(TEXT),
                    ObjectKind::Image => Some(PICTURE),
                    ObjectKind::Added => added_kind(*page, o.index),
                })
            }),
            Edit::UpdateContent { content, .. } => judged(Some(match content {
                pdfcraft_engine::AddedContent::Text(_) => TEXT,
                pdfcraft_engine::AddedContent::Image(_) => PICTURE,
            })),
            Edit::DeleteContent { page, index } => judged(added_kind(*page, *index)),
            e => crate::host_lock::edit_commands(e).is_none_or(|cmds| self.host_any(cmds)),
        }
    }

    /// The active document's scope and policy; a viewer's with no policy when there is none.
    fn host_rules(&self) -> (EditScope, &[(String, bool)]) {
        match self.active_ids().and_then(|(_, id)| self.session.get(id)) {
            Some(d) => (d.ownership().scope, &d.ownership().overrides),
            None => (EditScope::Viewer, &[]),
        }
    }

    /// A locked build showing a viewer's document (or none): the interface offers comments and
    /// looking around, and hides the tools that edit the document itself. A policy that opens
    /// pages, content or measuring to the viewer brings the tool panels back.
    pub(crate) fn host_viewer(&self) -> bool {
        self.host_lock && self.host_scope() == EditScope::Viewer && !self.host_tools_open()
    }

    /// Whether any command a viewer starts without (those of [`BUILDER`] and [`BUILDER_ONLY`]) is
    /// on: only then do the Tools panel and the workspace tabs come back. Always true without the lock.
    pub(crate) fn host_tools_open(&self) -> bool {
        !self.host_lock || BUILDER.iter().chain(BUILDER_ONLY).any(|id| self.host_allows(id))
    }

    /// Whether the host's policy turned off, by name, at least one command of `group` and every
    /// other command is either turned off by name too or locked by its grade (a locked command
    /// never runs, so it needs no name). Only the policy's own words count: with no command named
    /// off, as under the default policy, no group is turned off and every group is listed as before.
    pub(crate) fn host_group_turned_off(&self, group: &pdfcraft_engine::catalog::ToolGroup) -> bool {
        if !self.host_lock {
            return false;
        }
        let scope = self.host_rules().0;
        let items = || group.sections.iter().flat_map(|s| s.items);
        items().any(|i| self.host_policy_turned_off(i.command))
            && items().all(|i| self.host_policy_turned_off(i.command) || grade(i.command, scope) == Grade::Locked)
    }

    /// Whether a tool group has a command that may run, so it is worth a row in the Tools panel.
    pub(crate) fn host_group_shown(&self, group: &pdfcraft_engine::catalog::ToolGroup) -> bool {
        group.sections.iter().flat_map(|s| s.items).any(|i| self.host_allows(i.command))
    }

    /// Whether the workspace tab of `mode` is offered: the tabs that open the Tools panel need
    /// some tool on, Edit, Convert and E-Sign need a command of their own tool group.
    pub(crate) fn host_mode_shown(&self, mode: crate::Mode) -> bool {
        use crate::Mode;
        let group = |id: &str| pdfcraft_engine::catalog::TOOL_GROUPS.iter().find(|g| g.id == id).is_some_and(|g| self.host_group_shown(g));
        if !self.host_lock {
            return true;
        }
        match mode {
            Mode::AllTools | Mode::Read => self.host_tools_open(),
            Mode::Edit => group("edit"),
            Mode::Convert => group("export"),
            Mode::Sign => group("fill_sign"),
        }
    }

    /// Whether the host lock and the host's policy let command `id` run now, and show where it
    /// has a button. Always true without the lock.
    pub(crate) fn host_allows(&self, id: &str) -> bool {
        // The page keeps the annotations itself (`annotSync`): the file isn't saved from here.
        if matches!(id, "file.save" | "file.save_as") && self.active_shares_annotations() {
            return false;
        }
        if !self.host_lock {
            return true;
        }
        let (scope, overrides) = self.host_rules();
        enabled(id, scope, overrides)
    }

    /// Whether the host's policy turned `id` off by name. Unlike [`Self::host_allows`] this ignores
    /// the grade: a command a viewer does not start with is not "turned off" until the host says so.
    pub(crate) fn host_policy_turned_off(&self, id: &str) -> bool {
        let overrides = self.host_rules().1;
        self.host_lock && overrides.binary_search_by(|(k, _)| k.as_str().cmp(id)).is_ok_and(|i| !overrides[i].1)
    }

    /// Whether any of `ids` is on: the platform functions behind a whole kind of command (writing
    /// files, opening links) work when one of its commands is.
    pub(crate) fn host_any(&self, ids: &[&str]) -> bool {
        !self.host_lock || ids.iter().any(|id| self.host_allows(id))
    }

    /// A locked build with no embedding page connected: it opens nothing and shows only
    /// [`open_in_ppm_screen`]. Fails closed, so a page opened on its own, without `?host=parent`
    /// or a same-origin parent, never gets a working app.
    pub(crate) fn host_missing(&self) -> bool {
        self.host_lock && self.host_save.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LinkOrigin, pickers::PickFor};
    use pdfcraft_engine::Ownership;
    use pdfcraft_engine::commands::COMMANDS;

    /// One blank page.
    fn pdf() -> Vec<u8> {
        build(&[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
            "<< /Type /Page /Parent 2 0 R >>".into(),
        ])
    }

    /// A one-page file with another PDF attached.
    fn pdf_with_attachment() -> Vec<u8> {
        let inner = String::from_utf8(pdf()).unwrap();
        build(&[
            "<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(in.pdf) 4 0 R] >> >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
            "<< /Type /Page /Parent 2 0 R >>".into(),
            "<< /Type /Filespec /F (in.pdf) /UF (in.pdf) /EF << /F 5 0 R /UF 5 0 R >> >>".into(),
            format!("<< /Type /EmbeddedFile /Subtype /application#2Fpdf /Length {} >>\nstream\n{inner}\nendstream", inner.len()),
        ])
    }

    fn build(objs: &[String]) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    fn locked() -> PdfCraftApp {
        let mut app = PdfCraftApp::new();
        app.host_lock = true;
        app
    }

    /// The host's language is shown and not saved, and no saved language takes its place; a build that is
    /// not for a host does not take one.
    #[test]
    fn the_host_chooses_the_language_and_it_is_not_saved() {
        let mut app = locked();
        let before = app.persist();
        for (tag, want) in [(Some("ja-JP"), "ja"), (Some("en"), "en"), (None, "ko"), (Some("fr"), "ko")] {
            app.set_host_language(tag);
            assert_eq!(app.ui_language().code(), want, "{tag:?}");
            assert_eq!(app.persist(), before, "{tag:?}");
        }
        app.set_host_language(Some("en"));
        app.restore(r#"{"language":"ja"}"#);
        assert_eq!(app.ui_language().code(), "en");
        let mut upstream = PdfCraftApp::new();
        upstream.host_lock = false;
        upstream.set_option("language", "de").unwrap();
        upstream.set_host_language(Some("ja"));
        assert_eq!(upstream.ui_language().code(), "de");
    }

    /// A host build in Korean showing a one-page file in a window of `size`.
    fn menu_harness(size: egui::Vec2) -> egui_kittest::Harness<'static, PdfCraftApp> {
        let mut app = locked();
        app.set_host_language(Some("ko"));
        app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
        app.recent = (0..3).map(|i| crate::RecentFile { name: format!("recent {i}.pdf"), path: format!("/tmp/recent {i}.pdf"), pages: 1, size: 1 }).collect();
        let mut h = egui_kittest::Harness::builder().with_size(size).build_eframe(move |_| app);
        h.run_steps(2);
        h.state_mut().open_bytes("a.pdf", None, pdf()).unwrap();
        h.run_steps(6);
        h
    }

    /// Point at the menu item `label` and let its submenu open.
    fn point_at(h: &mut egui_kittest::Harness<'static, PdfCraftApp>, label: &str) {
        use egui_kittest::kittest::Queryable;
        let at = h.get_by_label(&format!("{label} ⏵")).rect().center();
        h.hover_at(at);
        h.run_steps(6);
    }

    /// The menus open now (their frames), the top menu first.
    fn open_menus(h: &egui_kittest::Harness<'static, PdfCraftApp>) -> Vec<egui::Rect> {
        h.ctx.memory(|m| {
            let shown = m.layer_ids().filter(|l| l.order == egui::Order::Foreground && m.areas().is_visible(l));
            shown.filter_map(|l| m.area_rect(l.id)).collect()
        })
    }

    /// In a window too short for the View menu, the menu stays inside the window and scrolls to its
    /// last items, whose submenus open inside the window and work. The page under it does not scroll.
    #[test]
    fn a_menu_taller_than_the_window_scrolls_to_its_last_item() {
        use egui_kittest::kittest::Queryable;
        let size = egui::vec2(900.0, 640.0);
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut h = menu_harness(size);
        h.get_by_label("메뉴").click();
        h.run_steps(6);
        point_at(&mut h, "보기");
        let menus = open_menus(&h);
        assert!(menus.len() == 2 && menus.iter().all(|r| window.contains_rect(*r)), "{menus:?}");
        let view_menu = menus[1];
        let last = |h: &egui_kittest::Harness<'static, PdfCraftApp>| h.get_by_label("측면 패널 ⏵").rect();
        assert!(!window.contains_rect(last(&h)), "the last item starts below the window");
        let page = h.state().views[0].view_y;
        h.hover_at(view_menu.center());
        h.run_steps(2);
        for _ in 0..30 {
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -60.0),
                phase: egui::TouchPhase::Move,
                modifiers: Default::default(),
            });
            h.run_steps(1);
        }
        h.run_steps(20);
        assert!(view_menu.contains_rect(last(&h)), "{:?} in {view_menu:?}", last(&h));
        assert_eq!(h.state().views[0].view_y, page);
        // The side rail has a button of the same name further right.
        let in_submenu = |h: &egui_kittest::Harness<'static, PdfCraftApp>, item: &str| {
            let at = h.query_all_by_label(item).map(|n| n.rect().center());
            at.min_by(|a, b| a.x.total_cmp(&b.x)).unwrap()
        };
        // Its submenu, and the one above it, open whole; a click there does what it says.
        for (label, item) in [("화면 테마", "진한 회색"), ("측면 패널", "책갈피")] {
            point_at(&mut h, label);
            let menus = open_menus(&h);
            assert!(menus.len() >= 3 && menus.iter().all(|r| window.contains_rect(*r)), "{label}: {menus:?}");
            assert!(menus.iter().any(|r| r.left() >= view_menu.right() && r.contains(in_submenu(&h, item))), "{label}: {menus:?}");
        }
        assert_ne!(h.state().right, Some(crate::RightPanel::Bookmarks));
        let at = in_submenu(&h, "책갈피");
        h.hover_at(at);
        h.run_steps(2);
        h.drag_at(at);
        h.run_steps(1);
        h.drop_at(at);
        h.run_steps(4);
        assert_eq!(h.state().right, Some(crate::RightPanel::Bookmarks));

        // Moving to the last item with the keyboard scrolls to it as well.
        let mut h = menu_harness(size);
        h.get_by_label("메뉴").click();
        h.run_steps(6);
        point_at(&mut h, "보기");
        h.get_by_label("측면 패널 ⏵").focus();
        h.run_steps(30);
        assert!(view_menu.contains_rect(last(&h)), "{:?} in {view_menu:?}", last(&h));

        // A window it fits in: the menu opens beside its button, as tall as its items.
        let mut h = menu_harness(egui::vec2(1440.0, 900.0));
        h.get_by_label("메뉴").click();
        h.run_steps(6);
        point_at(&mut h, "보기");
        let menu = open_menus(&h)[1];
        assert!(menu.height() > size.y && menu.contains_rect(last(&h)), "{menu:?}");
    }

    type MenuHarness = egui_kittest::Harness<'static, PdfCraftApp>;

    /// Press and let go at once, without moving.
    fn short_click(h: &mut MenuHarness, at: egui::Pos2) {
        h.hover_at(at);
        h.run_steps(2);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
            h.run_steps(1);
        }
        h.run_steps(4);
    }

    /// The scroll bar of the open menu `menu`, at its right edge (panels under the menu have theirs).
    fn menu_bar(h: &MenuHarness, menu: egui::Rect) -> Option<egui::Rect> {
        use egui_kittest::kittest::{By, Queryable};
        h.query_all(By::new().role(egui::accesskit::Role::ScrollBar))
            .map(|n| n.rect())
            .find(|r| menu.contains(r.center()) && r.right() > menu.right() - 14.0 && r.height() > menu.height() * 0.9)
    }

    /// The item of the open menu `menu` whose text (in English) starts with `label`. Its shortcut follows.
    fn menu_entry(h: &MenuHarness, menu: egui::Rect, label: &str) -> egui::Rect {
        use egui_kittest::kittest::{NodeT, Queryable};
        let text = crate::i18n::t(label);
        let found = h.query_all_by_label_contains(text).filter(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with(text)));
        found.map(|n| n.rect()).find(|r| menu.contains(r.center())).unwrap_or_else(|| panic!("no {label} ({text}) in {menu:?}"))
    }

    fn open_view_menu(h: &mut MenuHarness) -> egui::Rect {
        use egui_kittest::kittest::Queryable;
        h.get_by_label("메뉴").click();
        h.run_steps(6);
        point_at(h, "보기");
        open_menus(h)[1]
    }

    fn wheel(h: &mut MenuHarness, down: f32) {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -down),
            phase: egui::TouchPhase::Move,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }

    /// A short click on the scroll bar of a menu scrolls it; it closed the menu.
    #[test]
    fn a_click_on_a_menus_scroll_bar_keeps_it_open() {
        use egui_kittest::kittest::Queryable;
        let size = egui::vec2(900.0, 640.0);
        let mut h = menu_harness(size);
        let menu = open_view_menu(&mut h);
        let bar = menu_bar(&h, menu).expect("a scroll bar");
        let last = |h: &MenuHarness| h.get_by_label("측면 패널 ⏵").rect();
        let before = last(&h);
        assert!(before.bottom() > menu.bottom());
        short_click(&mut h, egui::pos2(bar.center().x, bar.bottom() - 60.0));
        assert!(open_menus(&h).contains(&menu), "the bar closes the menu");
        assert!(last(&h).top() < before.top(), "the click scrolls");
        // Outside, a click still closes it.
        short_click(&mut h, egui::pos2(size.x - 200.0, size.y / 2.0));
        assert!(!menu_is_open(&h), "a click outside leaves it open");

        // The side rail's menu.
        let size = egui::vec2(900.0, 330.0);
        let mut h = menu_harness(size);
        let layout = crate::i18n::t(h.state().views[0].layout.label()).to_string();
        let button = crate::i18n::fmt(crate::i18n::t("Page display: {layout}"), &[("layout", &layout)]);
        h.get_by_label(&button).click();
        h.run_steps(6);
        let menu = *open_menus(&h).iter().max_by(|a, b| a.height().total_cmp(&b.height())).unwrap();
        assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(menu), "{menu:?}");
        let bar = menu_bar(&h, menu).expect("a scroll bar");
        short_click(&mut h, egui::pos2(bar.center().x, bar.bottom() - 4.0));
        assert!(open_menus(&h).contains(&menu), "the bar closes the rail's menu");
        let last = menu_entry(&h, menu, "Show cover page in two-page view");
        assert!(menu.contains_rect(last), "{last:?} in {menu:?}");
        for _ in 0..10 {
            wheel(&mut h, -60.0);
        }
        h.run_steps(20);
        let at = menu_entry(&h, menu, "Actual size").center();
        short_click(&mut h, at);
        assert!(!open_menus(&h).contains(&menu), "an item leaves the rail's menu open");
        assert_eq!(h.state().views[0].zoom, 1.0);
    }

    fn menu_is_open(h: &MenuHarness) -> bool {
        use egui_kittest::kittest::Queryable;
        h.query_by_label("보기 ⏵").is_some()
    }

    fn press(h: &mut MenuHarness, key: egui::Key) {
        h.key_press(key);
        h.run_steps(3);
    }

    /// A click on a menu's scroll bar leaves nothing with the keyboard. The keys typed then are not the
    /// document's while the menu is open: Delete deleted the comment selected under it. They are again
    /// once it is closed.
    #[test]
    fn keys_typed_with_a_menu_open_leave_the_document_alone() {
        use egui_kittest::kittest::Queryable;
        use pdfcraft_engine::{Edit, NewAnnotation, NoteIcon, Shape, Style};
        let comments = |h: &MenuHarness| h.state().session.get(h.state().views[0].id).unwrap().info.annotations.len();
        let mut wrong = Vec::new();
        for menu_name in ["view", "filter"] {
            for (key, modifiers) in [
                (egui::Key::Delete, egui::Modifiers::NONE),
                (egui::Key::Backspace, egui::Modifiers::NONE),
                (egui::Key::Delete, egui::Modifiers::COMMAND),
                (egui::Key::Backspace, egui::Modifiers::COMMAND),
            ] {
                let mut h = menu_harness(egui::vec2(1200.0, 520.0));
                for i in 0..12 {
                    let shape = Shape::Note { at: [20.0 + f64::from(i) * 10.0, 50.0], icon: NoteIcon::Comment };
                    let note = NewAnnotation { page: 0, shape, style: Style::default(), contents: "n".into(), author: format!("Author {i:02}") };
                    assert!(h.state_mut().apply_edit(Edit::AddAnnotation(note)));
                }
                let menu = if menu_name == "view" {
                    open_view_menu(&mut h)
                } else {
                    h.state_mut().choose_right_panel(Some(crate::RightPanel::Comments));
                    h.run_steps(6);
                    h.get_by_label(crate::i18n::t("Filter comments")).click();
                    h.run_steps(6);
                    open_menus(&h)[0]
                };
                h.state_mut().views[0].comments.selected = Some((0, 0));
                let bar = menu_bar(&h, menu).expect("a scroll bar");
                short_click(&mut h, egui::pos2(bar.center().x, bar.bottom() - 60.0));
                assert!(open_menus(&h).contains(&menu), "{menu_name}: the bar closes it");
                assert!(!h.ctx.egui_wants_keyboard_input(), "{menu_name}: something has the keyboard");
                assert_eq!(h.state().views[0].comments.selected, Some((0, 0)));
                h.event(egui::Event::Text("v".into()));
                h.key_press_modifiers(modifiers, key);
                h.run_steps(3);
                if comments(&h) != 12 {
                    wrong.push((menu_name, key, modifiers));
                    continue;
                }
                assert!(open_menus(&h).contains(&menu), "{menu_name}: {key:?} closes it");
                press(&mut h, egui::Key::Tab);
                press(&mut h, egui::Key::ArrowDown);
                assert!(h.ctx.egui_wants_keyboard_input(), "{menu_name}: the keyboard still moves through it");
                if let Some(id) = h.ctx.memory(|m| m.focused()) {
                    h.ctx.memory_mut(|m| m.surrender_focus(id));
                }
                egui::Popup::close_all(&h.ctx);
                h.run_steps(4);
                h.state_mut().views[0].comments.selected = Some((0, 0));
                h.key_press_modifiers(modifiers, key);
                h.run_steps(3);
                assert_eq!(comments(&h), 11, "{menu_name}: {key:?} after the menu");
            }
        }
        assert!(wrong.is_empty(), "the document changed under {wrong:?}");
    }

    /// Enter with a menu open does not finish the line being drawn under it; once it is closed, it does.
    #[test]
    fn enter_with_a_menu_open_does_not_finish_a_drawing() {
        use crate::comments::{CommentTool, Gesture};
        let comments = |h: &MenuHarness| h.state().session.get(h.state().views[0].id).unwrap().info.annotations.len();
        let mut h = menu_harness(egui::vec2(900.0, 640.0));
        h.state_mut().quick_tool = crate::QuickTool::Comment(CommentTool::PolyLine);
        h.run_steps(2);
        let points = vec![[20.0, 20.0], [60.0, 90.0], [120.0, 40.0]];
        h.state_mut().views[0].comments.gesture = Some(Gesture::Draw { page: 0, tool: CommentTool::PolyLine, points });
        let menu = open_view_menu(&mut h);
        let bar = menu_bar(&h, menu).expect("a scroll bar");
        short_click(&mut h, egui::pos2(bar.center().x, bar.bottom() - 60.0));
        assert!(open_menus(&h).contains(&menu));
        press(&mut h, egui::Key::Enter);
        assert_eq!(comments(&h), 0, "Enter finished the drawing under the menu");
        assert!(open_menus(&h).contains(&menu));
        egui::Popup::close_all(&h.ctx);
        h.run_steps(4);
        press(&mut h, egui::Key::Enter);
        assert_eq!(comments(&h), 1, "Enter after the menu");
    }

    /// Typing in a form field ends when a menu opens, and does not come back with a click on its bar.
    #[test]
    fn typing_with_a_menu_open_does_not_reach_a_form_field() {
        let form = build(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /DA (/Helv 12 Tf 0 g) >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
            "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>".into(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [5 5 195 295] /P 3 0 R /F 4 /DA (/Helv 12 Tf 0 g) >>".into(),
        ]);
        let mut h = menu_harness(egui::vec2(900.0, 640.0));
        h.state_mut().open_bytes("form.pdf", None, form).unwrap();
        h.run_steps(8);
        let i = h.state().active.unwrap();
        let at = h.state().views[i].viewport_rect().center();
        short_click(&mut h, at);
        assert!(h.state().views[i].forms.focus.is_some(), "the click opens the field");
        h.event(egui::Event::Text("a".into()));
        h.run_steps(3);
        let menu = open_view_menu(&mut h);
        let bar = menu_bar(&h, menu).expect("a scroll bar");
        short_click(&mut h, egui::pos2(bar.center().x, bar.bottom() - 60.0));
        assert!(open_menus(&h).contains(&menu));
        h.event(egui::Event::Text("b".into()));
        h.run_steps(3);
        press(&mut h, egui::Key::Backspace);
        egui::Popup::close_all(&h.ctx);
        h.run_steps(4);
        assert!(h.state_mut().commit_form_typing());
        let doc = h.state().session.get(h.state().views[i].id).unwrap();
        assert_eq!(doc.form[0].value, ["a"]);
    }

    /// Every item of the View menu closes the menus it is in, as it did.
    #[test]
    fn an_item_of_the_view_menu_closes_it() {
        let mut h = menu_harness(egui::vec2(1440.0, 900.0));
        let mut wrong = Vec::new();
        for label in [
            "Actual size",
            "Zoom to page level",
            "Fit to width",
            "Fit to height",
            "Zoom in",
            "Zoom out",
            "Rotate view clockwise",
            "Rotate view counterclockwise",
            "Previous view",
            "Next view",
            "Two-page view",
            "Continuous scrolling",
        ] {
            h.state_mut().views[0].back = vec![0];
            h.state_mut().views[0].forward = vec![0];
            h.run_steps(2);
            let menu = open_view_menu(&mut h);
            let at = menu_entry(&h, menu, label).center();
            short_click(&mut h, at);
            if menu_is_open(&h) {
                wrong.push(label);
                egui::Popup::close_all(&h.ctx);
                h.run_steps(4);
            }
        }
        for (parent, item) in [("화면 테마", "Dark gray"), ("측면 패널", "Bookmarks")] {
            let menu = open_view_menu(&mut h);
            point_at(&mut h, parent);
            let sub = open_menus(&h).into_iter().find(|r| r.left() >= menu.right() - 1.0).expect("a submenu");
            let at = menu_entry(&h, sub, item).center();
            short_click(&mut h, at);
            if menu_is_open(&h) {
                wrong.push(item);
                egui::Popup::close_all(&h.ctx);
                h.run_steps(4);
            }
        }
        assert!(wrong.is_empty(), "left open by {wrong:?}");
    }

    /// Comments ▸ Filter has a line for every author, status and colour. In a window too short for it, it
    /// scrolls to the last one.
    #[test]
    fn the_comment_filter_menu_scrolls_in_a_short_window() {
        use egui_kittest::kittest::Queryable;
        use pdfcraft_engine::{Edit, NewAnnotation, NoteIcon, Shape, Style};
        let size = egui::vec2(1200.0, 520.0);
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut h = menu_harness(size);
        for i in 0..12 {
            let shape = Shape::Note { at: [20.0 + f64::from(i) * 10.0, 50.0], icon: NoteIcon::Comment };
            let note = NewAnnotation { page: 0, shape, style: Style::default(), contents: "n".into(), author: format!("Author {i:02}") };
            assert!(h.state_mut().apply_edit(Edit::AddAnnotation(note)));
        }
        h.state_mut().choose_right_panel(Some(crate::RightPanel::Comments));
        h.run_steps(6);
        h.get_by_label(crate::i18n::t("Filter comments")).click();
        h.run_steps(6);
        let menu = open_menus(&h)[0];
        assert!(window.contains_rect(menu), "{menu:?}");
        let bar = menu_bar(&h, menu).expect("a scroll bar");
        short_click(&mut h, egui::pos2(bar.center().x, bar.bottom() - 4.0));
        assert!(open_menus(&h).contains(&menu), "the bar closes it");
        h.hover_at(menu.center());
        for _ in 0..30 {
            wheel(&mut h, 60.0);
        }
        h.run_steps(20);
        let last = menu_entry(&h, menu, "Unchecked");
        assert!(menu.contains_rect(last), "{last:?} in {menu:?}");
        // Its items keep it open, as before: several are chosen at a time.
        short_click(&mut h, last.center());
        assert!(open_menus(&h).contains(&menu));
        assert_eq!(h.state().views[0].comments.hidden_checks, ["Unchecked"]);
    }

    /// The same edits made in Korean, English and Japanese save the same bytes and tell the host the same.
    #[test]
    fn documents_and_host_errors_do_not_follow_the_language() {
        let made = |tag: &str| {
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(|_| {
                let mut app = locked();
                app.set_host_language(Some(tag));
                app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
                app.open_bytes("a.pdf", None, pdf()).unwrap();
                app
            });
            h.run_steps(4);
            assert_eq!(crate::i18n::current().code(), tag);
            // Text boxes: the width egui measured is saved.
            for (i, text) in ["plain text", "“quoted” – … €", "§ × ÷ ± °"].into_iter().enumerate() {
                for bold in [false, true] {
                    let y = 40.0 + 40.0 * i as f64 + if bold { 20.0 } else { 0.0 };
                    let style = pdfcraft_engine::AddedText { rect: [10.0, y, 11.0, y + 14.0], bold, ..crate::content_ui::default_style() };
                    let draft = crate::content_ui::TextDraft { page: 0, index: None, rect: style.rect, text: text.into(), style, focus: true };
                    h.state_mut().views[0].content.draft = Some(draft);
                    h.run_steps(3);
                    let edit = h.state_mut().views[0].content.finish_draft(&[]).expect("the box is written");
                    assert!(h.state_mut().apply_edit(edit), "{:?}", h.state().toast);
                    h.run_steps(2);
                }
            }
            let app = h.state_mut();
            let id = app.active_ids().unwrap().1;
            app.session.set_date_format("d mmmm yyyy dddd").unwrap();
            let date = app.date_text(None);
            let labels = crate::sign_ui::appearance_labels(crate::i18n::document());
            let bytes = app.session.save_bytes(id).unwrap().as_ref().clone();
            // A text box comment in Hangul, hanja and symbols: its place, its drawing and its fonts, without
            // the id and times that differ each time.
            let comment = pdfcraft_engine::NewAnnotation {
                page: 0,
                shape: pdfcraft_engine::Shape::TextBox { rect: [10.0, 10.0, 70.0, 90.0], font_size: 12.0 },
                style: pdfcraft_engine::Style { color: [1.0, 0.0, 0.0], opacity: 1.0, width: 1.0, fill: None },
                contents: "가나 漢字、25℃ ※ 「あ」 mixed".into(),
                author: "A".into(),
            };
            assert!(app.apply_edit(pdfcraft_engine::Edit::AddAnnotation(comment)), "{:?}", app.toast);
            let saved = pdfcraft_cos::Document::open(app.session.save_bytes(id).unwrap()).unwrap();
            let (mut drawn, mut type0) = (Vec::new(), 0);
            for n in saved.object_numbers() {
                match saved.get(pdfcraft_cos::ObjRef::new(n, 0)).as_ref() {
                    pdfcraft_cos::Object::Stream(s) => drawn.push(format!("{n} {:?} {:?}", s.dict, s.decoded().unwrap())),
                    pdfcraft_cos::Object::Dict(d) if d.name(b"Type") == Some(b"Font") => {
                        type0 += usize::from(d.name(b"Subtype") == Some(b"Type0"));
                        drawn.push(format!("{n} {d:?}"));
                    }
                    pdfcraft_cos::Object::Dict(d) if d.name(b"Subtype") == Some(b"FreeText") => {
                        drawn.push(format!("{n} {:?} {:?}", d.get(b"Rect"), d.get(b"AP")));
                    }
                    _ => {}
                }
            }
            // Without the bundled faces the standard fonts draw it.
            if pdfcraft_fonts::subset::faces().len() > 1 {
                assert_eq!(type0, 2, "a Korean and a Japanese font draw it");
            }
            // What the host is told when an edit is refused.
            let mut told = Vec::new();
            let rotate = || pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 };
            app.session.sync_hold(id, pdfcraft_engine::SyncHold::Everything(tl!("this page is view-only").to_string()));
            told.push(app.apply_placing(rotate(), "x").unwrap_err());
            app.session.sync_hold(id, pdfcraft_engine::SyncHold::Nothing);
            let off = ["page.rotate", "page.rotate_ccw", "page.rotate_dialog"].map(|c| (c.to_string(), false)).to_vec();
            app.session.set_open_ownership(with_policy(Ownership::default(), off));
            app.open_bytes("b.pdf", None, pdf()).unwrap();
            told.push(app.apply_placing(rotate(), "x").unwrap_err());
            crate::i18n::set_document(None);
            (date, labels, told, bytes, drawn)
        };
        let ko = made("ko");
        assert_eq!(ko.2[1], "관리자가 이 기능을 꺼 두었습니다.");
        assert!(ko.2[0].contains("보기 전용"), "{:?}", ko.2);
        for tag in ["en", "ja"] {
            let other = made(tag);
            assert_eq!((&other.0, &other.1, &other.2), (&ko.0, &ko.1, &ko.2), "{tag}");
            assert!(other.3 == ko.3, "{tag}: the saved file differs");
            assert!(other.4 == ko.4, "{tag}: the comment is drawn differently");
        }
    }

    /// Every command is classified once: a new one is in no list and fails here until someone
    /// decides what a host build does with it (until then it is denied).
    #[test]
    fn every_command_is_classified_exactly_once() {
        let mut seen = std::collections::HashMap::new();
        for (list, ids) in [("VIEWER", VIEWER), ("BUILDER", BUILDER), ("BUILDER_ONLY", BUILDER_ONLY), ("OFF", OFF), ("LOCKED", LOCKED)] {
            for id in ids {
                assert!(COMMANDS.iter().any(|c| c.id == *id), "{id} in {list} is not a command (renamed or removed?)");
                if let Some(other) = seen.insert(*id, list) {
                    panic!("{id} is in both {other} and {list}");
                }
            }
        }
        let missing: Vec<&str> = COMMANDS.iter().map(|c| c.id).filter(|id| !seen.contains_key(id)).collect();
        assert!(
            missing.is_empty(),
            "commands with no host classification (add them to VIEWER, BUILDER, BUILDER_ONLY, OFF or LOCKED in host_lock.rs): {missing:?}"
        );
    }

    /// What the contract names as shut in every host build is not on, in either mode.
    #[test]
    fn what_reaches_the_users_files_or_the_web_is_off_or_locked() {
        for id in ["file.open", "file.open_recent", "create.blank", "create.file", "file.close", "file.revert", "tools.js_console"] {
            assert_eq!(grade(id, EditScope::All), Grade::Locked, "{id}");
        }
        for id in
            ["file.save_as", "print.dialog", "export.image", "export.docx", "comment.export", "help.discord", "help.github", "help.check_updates"]
        {
            assert_eq!((grade(id, EditScope::All), grade(id, EditScope::Viewer)), (Grade::Off, Grade::Off), "{id}");
        }
        assert_eq!(grade("help.about", EditScope::Viewer), Grade::On);
        // Saving to the host page and the look of the app are on for both; only saving elsewhere is off.
        for scope in [EditScope::Viewer, EditScope::All] {
            assert_eq!(
                (grade("file.save", scope), grade("app.preferences", scope), grade("file.save_as", scope)),
                (Grade::On, Grade::On, Grade::Off)
            );
        }
        assert_eq!((grade("page.rotate", EditScope::Viewer), grade("page.rotate", EditScope::All)), (Grade::Off, Grade::On));
        assert_eq!(grade("not.a.command", EditScope::All), Grade::Locked, "what is unknown is locked");
    }

    /// Every command a kind of edit comes from is a viewer-off command; the lists name real ones.
    #[test]
    fn the_edit_kind_lists_name_viewer_off_commands() {
        let mut seen = std::collections::HashSet::new();
        for (class, ids) in EDIT_CMDS {
            for id in *ids {
                assert!(seen.insert(*id), "{id} is in two kinds");
                assert!(COMMANDS.iter().any(|c| c.id == *id), "{id} ({class:?}) is not a command");
                assert_eq!(grade(id, EditScope::Viewer), Grade::Off, "{id}");
            }
        }
        for id in EXPORT_CMDS.iter().chain(LINK_CMDS) {
            assert_eq!(grade(id, EditScope::Viewer), Grade::Off, "{id}");
            assert!(OFF.contains(id), "{id}");
        }
    }

    /// A command a viewer's policy can turn on has to work once on: its edit kind is one the policy
    /// opens in the engine, or it needs no edit kind (Fill & Sign and marks are annotations, the
    /// rest only look). Whatever the engine refuses a viewer is `BUILDER_ONLY`, locked for it.
    #[test]
    fn a_viewer_off_edit_command_is_one_the_engine_can_open() {
        // Annotation-based or read-only: runs for a viewer without any edit kind opened.
        const NEEDS_NO_KIND: &[&str] = &[
            "comment.attach",
            "comment.stamp",
            "doc.compare",
            "file.properties",
            "edit.column_select",
            "edit.snapshot",
            "redact.mark",
            "redact.pages",
            "redact.search",
            "redact.properties",
            "a11y.check",
            "a11y.find_untagged",
            "a11y.report",
            "a11y.reading_options",
            "a11y.tags",
        ];
        for id in BUILDER {
            let kind = EDIT_CMDS.iter().any(|(_, ids)| ids.contains(id));
            let fill = id.starts_with("sign.fill.");
            assert!(
                kind || fill || NEEDS_NO_KIND.contains(id),
                "{id} is viewer-off but no edit kind of EDIT_CMDS opens it: lock it for a viewer in BUILDER_ONLY, or list it as needing none"
            );
            assert!(!BUILDER_ONLY.contains(id), "{id}");
        }
        for id in ["edit.image", "form.add.image"] {
            assert!(EDIT_CMDS.iter().any(|(c, ids)| *c == EditClass::Content && ids.contains(&id)), "{id}");
        }
        // The locked-for-a-viewer ones stay shut whatever the policy says, and are on for a builder.
        let own =
            with_policy(Ownership { scope: EditScope::Viewer, ..Default::default() }, BUILDER_ONLY.iter().map(|id| (id.to_string(), true)).collect());
        assert!(own.allow.is_empty(), "no edit kind opens for a command the engine refuses");
        for id in BUILDER_ONLY {
            assert!(!enabled(id, EditScope::Viewer, &own.overrides) && grade(id, EditScope::All) == Grade::On, "{id}");
        }
    }

    /// `policy.overrides`: true turns an off command on, never a locked one; false turns an on one off.
    #[test]
    fn overrides_turn_commands_on_and_off_but_never_a_locked_one() {
        let viewer = |o: &[(&str, bool)]| {
            with_policy(Ownership { scope: EditScope::Viewer, ..Default::default() }, o.iter().map(|(k, v)| (k.to_string(), *v)).collect())
        };
        let own = viewer(&[("print.dialog", true), ("file.open", true), ("comment.note", false), ("no.such", true), ("page.rotate", true)]);
        let ok = |id: &str| enabled(id, EditScope::Viewer, &own.overrides);
        assert!(ok("print.dialog") && ok("page.rotate") && !ok("comment.note") && ok("comment.ink"));
        assert!(!ok("file.open"), "locked stays locked");
        assert!(!ok("file.save_as") && !ok("sign.fill.text"), "what is not named keeps its default");
        assert!(own.overrides.iter().all(|(k, _)| k != "no.such"), "unknown ids are dropped");
        assert!(own.allow.has(EditClass::Page) && !own.allow.has(EditClass::Content), "only the kind of the turned-on command opens in the engine");
        assert!(viewer(&[]).allow.is_empty() && viewer(&[("page.rotate", false)]).allow.is_empty());
        // The last of two settings for one command wins.
        assert!(enabled("print.dialog", EditScope::Viewer, &viewer(&[("print.dialog", false), ("print.dialog", true)]).overrides));
        // A builder has no edit kinds to open.
        let b = with_policy(Ownership::default(), vec![("page.rotate".into(), false)]);
        assert!(b.allow.is_empty() && !enabled("page.rotate", EditScope::All, &b.overrides));
    }

    /// The shape checks of `policy`: wrong shapes change nothing, and one bad value spares the rest.
    #[test]
    fn a_policy_of_the_wrong_shape_or_type_is_ignored() {
        use serde_json::json;
        let get = |v: serde_json::Value| {
            let mut o = policy_overrides(&v);
            o.sort();
            o
        };
        let on = |id: &str, v: bool| (id.to_string(), v);
        assert_eq!(
            get(json!({ "overrides": { "print.dialog": true, "page.rotate": false } })),
            vec![on("page.rotate", false), on("print.dialog", true)]
        );
        assert_eq!(
            get(json!({ "overrides": { "print.dialog": "true", "a": 1, "b": null, "c": [true], "page.rotate": true } })),
            vec![on("page.rotate", true)]
        );
        for bad in [
            json!(null),
            json!("x"),
            json!(3),
            json!([]),
            json!({}),
            json!({ "overrides": null }),
            json!({ "overrides": [true] }),
            json!({ "overrides": "print.dialog" }),
            json!({ "override": { "print.dialog": true } }),
        ] {
            assert!(get(bad.clone()).is_empty(), "{bad}");
        }
    }

    /// A viewer gets what its policy names, and nothing else.
    #[test]
    fn a_policy_widens_and_narrows_a_document_by_command() {
        let mut app = locked();
        let viewer = |o: &[(&str, bool)]| {
            with_policy(Ownership { scope: EditScope::Viewer, ..Default::default() }, o.iter().map(|(k, v)| (k.to_string(), *v)).collect())
        };
        app.session.set_open_ownership(viewer(&[("print.dialog", true), ("page.rotate", true), ("sign.fill.text", true), ("comment.ink", false)]));
        app.open_bytes("p.pdf", None, pdf()).unwrap();
        assert!(app.host_allows("print.dialog") && app.host_allows("page.rotate") && app.host_allows("sign.fill.text"));
        assert!(!app.host_allows("comment.ink") && app.host_allows("comment.note"));
        assert!(!app.host_allows("file.save_as") && !app.host_allows("measure.distance") && !app.host_allows("edit.text"));
        assert!(!app.host_allows("file.open") && !app.host_allows("redact.apply") && !app.host_allows("help.github"));
        assert!(!app.host_viewer(), "page tools come back with page.rotate");
        assert!(app.host_any(&["file.save_as", "print.dialog"]) && !app.host_any(EXPORT_CMDS) && !app.host_any(LINK_CMDS));
        // The engine follows the same policy.
        let (_, id) = app.active_ids().unwrap();
        assert!(app.session.apply(id, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).is_ok());
        app.session.set_open_ownership(viewer(&[("sign.fill.text", true)]));
        app.open_bytes("q.pdf", None, pdf()).unwrap();
        assert!(app.host_allows("sign.fill.text") && !app.host_allows("page.rotate"));
    }

    /// The admin screen lists the comments export and import as on (the host's own panel follows
    /// the key), but the editor keeps its grade: no export to disk by default, no import for a
    /// viewer whatever the policy says. The summary is on for a viewer in both.
    #[test]
    fn listed_on_commands_keep_the_editors_own_grade() {
        let manifest: serde_json::Value = serde_json::from_str(&commands_manifest()).unwrap();
        let grades = |id: &str| {
            let c = manifest["commands"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap();
            (c["grades"]["builder"].as_str().unwrap().to_string(), c["grades"]["viewer"].as_str().unwrap().to_string())
        };
        for id in ["comment.export", "comment.import", "comment.summarize"] {
            assert_eq!(grades(id), ("on".into(), "on".into()), "{id}");
        }
        // Listed on, and only these differ from the editor's grade.
        for c in COMMANDS {
            for scope in [EditScope::Viewer, EditScope::All] {
                assert_eq!(listed_grade(c.id, scope) != grade(c.id, scope), LISTED_ON.contains(&c.id) && grade(c.id, scope) != Grade::On, "{}", c.id);
            }
        }
        assert_eq!((grade("comment.export", EditScope::All), grade("comment.export", EditScope::Viewer)), (Grade::Off, Grade::Off));
        assert_eq!((grade("comment.import", EditScope::All), grade("comment.import", EditScope::Viewer)), (Grade::On, Grade::Locked));
        assert_eq!(grade("comment.summarize", EditScope::Viewer), Grade::On);

        // In the editor: nothing named, as the host sends a default it didn't change.
        let mut app = locked();
        let own = |scope, o: &[(&str, bool)]| with_policy(Ownership { scope, ..Default::default() }, o.iter().map(|(k, v)| (k.to_string(), *v)).collect());
        app.session.set_open_ownership(own(EditScope::Viewer, &[]));
        app.open_bytes("v.pdf", None, pdf()).unwrap();
        assert!(!app.host_allows("comment.export") && !app.host_any(&["comment.export"]), "no export to disk");
        assert!(!app.host_allows("comment.import"), "no import a viewer could never finish");
        assert!(app.host_allows("comment.summarize"));
        // A viewer's import stays shut even when the policy names it.
        app.session.set_open_ownership(own(EditScope::Viewer, &[("comment.import", true)]));
        app.open_bytes("v2.pdf", None, pdf()).unwrap();
        assert!(!app.host_allows("comment.import"));
        // A builder imports as before, and turning it off still hides it.
        app.session.set_open_ownership(own(EditScope::All, &[]));
        app.open_bytes("b.pdf", None, pdf()).unwrap();
        assert!(app.host_allows("comment.import") && !app.host_allows("comment.export"));
        app.session.set_open_ownership(own(EditScope::All, &[("comment.import", false), ("comment.summarize", false)]));
        app.open_bytes("b2.pdf", None, pdf()).unwrap();
        assert!(!app.host_allows("comment.import") && !app.host_allows("comment.summarize"));
    }

    /// One tool's file may leave only when a command of its own is on.
    #[test]
    fn a_download_needs_one_of_its_own_commands() {
        let on = ["page.split"];
        assert!(any_listed(&on, &["page.split"]));
        assert!(!any_listed(&on, &["file.save_as"]));
        assert!(!any_listed(&[], &["file.save_as", "print.dialog"]));
        assert!(DOWNLOAD_CMDS.iter().all(|id| grade(id, EditScope::Viewer) == Grade::Off), "a viewer has none on by default");
    }

    /// Closing, reverting and the tab's own menu all go through the command's policy.
    #[test]
    fn closing_and_reverting_follow_their_commands() {
        let mut app = locked();
        app.session.set_open_ownership(with_policy(Ownership { scope: EditScope::Viewer, ..Default::default() }, Vec::new()));
        app.open_bytes("a.pdf", None, pdf()).unwrap();
        app.open_bytes("b.pdf", None, pdf()).unwrap();
        let n = app.views.len();
        app.request_close_tab(0);
        app.close_all();
        app.revert_active();
        app.tab_action(crate::tab_context::Action::Close(app.views[0].id));
        assert_eq!(app.views.len(), n, "locked: no tab closes");
    }

    /// Turning on one page tool brings back that tool and no other row of the Tools panel.
    #[test]
    fn one_tool_on_shows_only_its_own_group() {
        let mut app = locked();
        app.session.set_open_ownership(with_policy(Ownership { scope: EditScope::Viewer, ..Default::default() }, vec![("page.rotate".into(), true)]));
        app.open_bytes("a.pdf", None, pdf()).unwrap();
        assert!(app.host_mode_shown(crate::Mode::AllTools));
        let shown = |id: &str| pdfcraft_engine::catalog::TOOL_GROUPS.iter().find(|g| g.id == id).is_some_and(|g| app.host_group_shown(g));
        assert!(shown("organize"));
        assert!(!shown("redact") && !shown("protect") && !shown("stamp"));
        assert!(!app.host_allows("form.add.text") && !app.host_allows("edit.watermark"), "form building and watermarks stay off");
        assert!(!app.host_mode_shown(crate::Mode::Convert) && !app.host_mode_shown(crate::Mode::Sign));
    }

    /// Every command id a download or file write is told about is a real command and one the
    /// download gate knows, so a rename can't leave a button blocked for good.
    #[test]
    fn download_call_sites_name_known_commands() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut ids = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") || path.ends_with("host_lock.rs") {
                continue;
            }
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                if !(line.contains("download(&[") || line.contains("write_files(") || line.contains("write_files_then(")) || line.contains("fn ") {
                    continue;
                }
                for part in line.split('"').skip(1).step_by(2).filter(|p| p.contains('.') && !p.contains(' ') && !p.contains('/') && !p.contains('{'))
                {
                    if part.ends_with(".csv") || part.ends_with(".pdf") || part.ends_with(".xfdf") {
                        continue;
                    }
                    assert!(DOWNLOAD_CMDS.contains(&part) && COMMANDS.iter().any(|c| c.id == part), "{part} in {}", path.display());
                    ids += 1;
                }
            }
        }
        assert!(ids > 15, "the scan found the call sites ({ids})");
        assert!(DOWNLOAD_CMDS.iter().all(|id| COMMANDS.iter().any(|c| c.id == *id)));
    }

    /// A document's links have an id of their own that no Help link turns on, and it can be turned on.
    #[test]
    fn document_links_follow_their_own_setting() {
        assert!(!COMMANDS.iter().any(|c| c.id == DOCUMENT_LINKS) && !LINK_CMDS.contains(&DOCUMENT_LINKS));
        for scope in [EditScope::Viewer, EditScope::All] {
            assert_eq!(grade(DOCUMENT_LINKS, scope), Grade::Off);
        }
        let mut app = locked();
        let own = |o: &[(&str, bool)]| {
            with_policy(Ownership { scope: EditScope::Viewer, ..Default::default() }, o.iter().map(|(k, v)| (k.to_string(), *v)).collect())
        };
        app.session.set_open_ownership(own(&[("help.github", true), ("help.website", true)]));
        app.open_bytes("a.pdf", None, pdf()).unwrap();
        app.request_document_url("https://example.com", crate::LinkOrigin::Link);
        assert!(app.pending_link.is_none(), "Help links on, document links still off");
        let mut app = locked();
        app.session.set_open_ownership(own(&[(DOCUMENT_LINKS, true)]));
        app.open_bytes("b.pdf", None, pdf()).unwrap();
        app.request_document_url("https://example.com", crate::LinkOrigin::Link);
        assert!(app.pending_link.is_some());
        // A second document that keeps them off closes them for a request that can't say whose it is.
        app.session.set_open_ownership(own(&[]));
        app.open_bytes("c.pdf", None, pdf()).unwrap();
        app.pending_link = None;
        app.request_document_url("https://example.com", crate::LinkOrigin::Script);
        assert!(app.pending_link.is_none());
        let json = commands_manifest();
        assert!(json.contains("\"link.document\"") && json.contains("문서 안 링크 열기"));
    }

    /// A help link opens only for its own command.
    #[test]
    fn a_link_opens_for_its_own_command_only() {
        let mut app = locked();
        app.session.set_open_ownership(with_policy(Ownership { scope: EditScope::Viewer, ..Default::default() }, vec![("help.github".into(), true)]));
        app.open_bytes("a.pdf", None, pdf()).unwrap();
        app.open_url("https://example.com/w", &["help.website"]);
        assert_eq!(app.last_opened_url, None);
        app.open_url("https://example.com/g", &["help.github"]);
        assert_eq!(app.last_opened_url.as_deref(), Some("https://example.com/g"));
    }

    /// Every command an edit is tied to exists, and every page or content command opens its kind.
    #[test]
    fn edit_commands_are_real_commands() {
        let known: std::collections::HashSet<_> = COMMANDS.iter().map(|c| c.id).collect();
        let all = EDIT_CMDS.iter().flat_map(|(_, ids)| ids.iter().copied()).collect::<std::collections::HashSet<_>>();
        let sample = [
            pdfcraft_engine::Edit::RotatePages { pages: vec![], degrees: 90 },
            pdfcraft_engine::Edit::DeletePages { pages: vec![] },
            pdfcraft_engine::Edit::MovePages { pages: vec![], to: 0 },
            pdfcraft_engine::Edit::ReversePages { pages: vec![] },
            pdfcraft_engine::Edit::DuplicatePages { pages: vec![], at: None },
        ];
        for e in sample {
            for id in edit_commands(&e).expect("mapped") {
                assert!(known.contains(id) && all.contains(id), "{id}");
            }
        }
    }

    /// Text, picture and link edits each need a command of their own kind.
    #[test]
    fn text_picture_and_link_edits_are_told_apart() {
        use pdfcraft_engine::{Edit, ImageEdit, LinkAction, LinkStyle};
        let text = Edit::EditTextLine { page: 0, line: 0, text: "x".into() };
        let picture = Edit::EditPageImage { page: 0, index: 0, change: ImageEdit::Rotate(1) };
        let add_link = Edit::AddLink { page: 0, rect: [0.0; 4], action: LinkAction::Page(0), style: LinkStyle::default() };
        let remove = Edit::RemoveLinks { pages: None };
        let with = |id: &str| {
            let mut app = locked();
            app.session.set_open_ownership(with_policy(Ownership { scope: EditScope::Viewer, ..Default::default() }, vec![(id.into(), true)]));
            app.open_bytes("a.pdf", None, pdf()).unwrap();
            app
        };
        let app = with("edit.text");
        assert!(
            app.host_edit_allowed(&text) && !app.host_edit_allowed(&picture) && !app.host_edit_allowed(&add_link) && !app.host_edit_allowed(&remove)
        );
        let app = with("edit.image");
        assert!(app.host_edit_allowed(&picture) && !app.host_edit_allowed(&text) && !app.host_edit_allowed(&add_link));
        let app = with("edit.remove_links");
        assert!(app.host_edit_allowed(&remove) && !app.host_edit_allowed(&add_link) && !app.host_edit_allowed(&text));
        let app = with("edit.links_from_urls");
        assert!(app.host_edit_allowed(&add_link) && !app.host_edit_allowed(&remove));
        // A batch is only as allowed as each edit in it.
        let app = with("edit.text");
        assert!(!app.host_edit_allowed(&Edit::Batch { label: "b".into(), edits: vec![text.clone(), picture] }));
        assert!(app.host_edit_allowed(&Edit::Batch { label: "b".into(), edits: vec![text] }));
    }

    /// Moving, changing and deleting an object is judged by what the object is: text or picture.
    #[test]
    fn objects_are_judged_by_their_kind() {
        use pdfcraft_engine::{AddedContent, AddedText, Edit, ObjectKind, ObjectTarget};
        let mut app = locked();
        // The file is a builder's until its two added items are in; then its rules are the viewer's.
        app.session.set_open_ownership(Ownership::default());
        app.open_bytes("a.pdf", None, pdf()).unwrap();
        let (_, id) = app.active_ids().unwrap();
        let text = AddedText { rect: [20.0, 250.0, 180.0, 280.0], text: "note".into(), size: 12.0, ..AddedText::default() };
        app.session.apply(id, Edit::AddText { page: 0, text: text.clone() }).unwrap();
        let mut png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png, 20, 10);
            enc.set_color(png::ColorType::Rgb);
            enc.write_header().unwrap().write_image_data(&[0u8; 600]).unwrap();
        }
        app.session.apply(id, Edit::AddImage { page: 0, rect: None, name: "dot.png".into(), bytes: std::sync::Arc::new(png) }).unwrap();
        let (text_at, image_at) = (0, 1);
        let target = |kind, index| ObjectTarget { kind, index };
        let mv = |objects: Vec<ObjectTarget>| Edit::MoveObjects { page: 0, objects, offset: [1.0, 1.0] };
        let rules = |own: &str| with_policy(Ownership { scope: EditScope::Viewer, ..Default::default() }, vec![(own.into(), true)]);

        app.session.set_ownership(rules("edit.text"));
        let all = |app: &PdfCraftApp, edits: &[&Edit]| edits.iter().all(|e| app.host_edit_allowed(e));
        let none = |app: &PdfCraftApp, edits: &[&Edit]| edits.iter().all(|e| !app.host_edit_allowed(e));
        let text_move = mv(vec![target(ObjectKind::Text, 0)]);
        let added_text_move = mv(vec![target(ObjectKind::Added, text_at)]);
        let picture_move = mv(vec![target(ObjectKind::Image, 0)]);
        let added_picture_move = mv(vec![target(ObjectKind::Added, image_at)]);
        let mixed = mv(vec![target(ObjectKind::Text, 0), target(ObjectKind::Image, 0)]);
        let missing = mv(vec![target(ObjectKind::Added, 9)]);
        let change_text = Edit::UpdateContent { page: 0, index: text_at, content: AddedContent::Text(text.clone()) };
        let delete_text = Edit::DeleteContent { page: 0, index: text_at };
        let delete_picture = Edit::DeleteContent { page: 0, index: image_at };
        let change_picture =
            Edit::UpdateContent { page: 0, index: image_at, content: app.session.get(id).unwrap().added()[image_at].content.clone() };
        assert!(all(&app, &[&text_move, &added_text_move, &change_text, &delete_text]));
        assert!(none(&app, &[&picture_move, &added_picture_move, &mixed, &missing, &change_picture, &delete_picture]));

        app.session.set_ownership(rules("edit.image"));
        assert!(all(&app, &[&picture_move, &added_picture_move, &change_picture, &delete_picture]));
        assert!(none(&app, &[&text_move, &added_text_move, &mixed, &missing, &change_text, &delete_text]));
    }

    /// An attachment opened from a locked document is read-only, so saving it can't reach the host.
    #[test]
    fn an_attachment_opens_read_only_under_the_lock() {
        let mut app = locked();
        app.session.set_open_ownership(with_policy(Ownership { scope: EditScope::Viewer, ..Default::default() }, Vec::new()));
        app.open_bytes("a.pdf", None, pdf_with_attachment()).unwrap();
        let (_, id) = app.active_ids().unwrap();
        assert_eq!(app.session.get(id).unwrap().info.attachments.len(), 1);
        let before = app.views.len();
        app.attachment_action(id, 0, true);
        assert_eq!(app.views.len(), before + 1, "the attachment opened");
        let (_, new) = app.active_ids().unwrap();
        assert!(app.session.get(new).unwrap().ownership().read_only);
        assert!(!app.session.get(id).unwrap().ownership().read_only);
    }

    /// `pdf()` behind the user password "pw".
    fn encrypted_pdf() -> Vec<u8> {
        let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(pdf())).unwrap();
        doc.set_encryption(&pdfcraft_cos::NewEncryption {
            algorithm: pdfcraft_cos::Algorithm::Aes256,
            user_password: "pw",
            owner_password: "owner",
            permissions: -1,
            encrypt_metadata: true,
            seed: [4; 32],
        })
        .unwrap();
        pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
    }

    /// A one-page file with a password-protected PDF attached (hex in the stream: the file is binary).
    fn pdf_with_locked_attachment() -> Vec<u8> {
        let hex: String = encrypted_pdf().iter().map(|b| format!("{b:02x}")).collect::<String>() + ">";
        build(&[
            "<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(in.pdf) 4 0 R] >> >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
            "<< /Type /Page /Parent 2 0 R >>".into(),
            "<< /Type /Filespec /F (in.pdf) /UF (in.pdf) /EF << /F 5 0 R /UF 5 0 R >> >>".into(),
            format!("<< /Type /EmbeddedFile /Subtype /application#2Fpdf /Filter /ASCIIHexDecode /Length {} >>\nstream\n{hex}\nendstream", hex.len()),
        ])
    }

    /// The host's rules for the parent: an actor, shared annotations, a read-write viewer.
    fn host_rules() -> Ownership {
        Ownership { scope: EditScope::Viewer, actor: Some("alice".into()), annot_sync: true, hide_comments_panel: true, ..Default::default() }
    }

    fn only_looked_at(own: &Ownership) {
        assert!(own.read_only && !own.annot_sync && !own.hide_comments_panel, "{own:?}");
        assert_eq!(own.actor.as_deref(), Some("alice"));
    }

    /// A password-protected attachment is made after its prompt, when the session's rules are the
    /// host's again: it still has to be read-only and out of the annotation database.
    #[test]
    fn a_password_protected_attachment_opens_read_only_under_the_lock() {
        let mut app = locked();
        app.session.set_open_ownership(host_rules());
        app.open_bytes("a.pdf", None, pdf_with_locked_attachment()).unwrap();
        let (_, parent) = app.active_ids().unwrap();
        app.attachment_action(parent, 0, true);
        assert!(app.password_prompt.is_some(), "the attachment asks for its password");
        assert!(!app.session.open_ownership().read_only, "the session's rules went back to the host's");
        app.submit_password(Some("pw".into()));
        let (_, new) = app.active_ids().unwrap();
        assert_ne!(new, parent);
        only_looked_at(app.session.get(new).unwrap().ownership());
        let p = app.session.get(parent).unwrap().ownership();
        assert!(!p.read_only && p.annot_sync, "the host's document is as it was");
        assert!(!app.session.open_ownership().read_only, "and a later open is the host's");
    }

    /// The same through the open worker, which makes the document a few frames after the answer.
    #[test]
    fn a_password_protected_attachment_opened_by_the_worker_is_read_only_too() {
        let mut app = PdfCraftApp::new();
        app.host_lock = true;
        app.session.set_open_ownership(host_rules());
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        h.state_mut().open_bytes("a.pdf", None, pdf_with_locked_attachment()).unwrap();
        h.run_steps(2);
        let (_, parent) = h.state().active_ids().unwrap();
        h.state_mut().attachment_action(parent, 0, true);
        h.run_steps(2);
        assert!(h.state().password_prompt.is_some());
        h.state_mut().submit_password(Some("pw".into()));
        // The session's rules change while the worker is busy: the answer's rules still hold.
        h.state_mut().session.set_open_ownership(Ownership { scope: EditScope::All, ..Default::default() });
        for _ in 0..100 {
            h.run_steps(2);
            if h.state().active_ids().is_some_and(|(_, id)| id != parent) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (_, new) = h.state().active_ids().unwrap();
        assert_ne!(new, parent);
        only_looked_at(h.state().session.get(new).unwrap().ownership());
        assert_eq!(h.state().session.open_ownership().scope, EditScope::All, "the rules in force are put back");
    }

    /// Only the page tool the administrator turned on works; the grid's other edits do not.
    #[test]
    fn one_page_tool_on_does_not_open_the_others() {
        let mut app = locked();
        app.session.set_open_ownership(with_policy(Ownership { scope: EditScope::Viewer, ..Default::default() }, vec![("page.rotate".into(), true)]));
        app.open_bytes("a.pdf", None, pdf()).unwrap();
        let n = app.session.get(app.active_ids().unwrap().1).unwrap().info.pages.len();
        assert!(app.apply_edit(pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
        assert!(!app.apply_edit(pdfcraft_engine::Edit::DeletePages { pages: vec![0] }));
        assert!(!app.apply_edit(pdfcraft_engine::Edit::MovePages { pages: vec![0], to: 1 }));
        assert!(!app.apply_edit(pdfcraft_engine::Edit::DuplicatePages { pages: vec![0], at: None }));
        assert_eq!(app.session.get(app.active_ids().unwrap().1).unwrap().info.pages.len(), n);
    }

    /// What only a host build shows is said in the host's languages: the Korean it always had, and Japanese.
    #[test]
    fn the_refusal_text_follows_the_language() {
        use crate::i18n::{Lang, set_current};
        set_current(Lang::from_code("ko").unwrap());
        assert_eq!(host_off_text(), "관리자가 이 기능을 꺼 두었습니다.");
        assert_eq!(crate::i18n::t(crate::home::HOST_LOADING), "문서를 불러오는 중입니다");
        assert_eq!(crate::i18n::t(OPEN_IN_PPM), "PPM에서 열어 주세요");
        let ja = Lang::from_code("ja").unwrap();
        for s in [HOST_OFF, crate::home::HOST_LOADING, OPEN_IN_PPM] {
            assert!(crate::i18n::has(ja, s), "no Japanese for: {s}");
        }
        set_current(Lang::EN);
        assert_eq!(host_off_text(), HOST_OFF);
    }

    /// A host build opens in the automatic language (Korean) even when the saved preferences name
    /// another; the upstream build keeps the saved choice.
    #[test]
    fn a_saved_language_is_not_restored_in_a_host_build() {
        for (locked, expected) in [(true, crate::i18n::AUTO), (false, "en")] {
            let mut app = PdfCraftApp::new();
            app.host_lock = locked;
            app.restore(r#"{"language":"en"}"#);
            assert_eq!(app.language, expected, "locked: {locked}");
        }
    }

    /// Every command in the manifest carries a Korean label, so the admin screen never shows an
    /// English-only row. The one exception is a bare term Korean keeps as is (PDF/A).
    #[test]
    fn every_label_ko_is_filled() {
        let manifest: serde_json::Value = serde_json::from_str(&commands_manifest()).unwrap();
        let hangul = |s: &str| s.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c));
        for c in manifest["commands"].as_array().unwrap() {
            let (id, label, ko) = (c["id"].as_str().unwrap(), c["label"].as_str().unwrap(), c["labelKo"].as_str().unwrap_or_default());
            assert!(!ko.trim().is_empty(), "{id}: labelKo is empty");
            assert!(hangul(ko) || id == "standards.pdfa" && ko == label, "{id}: labelKo is not Korean: {ko}");
        }
    }

    /// `ppm/commands.json` is what the admin screen reads; it must say what the table says.
    /// `UPDATE_COMMANDS_JSON=1 cargo test -p pdfcraft-ui-egui --lib commands_json` rewrites it.
    #[test]
    fn the_checked_in_commands_json_matches_the_table() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../ppm/commands.json");
        let now = commands_manifest();
        if std::env::var_os("UPDATE_COMMANDS_JSON").is_some() {
            std::fs::write(path, &now).unwrap();
        }
        let file = std::fs::read_to_string(path).expect("ppm/commands.json exists (UPDATE_COMMANDS_JSON=1 writes it)");
        assert!(file == now, "ppm/commands.json is out of date: run with UPDATE_COMMANDS_JSON=1");
        let v: serde_json::Value = serde_json::from_str(&file).unwrap();
        assert_eq!(v["commands"].as_array().unwrap().len(), COMMANDS.len() + POLICY_ONLY.len());
    }

    /// `pdfcraft:open` `mode`: `builder` is the only way to the wider scope.
    #[test]
    fn the_mode_value_is_passed_through_and_defaults_to_the_narrowest() {
        assert_eq!(parse_mode(Some("builder")), EditScope::All);
        assert_eq!(parse_mode(Some("viewer")), EditScope::Viewer);
        assert_eq!(parse_mode(None), EditScope::Viewer, "no mode, or a value of another type");
        for odd in ["", "Builder", "admin", "builder ", "all"] {
            assert_eq!(parse_mode(Some(odd)), EditScope::Viewer, "{odd:?}");
        }
        // Without the lock there are no modes.
        if !HOST_LOCK {
            assert_eq!(open_scope(Some("viewer")), EditScope::All);
        } else {
            assert_eq!(open_scope(Some("viewer")), EditScope::Viewer);
            assert_eq!(open_scope(Some("builder")), EditScope::All);
        }
    }

    #[test]
    fn a_locked_build_runs_only_what_the_scope_allows() {
        let mut app = locked();
        assert!(app.host_allows("comment.note") && app.host_allows("help.about"));
        assert!(!app.host_allows("file.open") && !app.host_allows("page.rotate"), "no document: a viewer's commands only");
        app.session.set_open_ownership(Ownership { scope: EditScope::Viewer, ..Default::default() });
        app.open_bytes("v.pdf", None, pdf()).unwrap();
        assert!(!app.host_allows("page.rotate") && !app.host_allows("redact.apply"));
        assert!(app.host_viewer() && !app.host_allows("sign.fill.text") && !app.host_allows("sign.fill.signature"), "Fill & Sign is not in /viewer");
        assert!(!app.execute("page.rotate") && !app.execute("file.open") && !app.execute("print.dialog"), "refused without a word");
        assert!(app.toast.is_none() && app.dialog.is_none());
        app.session.set_open_ownership(Ownership { scope: EditScope::All, ..Default::default() });
        app.open_bytes("b.pdf", None, pdf()).unwrap();
        assert!(app.host_allows("page.rotate") && app.host_allows("redact.apply"), "a builder edits the document");
        assert!(!app.host_viewer() && app.host_allows("sign.fill.text"), "and fills and signs");
        assert!(!app.host_allows("file.open") && !app.host_allows("file.save_as") && !app.host_allows("print.dialog"), "but still not the files");
        // The same commands run in a build without the lock.
        app.host_lock = false;
        assert!(app.host_allows("file.open"));
    }

    /// Protection and digital signing stay shut in a builder's document, whichever way they are
    /// started: a command (menu, shortcut, palette), the edit behind it, or the signing flow.
    #[test]
    fn a_builder_cannot_protect_or_digitally_sign() {
        const SHUT: &[&str] = &[
            "protect.password",
            "protect.remove",
            "protect.unlock",
            "protect.properties",
            "sign.digital",
            "sign.certify",
            "sign.certify_invisible",
        ];
        let mut app = locked();
        app.session.set_open_ownership(Ownership { scope: EditScope::All, ..Default::default() });
        app.open_bytes("b.pdf", None, pdf()).unwrap();
        for id in SHUT {
            assert_eq!(grade(id, EditScope::All), Grade::Locked, "{id}");
            assert!(!app.host_allows(id) && !app.execute(id), "{id}");
            let overrides = [(id.to_string(), true)];
            assert!(!enabled(id, EditScope::All, &overrides), "{id}: no policy opens it");
        }
        assert!(app.dialog.is_none() && app.quick_tool == crate::QuickTool::Select && app.sign_draft.is_none());
        assert!(app.host_allows("sign.fill.signature") && app.host_allows("sign.fill.text") && app.host_allows("comment.stamp"));
        // The edits and the signing flow check too, for a start that isn't a command (a click on a signature field).
        assert!(!app.apply_edit(pdfcraft_engine::Edit::RemoveProtection));
        app.start_signing(0, None, Some("Sig1".into()), None);
        assert!(app.dialog.is_none() && app.sign_draft.is_none(), "the signing dialog doesn't open");
        assert!(app.finish_signing().is_err());
    }

    #[test]
    fn a_locked_build_shows_no_blocked_command_in_the_palette_or_menus() {
        let app = locked();
        let shown: Vec<&str> = COMMANDS.iter().map(|c| c.id).filter(|id| app.host_allows(id)).collect();
        assert!(shown.contains(&"comment.note") && shown.contains(&"help.about"));
        for id in LOCKED.iter().chain(OFF).chain(BUILDER).chain(BUILDER_ONLY) {
            assert!(!shown.contains(id), "{id}");
        }
    }

    #[test]
    fn a_locked_build_opens_nothing_the_user_picks_or_pastes() {
        let mut app = locked();
        app.pick_override = Some(vec!["/does/not/matter.pdf".into()]);
        app.open_dialog();
        app.pick(PickFor::Open, rfd::AsyncFileDialog::new(), true);
        assert!(!app.pickers.pending(), "no picker was started");
        app.open_recent("/does/not/matter.pdf");
        app.open_path("/does/not/matter.pdf");
        assert!(app.views.is_empty() && app.toast.is_none());
        // What lands in the user's inbox (a pick, a drop) is never opened.
        app.inbox.lock().unwrap().push(("x.pdf".into(), pdf()));
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        h.run_steps(3);
        assert!(h.state().views.is_empty(), "the user's file was not opened");
    }

    #[test]
    fn a_locked_build_opens_no_web_links() {
        let mut app = locked();
        app.open_url("https://example.com", LINK_CMDS);
        assert_eq!(app.last_opened_url, None);
        app.request_document_url("https://example.com", LinkOrigin::Link);
        assert!(app.pending_link.is_none(), "a document's link doesn't even ask");
        app.host_lock = false;
        app.open_url("https://example.com", LINK_CMDS);
        assert_eq!(app.last_opened_url.as_deref(), Some("https://example.com"));
    }

    #[test]
    fn a_locked_build_without_a_host_opens_no_document() {
        let app = locked();
        assert!(app.host_missing());
        app.startup_inbox.lock().unwrap().push(("doc.pdf".into(), pdf()));
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        h.run_steps(4);
        assert!(h.state().views.is_empty(), "no host: nothing opens");
        assert_eq!(h.state().startup_inbox.lock().unwrap().len(), 1, "the file stays where it was, unread");
        // With a host connected the same file opens, as a viewer's.
        h.state_mut().host_save = Some(Box::new(|_, _, _, _| Ok(())));
        h.run_steps(4);
        let state = h.state();
        assert_eq!(state.views.len(), 1);
        let (_, id) = state.active_ids().unwrap();
        assert_eq!(state.session.get(id).unwrap().ownership().scope, EditScope::Viewer, "no mode sent: the narrowest");
    }

    #[test]
    fn the_hosts_mode_reaches_the_document() {
        let app = locked();
        app.startup_inbox.lock().unwrap().push(("doc.pdf".into(), pdf()));
        app.ownership_inbox.lock().unwrap().push(Ownership { scope: open_scope_for_test("builder"), ..Default::default() });
        let mut app = app;
        app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
        let mut h = egui_kittest::Harness::builder().build_eframe(move |_| app);
        h.run_steps(4);
        let state = h.state();
        let (_, id) = state.active_ids().unwrap();
        assert_eq!(state.session.get(id).unwrap().ownership().scope, EditScope::All);
    }

    /// A locked app showing a one-page document opened with `own`, its quick bar drawn.
    fn quick_bar_harness(own: Ownership) -> egui_kittest::Harness<'static, PdfCraftApp> {
        let mut app = locked();
        app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
        app.set_option("language", "en").unwrap();
        app.session.set_open_ownership(own);
        app.open_bytes("a.pdf", None, pdf()).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_| app);
        h.run_steps(4);
        h
    }

    /// A host build draws no tab strip for its one document (Discord, help and theme go with it),
    /// keeps it for more than one tab, and a plain build always draws it.
    #[test]
    fn a_host_build_hides_the_tab_strip_for_a_single_document() {
        use egui_kittest::kittest::Queryable;
        let discord = |lock: bool, docs: usize| {
            let mut app = PdfCraftApp::new();
            app.host_lock = lock;
            app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
            app.set_option("language", "en").unwrap();
            app.session.set_open_ownership(host_rules());
            for i in 0..docs {
                app.open_bytes(&format!("{i}.pdf"), None, pdf()).unwrap();
            }
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_| app);
            h.run_steps(4);
            let shown = h.query_by_label("Discord").is_some();
            assert_eq!(shown, h.state().tab_strip_shown() && !lock, "Discord is drawn only with the strip of a build without the lock");
            shown
        };
        // The strip that comes back for a second tab is the tabs alone.
        let tabs_only = |docs: usize, combine: bool| {
            let mut app = PdfCraftApp::new();
            app.host_lock = true;
            app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
            app.set_option("language", "en").unwrap();
            app.session.set_open_ownership(host_rules());
            for i in 0..docs {
                app.open_bytes(&format!("{i}.pdf"), None, pdf()).unwrap();
            }
            if combine {
                app.open_combine_tab();
            }
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_| app);
            h.run_steps(4);
            assert!(h.state().tab_strip_shown());
            assert!(h.query_by_label("0.pdf").is_some() || h.query_by_label("Combine files").is_some(), "the tabs are there");
            ["Discord", "Home", "Open", "Keyboard shortcuts"].iter().all(|l| h.query_by_label(&format!("{l} ⏵")).is_none())
                && h.query_by_label_contains("Display theme").is_none()
        };
        assert!(tabs_only(2, false), "two tabs: tabs only");
        assert!(tabs_only(1, true), "a document and the combine tab: tabs only");
        assert!(!discord(true, 1), "one host document: no strip");
        assert!(!discord(true, 0), "host without a document: no strip");
        assert!(!discord(true, 2), "two tabs (an attachment): the tabs stay, Discord does not");
        assert!(discord(false, 1), "a build without the lock draws it as it did");
        // The names the host test looks for are the real ones: a build without the lock has them.
        let mut app = PdfCraftApp::new();
        app.host_lock = false;
        app.set_option("language", "en").unwrap();
        app.open_bytes("0.pdf", None, pdf()).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_| app);
        h.run_steps(4);
        for l in ["Discord", "Home", "Open", "Keyboard shortcuts"] {
            assert!(h.query_by_label(l).is_some(), "{l} is in the strip of a build without the lock");
        }
        assert!(h.query_by_label_contains("Display theme").is_some(), "the theme button is found by its tip");
    }

    /// The markup and drawing tools are plain buttons: one click picks one, and a tool the policy
    /// turned off has no button. The same in a viewer's and in a builder's document.
    #[test]
    fn the_markup_and_drawing_tools_are_buttons_of_the_quick_bar() {
        use crate::comments::{CommentTool, GROUPS};
        use egui_kittest::kittest::Queryable;
        let direct: Vec<_> = GROUPS[1].iter().chain(GROUPS[2]).copied().collect();
        for scope in [EditScope::Viewer, EditScope::All] {
            let off = [("comment.underline".to_string(), false), ("comment.cloud".to_string(), false)];
            let mut h = quick_bar_harness(with_policy(Ownership { scope, ..Default::default() }, off.to_vec()));
            for tool in &direct {
                let shown = h.query_by_label(tool.label()).is_some();
                let policy = h.state().host_allows(tool.command());
                assert_eq!(shown, policy, "{scope:?} {}: a button exactly when the policy allows it", tool.label());
            }
            assert!(h.state().host_allows("comment.highlight"), "{scope:?}: the highlighter is on");
            let on: Vec<_> = direct.iter().filter(|t| h.state().host_allows(t.command())).collect();
            for tool in on {
                h.get_by_label(tool.label()).click();
                h.run_steps(2);
                assert_eq!(h.state().quick_tool, crate::QuickTool::Comment(*tool), "{scope:?} {}: one click picks it", tool.label());
            }
            assert!(h.query_by_label(CommentTool::Underline.label()).is_none() && h.query_by_label(CommentTool::Cloud.label()).is_none());
        }
    }

    /// A document with one bookmark that asks for the outline at open (/PageMode /UseOutlines, as a LibreOffice conversion does).
    fn pdf_with_outline() -> Vec<u8> {
        build(&[
            "<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R /PageMode /UseOutlines >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
            "<< /Type /Page /Parent 2 0 R >>".into(),
            "<< /Type /Outlines /First 5 0 R /Last 5 0 R /Count 1 >>".into(),
            "<< /Title (Sheet1) /Parent 4 0 R /Dest [3 0 R /Fit] >>".into(),
        ])
    }

    /// A document with no bookmark, an optional /PageMode and an optional comment (a Text annotation).
    fn pdf_plain(page_mode: Option<&str>, comment: bool) -> Vec<u8> {
        let mode = page_mode.map_or(String::new(), |m| format!(" /PageMode /{m}"));
        let annots = if comment { " /Annots [4 0 R]" } else { "" };
        let mut objs = vec![
            format!("<< /Type /Catalog /Pages 2 0 R{mode} >>"),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R{annots} >>"),
        ];
        if comment {
            objs.push("<< /Type /Annot /Subtype /Text /Rect [10 10 30 30] /Contents (note) >>".to_string());
        }
        build(&objs)
    }

    #[test]
    fn a_host_build_keeps_the_panel_closed_for_comments_and_other_page_modes() {
        let open = |lock: bool, bytes: Vec<u8>| {
            let mut app = PdfCraftApp::new();
            app.host_lock = lock;
            app.session.set_open_ownership(host_rules());
            app.open_bytes("0.pdf", None, bytes).unwrap();
            app.right
        };
        // Comments only, no bookmark.
        assert!(open(true, pdf_plain(None, true)).is_none(), "host: a comment does not open the panel");
        assert_eq!(open(false, pdf_plain(None, true)), Some(crate::RightPanel::Comments), "no lock: Comments opens as it did");
        // The other first-view panels a document can ask for.
        for mode in ["UseThumbs", "UseAttachments"] {
            assert!(open(true, pdf_plain(Some(mode), false)).is_none(), "host: /PageMode /{mode} stays closed");
        }
        assert!(open(false, pdf_plain(Some("UseThumbs"), false)).is_some(), "no lock: /UseThumbs opens a panel as it did");
    }

    #[test]
    fn a_host_build_opens_with_the_right_panel_closed_and_the_rail_still_opens_it() {
        let open = |lock: bool, docs: usize| {
            let mut app = PdfCraftApp::new();
            app.host_lock = lock;
            app.session.set_open_ownership(host_rules());
            for i in 0..docs {
                app.open_bytes(&format!("{i}.pdf"), None, pdf_with_outline()).unwrap();
            }
            app
        };
        assert!(open(true, 1).right.is_none(), "host: a bookmark does not open the panel");
        assert!(open(true, 2).right.is_none(), "host: nor does a second tab (an attachment)");
        assert!(matches!(open(false, 1).right, Some(crate::RightPanel::Bookmarks)), "no lock: as it did");
        // The user opens it by hand through the rail and it stays open on another open.
        let mut app = open(true, 1);
        app.choose_right_panel(Some(crate::RightPanel::Bookmarks));
        app.open_bytes("1.pdf", None, pdf_with_outline()).unwrap();
        assert!(matches!(app.right, Some(crate::RightPanel::Bookmarks)));
    }

    /// A viewer's document opened with the host's per-command `policy`; `lock` is the host lock.
    fn with_policy_app(lock: bool, read_only: bool, policy: &[(&str, bool)]) -> PdfCraftApp {
        let mut app = PdfCraftApp::new();
        app.host_lock = lock;
        app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
        app.set_option("language", "en").unwrap();
        let own = Ownership { scope: EditScope::Viewer, read_only, ..Default::default() };
        app.session.set_open_ownership(with_policy(own, policy.iter().map(|(k, v)| (k.to_string(), *v)).collect()));
        app.open_bytes("a.pdf", None, pdf()).unwrap();
        app
    }

    /// A panel whose command the policy turned off opens no way: not by choosing it, not by
    /// writing it, not by picking a comment tool that opens the Comments panel.
    #[test]
    fn a_panel_whose_command_is_off_stays_shut() {
        use crate::RightPanel;
        let off = [("comment.list", false), ("form.fields", false), ("sign.panel", false)];
        let mut app = with_policy_app(true, false, &off);
        for p in [RightPanel::Comments, RightPanel::Fields, RightPanel::Signatures] {
            app.choose_right_panel(Some(p));
            assert_eq!(app.right, None, "{p:?}");
        }
        // Another panel and a comment tool: the tool does not bring the panel back.
        app.choose_right_panel(Some(RightPanel::Pages));
        assert_eq!(app.right, Some(RightPanel::Pages));
        app.right = None;
        assert!(app.execute("comment.note"));
        assert_eq!(app.right, None);
        // A direct write is taken back on the next frame.
        app.right = Some(RightPanel::Comments);
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_| app);
        h.run_steps(3);
        assert_eq!(h.state().right, None);
    }

    /// The Comments panel's "…" menu shows only the commands the lock and policy let run, like
    /// the other menus: a viewer has no export or import, a policy `false` hides its command, and
    /// a build without the lock shows them all whatever the policy says.
    #[test]
    fn the_comments_menu_shows_only_the_commands_the_policy_lets_run() {
        use egui_kittest::kittest::Queryable;
        const HIDE: &str = "Hide all comments";
        const SUMMARY: &str = "Create PDF comment summary…";
        const EXPORT: &str = "Export all to data file…";
        const IMPORT: &str = "Import comments…";
        let menu = |lock: bool, scope: EditScope, policy: &[(&str, bool)]| {
            let mut app = PdfCraftApp::new();
            app.host_lock = lock;
            app.host_save = Some(Box::new(|_, _, _, _| Ok(())));
            app.set_option("language", "en").unwrap();
            let own = Ownership { scope, ..Default::default() };
            app.session.set_open_ownership(with_policy(own, policy.iter().map(|(k, v)| (k.to_string(), *v)).collect()));
            app.open_bytes("a.pdf", None, pdf()).unwrap();
            app.choose_right_panel(Some(crate::RightPanel::Comments));
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_| app);
            h.run_steps(3);
            h.get_by_label("More options").click();
            h.run_steps(2);
            [HIDE, SUMMARY, EXPORT, IMPORT].into_iter().filter(|l| h.query_by_label(l).is_some()).collect::<Vec<_>>()
        };
        assert_eq!(menu(true, EditScope::Viewer, &[]), [HIDE, SUMMARY], "a viewer: hide all and summary");
        assert_eq!(menu(true, EditScope::Viewer, &[("comment.import", true)]), [HIDE, SUMMARY], "a viewer's import stays shut");
        assert_eq!(menu(true, EditScope::Viewer, &[("comment.summarize", false)]), [HIDE]);
        assert_eq!(menu(true, EditScope::Viewer, &[("comment.hide_all", false)]), [SUMMARY], "hide all goes too");
        assert_eq!(menu(true, EditScope::All, &[]), [HIDE, SUMMARY, IMPORT], "a builder imports, export stays off");
        assert_eq!(menu(true, EditScope::All, &[("comment.import", false), ("comment.summarize", false)]), [HIDE]);
        assert_eq!(menu(true, EditScope::All, &[("comment.export", true)]), [HIDE, SUMMARY, EXPORT, IMPORT], "an explicit true turns export on");
        let off = [("comment.hide_all", false), ("comment.summarize", false), ("comment.export", false), ("comment.import", false)];
        assert_eq!(menu(false, EditScope::Viewer, &off), [HIDE, SUMMARY, EXPORT, IMPORT], "no lock: no policy");
    }

    /// With the policy untouched (and without the lock at all) the panels open as they did.
    #[test]
    fn the_default_policy_opens_the_panels_as_before() {
        use crate::RightPanel;
        let mut app = with_policy_app(true, false, &[]);
        app.choose_right_panel(Some(RightPanel::Comments));
        assert_eq!(app.right, Some(RightPanel::Comments));
        let mut tool = with_policy_app(true, false, &[]);
        assert!(tool.execute("comment.note"));
        assert_eq!(tool.right, Some(RightPanel::Comments), "a comment tool opens the panel");
        let mut plain = with_policy_app(false, false, &[("comment.list", false)]);
        plain.choose_right_panel(Some(RightPanel::Comments));
        assert_eq!(plain.right, Some(RightPanel::Comments), "no lock: the policy is not asked");
    }

    /// What the page menus keep: a host build drops what the policy or a read-only document rules
    /// out; a plain build keeps every item (grey when the document refuses it).
    #[test]
    fn the_menu_policy_follows_the_host_policy_and_read_only() {
        use crate::comments::{CommentTool, MenuPolicy};
        let keep = [("comment.list", false), ("comment.note", false), ("edit.copy", false)];
        let p = MenuPolicy::of(&with_policy_app(true, true, &keep));
        assert!(p.host && !p.panel && !p.copy && !p.tool(CommentTool::Note));
        assert!(p.tool(CommentTool::Highlight), "a tool the policy left on");
        assert!(!p.makes_comments(CommentTool::Highlight, false), "read-only: no comment items");
        assert!(p.makes_comments(CommentTool::Highlight, true));
        assert!(!p.page_tail(true, true), "note and panel both off: nothing below the picture items");
        // Defaults: a viewer has the sticky note and the panel; read-only drops only the note.
        let d = MenuPolicy::of(&with_policy_app(true, true, &[]));
        assert!(d.panel && d.copy && d.page_tail(true, false));
        assert!(!d.makes_comments(CommentTool::Note, false));
        // No lock: everything stays, whatever the policy says.
        let plain = MenuPolicy::of(&with_policy_app(false, true, &keep));
        assert!(!plain.host && plain.panel && plain.copy && plain.makes_comments(CommentTool::Note, false));
    }

    /// The page's right-click menu: a host build leaves out the sticky note of a read-only document
    /// and the Comments panel when `comment.list` is off; a plain build keeps both (the note grey).
    #[test]
    fn the_page_menu_follows_the_policy_and_read_only() {
        use egui_kittest::kittest::Queryable;
        let menu = |lock: bool, read_only: bool, policy: &[(&str, bool)]| {
            let mut app = with_policy_app(lock, read_only, policy);
            app.choose_right_panel(None);
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_| app);
            h.run_steps(4);
            let at = egui::pos2(700.0, 450.0);
            h.event(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
            }
            h.run_steps(4);
            (
                h.query_by_label_contains("Copy").is_some(),
                h.query_by_label("Add a sticky note here").is_some(),
                h.query_by_label("Comments panel").is_some(),
            )
        };
        assert_eq!(menu(true, false, &[]), (true, true, true), "default policy: as before");
        assert_eq!(menu(true, true, &[]), (true, false, true), "read-only: no sticky note");
        assert_eq!(menu(true, false, &[("comment.list", false), ("comment.note", false)]), (true, false, false));
        assert_eq!(menu(true, false, &[("edit.copy", false)]), (false, true, true));
        assert_eq!(menu(false, true, &[("comment.list", false)]), (true, true, true), "no lock: every item stays");
    }

    /// The accessibility panels are not on for a viewer by grade, yet they open from the side-panel
    /// list as they always did; only a policy that names their command off shuts them.
    #[test]
    fn the_accessibility_panels_open_unless_the_policy_turns_them_off() {
        use crate::RightPanel;
        for p in [RightPanel::Accessibility, RightPanel::Tags] {
            let mut app = with_policy_app(true, false, &[]);
            app.choose_right_panel(Some(p));
            assert_eq!(app.right, Some(p), "default policy: {p:?} opens as before");
        }
        let mut app = with_policy_app(true, false, &[("a11y.report", false), ("a11y.tags", false)]);
        for p in [RightPanel::Accessibility, RightPanel::Tags] {
            app.choose_right_panel(Some(p));
            assert_eq!(app.right, None, "{p:?}");
        }
    }

    /// The palette lists the comment tool group only where comments can be made.
    #[test]
    fn the_palette_hides_the_comment_group_when_comments_are_off() {
        use egui_kittest::kittest::Queryable;
        let shown = |read_only: bool, policy: &[(&str, bool)]| {
            let mut app = with_policy_app(true, read_only, policy);
            app.palette_open = true;
            app.palette_query = "Add comments".into();
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_| app);
            h.run_steps(4);
            h.query_by_label("Add comments").is_some()
        };
        // Other groups stay in the palette under the default policy, viewer or not.
        let other = |label: &str| {
            let mut app = with_policy_app(true, false, &[]);
            app.palette_open = true;
            app.palette_query = label.into();
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_| app);
            h.run_steps(4);
            h.query_by_label(label).is_some()
        };
        assert!(other("Scan & OCR"), "a group other than comments is still listed");
        assert!(shown(false, &[]), "default: listed");
        assert!(!shown(true, &[]), "read-only: nothing to add");
        let mut off: Vec<_> = crate::comments::ALL.iter().map(|t| (t.command(), false)).collect();
        off.extend([("comment.list", false), ("comment.flatten", false)]);
        off.sort();
        assert!(!shown(false, &off), "every command of the group off");
    }

    /// The palette lists a tool group unless the policy turned off, by name, every command of it
    /// that the grade does not lock anyway.
    #[test]
    fn the_palette_hides_a_group_the_policy_turned_off() {
        use egui_kittest::kittest::Queryable;
        let commands = |id: &str| -> Vec<&'static str> {
            pdfcraft_engine::catalog::group(id).unwrap().sections.iter().flat_map(|s| s.items).map(|i| i.command).collect()
        };
        let shown = |read_only: bool, policy: &[(&str, bool)], label: &str| {
            let mut app = with_policy_app(true, read_only, policy);
            app.palette_open = true;
            app.palette_query = label.into();
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_| app);
            h.run_steps(4);
            h.query_by_label(label).is_some()
        };
        let off = |ids: Vec<&'static str>| -> Vec<(&'static str, bool)> {
            let mut v: Vec<_> = ids.into_iter().map(|c| (c, false)).collect();
            v.sort();
            v
        };
        let label = "Prepare for accessibility";
        let a11y = commands("accessibility");
        // Every name off, in the read-only preview the report came from.
        assert!(shown(true, &[], label), "default policy: listed");
        assert!(!shown(true, &off(a11y.clone()), label), "every command named off: gone");
        // Only the five a viewer's grade leaves off are named: the rest are locked, so it is gone too.
        let five: Vec<_> = a11y.iter().copied().filter(|c| grade(c, EditScope::Viewer) != Grade::Locked).collect();
        assert_eq!(five.len(), 5);
        assert!(!shown(true, &off(five.clone()), label), "named off or locked: gone");
        let mut one_left = off(five);
        one_left.retain(|(c, _)| *c != "a11y.check");
        assert!(shown(true, &one_left, label), "one command not named off: listed");
        assert!(shown(false, &off(a11y), "Scan & OCR"), "another group is not touched");
        // A group whose commands the grade locks all lists by default and goes once one is named off.
        let compress = commands("compress");
        assert!(compress.iter().all(|c| grade(c, EditScope::Viewer) == Grade::Locked));
        assert!(shown(true, &[], "Compress a PDF"), "locked group: listed by default");
        assert!(!shown(true, &off(compress[..1].to_vec()), "Compress a PDF"), "locked group with a name off: gone");
    }

    /// The menu of a selected comment: a host build on a read-only document leaves out the edits,
    /// the reply and the delete (the text copy stays while `edit.copy` is on, and goes with it);
    /// a plain build keeps every item.
    #[test]
    fn the_selected_comment_menu_follows_the_policy_and_read_only() {
        use egui_kittest::kittest::Queryable;
        use pdfcraft_engine::{Edit, NewAnnotation, NoteIcon, Shape, Style};
        // Returns the labels asked about that show, and whether the menu has an item for the comment.
        let menu = |lock: bool, read_only: bool, policy: &[(&str, bool)]| {
            let mut app = with_policy_app(lock, false, &[]);
            // A note written while the document takes edits, then the rules the case wants.
            app.session.set_ownership(Ownership { scope: EditScope::Viewer, ..Default::default() });
            let id = app.active_ids().unwrap().1;
            let style = Style { color: [1.0, 0.8, 0.0], opacity: 1.0, width: 1.0, fill: None };
            let note = NewAnnotation { page: 0, shape: Shape::Note { at: [50.0, 50.0], icon: NoteIcon::Comment }, style, contents: "n".into(), author: "A".into() };
            app.session.apply(id, Edit::AddAnnotation(note)).expect("note");
            let own = Ownership { scope: EditScope::Viewer, read_only, ..Default::default() };
            app.session.set_ownership(with_policy(own, policy.iter().map(|(k, v)| (k.to_string(), *v)).collect()));
            let index = app.session.get(id).unwrap().info.annotations[0].index;
            app.views[0].comments.selected = Some((0, index));
            let has_items = {
                let policy = crate::comments::MenuPolicy::of(&app);
                let allowed = app.session.get(id).unwrap().allows_annotation();
                policy.comment_menu_has_items(&app.views[0], &app.session.get(id).unwrap().info, false, allowed)
            };
            let mut h = egui_kittest::Harness::new_ui_state(
                move |ui, app: &mut PdfCraftApp| {
                    let policy = crate::comments::MenuPolicy::of(app);
                    let doc = app.session.get(id).unwrap();
                    let allowed = doc.allows_annotation();
                    crate::comments::context_menu(ui, &mut app.views[0], &doc.info, doc, &app.comment_prefs, allowed, &policy, false);
                },
                app,
            );
            h.run();
            let shown = ["Edit text…", "Reply", "Set status", "Delete", "Properties…", "Copy text"].map(|l| h.query_by_label(l).is_some());
            (shown, has_items)
        };
        // Edit, Reply, Set status, Delete, Properties, Copy text.
        assert_eq!(menu(true, false, &[]).0, [true, true, true, true, true, true], "default policy: as before");
        assert_eq!(menu(true, true, &[]), ([false, false, false, false, false, true], true), "read-only: the text copy stays");
        assert_eq!(menu(true, true, &[("edit.copy", false)]), ([false; 6], false), "nothing left: no empty box");
        assert!(!menu(true, false, &[("comment.list", false)]).0[1], "no Comments panel, no Reply");
        assert_eq!(menu(false, true, &[("edit.copy", false)]).0, [true, true, true, true, true, true], "no lock: every item stays");
    }

    /// `edit.copy` off: the copy of the selected text (⌘C, the menus, the bar) copies nothing.
    #[test]
    fn copying_selected_text_follows_edit_copy() {
        let glyph = pdfcraft_render::TextGlyph { text: "x".into(), rect: [0.0, 0.0, 10.0, 10.0], quad: [[0.0, 0.0]; 4], direction: [1.0, 0.0] };
        let text = pdfcraft_render::PageText { glyphs: vec![glyph], line_of: vec![0], space_before: vec![false] };
        // With a real selection: on by default, nothing copied once `edit.copy` is off.
        let copies = |policy: &[(&str, bool)]| {
            let mut app = with_policy_app(true, false, policy);
            app.views[0].texts.insert(0, std::sync::Arc::new(text.clone()));
            app.views[0].select_text(0, 0, 0);
            app.copy_selected_text(0, &egui::Context::default())
        };
        assert!(copies(&[]));
        assert!(!copies(&[("edit.copy", false)]));
    }

    /// `panelTabs: false` takes the tab strip ("Inspector") off the side panel; by default it shows.
    #[test]
    fn the_panel_tab_goes_when_the_host_asks() {
        use egui_kittest::kittest::Queryable;
        let shown = |hide: bool| {
            let mut app = with_policy_app(true, false, &[]);
            app.session.set_open_ownership(Ownership { hide_panel_tabs: hide, ..Default::default() });
            app.open_bytes("b.pdf", None, pdf()).unwrap();
            app.choose_right_panel(Some(crate::RightPanel::Pages));
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_| app);
            h.run_steps(4);
            assert_eq!(h.state_mut().panel_tabs_hidden(), hide);
            assert_eq!(h.state().right, Some(crate::RightPanel::Pages), "the panel itself stays");
            h.query_by_label("Inspector").is_some()
        };
        assert!(shown(false), "default: the tab shows as it did");
        assert!(!shown(true));
    }

    /// `parse_mode`, whatever the build: the document gets what the host said.
    fn open_scope_for_test(mode: &str) -> EditScope {
        parse_mode(Some(mode))
    }

    /// The View menu's Page display and the rail's Page display menu leave out what the host's
    /// policy turned off (the heading too, when nothing is left); a plain build keeps everything.
    #[test]
    fn the_view_menus_leave_out_commands_the_policy_turned_off() {
        use crate::chrome::{ViewMenuAllow, rail_view_menu};
        use egui_kittest::kittest::Queryable;
        let shown = |lock: bool, policy: &[(&str, bool)]| {
            let app = with_policy_app(lock, false, policy);
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(400.0, 600.0)).build_ui_state(
                |ui, app: &mut PdfCraftApp| {
                    let allow = ViewMenuAllow::of(app);
                    rail_view_menu(ui, &mut app.views[0], &allow);
                },
                app,
            );
            h.run_steps(2);
            ["Fit to width scrolling", "Fit visible", "Page display", "Single page", "Continuous scrolling", "Read mode", "Full screen mode", "Actual size"]
                .map(|l| h.query_by_label(l).is_some())
        };
        let all = shown(true, &[]);
        assert!(all.iter().all(|on| *on), "default policy: as before {all:?}");
        let off = [
            ("view.fit_width_scrolling", false),
            ("view.fit_visible", false),
            ("view.layout.single", false),
            ("view.layout.two_up", false),
            ("view.continuous", false),
            ("view.layout.cover", false),
            ("view.read_mode", false),
            ("view.full_screen", false),
        ];
        let gone = shown(true, &off);
        assert_eq!(gone, [false, false, false, false, false, false, false, true], "everything off but the zoom the policy cannot switch");
        assert_eq!(shown(false, &off), all, "no lock: the policy is not applied");
        // Only the continuous checkbox left: the heading stays, the layouts go.
        let some = shown(true, &[("view.layout.single", false), ("view.layout.two_up", false), ("view.layout.cover", false)]);
        assert!(some[2] && !some[3] && some[4]);
    }

    /// A top-level submenu whose commands are all off is not offered.
    #[test]
    fn a_submenu_with_every_command_off_is_not_offered() {
        let help: Vec<(&str, bool)> = pdfcraft_engine::commands::menu("Help").map(|s| (s.id, false)).collect();
        let app = with_policy_app(true, false, &help);
        assert!(!crate::commands::menu_shown(&app, "Help"));
        assert!(crate::commands::menu_shown(&app, "Edit"), "other menus keep their commands");
        let plain = with_policy_app(false, false, &help);
        assert!(crate::commands::menu_shown(&plain, "Help"), "no lock: as before");
    }
}

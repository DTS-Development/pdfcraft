//! pdfcraft-model — typed views over the PDF object graph (L2). See the README.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

/// Attributes a page inherits from its ancestors (ISO 32000-2 §7.7.3.4).
pub const INHERITABLE: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];

/// The largest `/UserUnit` honoured, as in Acrobat (a larger value counts as this one).
pub const MAX_USER_UNIT: f64 = 75_000.0;

/// A leaf page and its effective (inherited) attributes.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub obj: ObjRef,
    /// The page dictionary with inherited attributes filled in.
    pub dict: Dict,
}

fn rect(doc: &Document, o: Option<&Object>) -> Option<[f64; 4]> {
    let o = doc.resolve(o?);
    let v: Vec<f64> = o.as_array()?.iter().filter_map(|x| doc.resolve(x).as_f64()).collect();
    (v.len() == 4 && v.iter().all(|x| x.is_finite())).then(|| [v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])])
}

impl Page {
    /// The visible region (crop box clipped to the media box), in user space.
    pub fn crop(&self, doc: &Document) -> [f64; 4] {
        let media = rect(doc, self.dict.get(b"MediaBox")).unwrap_or([0.0, 0.0, 612.0, 792.0]);
        match rect(doc, self.dict.get(b"CropBox")) {
            Some(c) => {
                let r = [c[0].max(media[0]), c[1].max(media[1]), c[2].min(media[2]), c[3].min(media[3])];
                if r[2] > r[0] && r[3] > r[1] { r } else { media }
            }
            None => media,
        }
    }

    /// Clockwise rotation when displayed: 0, 90, 180 or 270. A `/Rotate` that isn't a multiple
    /// of 90 (ISO 32000-2 §7.7.3.3 requires one) counts as 0, as the renderer draws that page.
    pub fn rotation(&self, doc: &Document) -> i64 {
        let r = self.dict.get(b"Rotate").and_then(|o| doc.resolve(o).as_int()).unwrap_or(0).rem_euclid(360);
        if r % 90 == 0 { r } else { 0 }
    }

    /// The size of the page's user-space unit in points (`/UserUnit`; it isn't inherited), read
    /// as Acrobat reads it: a number from 1 up, at most [`MAX_USER_UNIT`]; anything else is 1.
    pub fn user_unit(&self, doc: &Document) -> f64 {
        self.dict.get(b"UserUnit").and_then(|o| doc.resolve(o).as_f64()).filter(|u| *u >= 1.0).map_or(1.0, |u| u.min(MAX_USER_UNIT))
    }

    /// The displayed size (width, height) in points, after `/UserUnit` and `/Rotate`.
    pub fn display_size(&self, doc: &Document) -> (f64, f64) {
        let c = self.crop(doc);
        let u = self.user_unit(doc);
        let (w, h) = ((c[2] - c[0]) * u, (c[3] - c[1]) * u);
        if self.rotation(doc) % 180 == 0 { (w, h) } else { (h, w) }
    }

    /// The matrix `[a b c d e f]` from display space (points, origin at the bottom-left of the
    /// page as shown, y up, after `/UserUnit` and `/Rotate`) to user space.
    pub fn view_matrix(&self, doc: &Document) -> [f64; 6] {
        let m = view_matrix_for(self.rotation(doc), self.crop(doc));
        let u = self.user_unit(doc);
        if u == 1.0 { m } else { [m[0] / u, m[1] / u, m[2] / u, m[3] / u, m[4], m[5]] }
    }
}

/// [`Page::view_matrix`] for a region `crop` (`[x0, y0, x1, y1]`) shown turned clockwise by
/// `rotation` (0, 90, 180 or 270): the matrix from the turned region's own display space
/// (origin at its bottom-left, y up) to the region's space. For a rectangle in user space it
/// puts an upright picture into that rectangle as the page displays it.
pub fn view_matrix_for(rotation: i64, crop: [f64; 4]) -> [f64; 6] {
    let [x0, y0, x1, y1] = crop;
    match rotation {
        90 => [0.0, 1.0, -1.0, 0.0, x1, y0],
        180 => [-1.0, 0.0, 0.0, -1.0, x1, y1],
        270 => [0.0, -1.0, 1.0, 0.0, x0, y1],
        _ => [1.0, 0.0, 0.0, 1.0, x0, y0],
    }
}

/// Leaf pages in document order, with inherited attributes resolved. Cycles and absurdly deep
/// trees are cut off rather than followed.
pub fn pages(doc: &Document) -> Vec<Page> {
    PageTree::new(doc).collect()
}

/// Leaf page `index` (0-based) of [`pages`]. While a [`PageCache`] is on, the tree is not walked again for a
/// document whose tree is the one last walked (only the leaf is read, as it is now).
pub fn page(doc: &Document, index: usize) -> Option<Page> {
    let cached = CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let trees = c.as_mut()?;
        if let Some(k) = trees.iter().position(|t| t.holds(doc)) {
            match trees[k].page(doc, index) {
                Some(found) => return Some(found),
                // (Not kept: it would be found first again.)
                None => drop(trees.remove(k)),
            }
        }
        WALKS.with(|w| w.set(w.get() + 1));
        let mut walk = PageTree::new(doc);
        let mut walked = Walked { root: doc.root(), source: doc.source_identity(), nodes: Vec::new(), leaves: Vec::new(), at: Default::default(), edited: Vec::new() };
        // The catalog too: it names the tree.
        if let Some(r) = doc.root() {
            walked.note(doc, r, &doc.get(r));
        }
        walk.walked = Some(walked);
        let all: Vec<Page> = walk.by_ref().collect();
        if let Some(t) = walk.walked.take() {
            if trees.len() >= CACHED_TREES {
                trees.remove(0);
            }
            trees.push(t);
        }
        Some(all.into_iter().nth(index))
    });
    match cached {
        Some(found) => found,
        None => PageTree::new(doc).nth(index),
    }
}

/// How many page trees a [`PageCache`] keeps (the working document and the states of an undo list can have
/// different ones).
const CACHED_TREES: usize = 4;

std::thread_local! {
    /// The page trees walked while a [`PageCache`] is on (`None`: off).
    static CACHE: std::cell::RefCell<Option<Vec<Walked>>> = const { std::cell::RefCell::new(None) };
    /// How many trees [`page`] has walked with the cache on (see [`page_walks`]).
    static WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many page trees [`page`] has walked on this thread while a [`PageCache`] was on: for tests that pin that a
/// tree is walked once.
#[doc(hidden)]
pub fn page_walks() -> usize {
    WALKS.with(|w| w.get())
}

/// While it lives, [`page`] keeps the page trees it walks: many edits of one page of a long document (each looks
/// the page up, often several times) then walk the tree once, not once a lookup. Nothing of a leaf is kept, only
/// where it is: the page is read as it is at each lookup. A tree is used again only for a document that reads the
/// same for its catalog, every node and every `/Kids` array: one from the same file in which none of them is
/// changed, or each changed one is the same changed object (a copy of the document, an undo state); and in which
/// no page up to the one looked up has been changed into something else than a page. Otherwise it is walked anew.
pub struct PageCache(bool);

impl PageCache {
    #[must_use = "the cache is on only while the guard lives"]
    pub fn on() -> Self {
        CACHE.with(|c| {
            let mut c = c.borrow_mut();
            let was = c.is_some();
            if !was {
                *c = Some(Vec::new());
            }
            PageCache(was)
        })
    }
}

impl Drop for PageCache {
    fn drop(&mut self) {
        if !self.0 {
            CACHE.with(|c| *c.borrow_mut() = None);
        }
    }
}

/// A walked page tree: every object it went through but the leaves, and each leaf with what it inherits.
struct Walked {
    root: Option<ObjRef>,
    /// The file the objects not changed were read from: in a document from the same one, such an object (not changed
    /// there either) reads the same. (Not the objects as read: those of the file are read anew once the document's
    /// cache of them has let them go, as a walk of a long tree does.)
    source: pdfcraft_cos::SourceIdentity,
    /// Each object the walk went through but the leaves, with the changed object when it was changed.
    nodes: Vec<(ObjRef, Option<std::sync::Arc<Object>>)>,
    leaves: Vec<(ObjRef, Inherited)>,
    /// Where each leaf's object is in `leaves`.
    at: std::collections::HashMap<u32, usize>,
    /// The leaves that were changed when the tree was walked (in order): what the file has for them is not known to
    /// be a page.
    edited: Vec<usize>,
}

impl Walked {
    /// Whether the leaves before `index` are all pages still. One not changed when the tree was walked nor now is the
    /// page it was (the file's object, read the same); the others are read. Those are found from the changed objects
    /// when they are fewer than the leaves before (a lookup of a page far into a long document, many times while a
    /// run of writes is put in), else from the leaves.
    fn pages_before(&self, doc: &Document, index: usize) -> bool {
        let is_page = |k: usize| doc.get(self.leaves[k].0).as_dict().is_some_and(|d| !is_pages(d));
        let walked = self.edited.iter().take_while(|k| **k < index).all(|k| is_page(*k));
        let edited = doc.edited_numbers();
        walked
            && if edited.len() < index {
                edited.filter_map(|n| self.at.get(&n).copied()).filter(|k| *k < index).all(is_page)
            } else {
                self.leaves[..index].iter().enumerate().all(|(k, (r, _))| !doc.is_edited(r.num) || is_page(k))
            }
    }

    fn note(&mut self, doc: &Document, r: ObjRef, obj: &std::sync::Arc<Object>) {
        self.nodes.push((r, doc.is_edited(r.num).then(|| obj.clone())));
    }

    fn holds(&self, doc: &Document) -> bool {
        doc.root() == self.root
            && doc.source_identity() == self.source
            && self.nodes.iter().all(|(r, o)| match o {
                None => !doc.is_edited(r.num),
                Some(o) => doc.is_edited(r.num) && std::sync::Arc::ptr_eq(&doc.get(*r), o),
            })
    }

    /// Leaf `index` as it is now (`Some(None)`: no such page). `None` when it or a leaf before it is no longer a
    /// page (the pages after it would come earlier: the tree is walked anew).
    fn page(&self, doc: &Document, index: usize) -> Option<Option<Page>> {
        let Some((node, inherited)) = self.leaves.get(index) else { return Some(None) };
        if !self.pages_before(doc, index) {
            return None;
        }
        let obj = doc.get(*node);
        let d = obj.as_dict()?;
        if is_pages(d) {
            return None;
        }
        Some(Some(leaf(*node, d, inherited)))
    }
}

fn is_pages(d: &Dict) -> bool {
    d.name(b"Type") == Some(b"Pages") || (d.contains(b"Kids") && d.name(b"Type") != Some(b"Page"))
}

/// A leaf page with what it inherits filled in.
fn leaf(node: ObjRef, d: &Dict, inherited: &Inherited) -> Page {
    let mut dict = d.clone();
    for (key, owner) in INHERITABLE.iter().zip(inherited) {
        if !dict.contains(key)
            && let Some(value) = owner.as_ref().and_then(|o| o.as_dict()).and_then(|d| d.get(key))
        {
            dict.set(key.to_vec(), value.clone());
        }
    }
    Page { obj: node, dict }
}

// Retain the owner of each inherited value rather than deep-cloning direct Resources on
// every edge. Only the final Page dictionaries need owned copies of those values.
type Inherited = [Option<std::sync::Arc<Object>>; 4];

struct Children {
    owner: std::sync::Arc<Object>,
    next: usize,
    inherited: Inherited,
}

impl Children {
    fn kids(&self) -> Option<&Vec<Object>> {
        match &*self.owner {
            Object::Dict(d) => d.get(b"Kids")?.as_array(),
            other => other.as_array(),
        }
    }
}

struct PageTree<'a> {
    doc: &'a Document,
    seen: std::collections::HashSet<ObjRef>,
    // One cursor per ancestor, never one entry per child. This also preserves the first
    // depth-first occurrence's attributes when malformed trees share a child.
    pending: Vec<Children>,
    /// What the walk went through, when it is kept ([`page`]).
    walked: Option<Walked>,
}

impl<'a> PageTree<'a> {
    fn new(doc: &'a Document) -> Self {
        let top = doc.root().and_then(|r| doc.get(r).as_dict().and_then(|d| d.reference(b"Pages")));
        let pending = top
            .into_iter()
            .map(|r| Children { owner: std::sync::Arc::new(Object::Array(vec![Object::Ref(r)])), next: 0, inherited: Default::default() })
            .collect();
        Self { doc, seen: Default::default(), pending, walked: None }
    }
}

impl Iterator for PageTree<'_> {
    type Item = Page;

    fn next(&mut self) -> Option<Page> {
        while let Some(parent) = self.pending.last_mut() {
            let Some(child) = parent.kids().and_then(|kids| kids.get(parent.next)) else {
                self.pending.pop();
                continue;
            };
            let node = child.as_ref();
            // A successful get means next is strictly below the allocated array length.
            parent.next += 1;
            let Some(node) = node else { continue };
            if self.seen.len() >= 1_000_000 {
                self.pending.clear();
                return None;
            }
            if !self.seen.insert(node) {
                continue;
            }
            let obj = self.doc.get(node);
            let Some(d) = obj.as_dict() else {
                // (Kept: should it become a page, the tree is another.)
                if let Some(w) = self.walked.as_mut() {
                    w.note(self.doc, node, &obj);
                }
                continue;
            };
            if !is_pages(d) {
                // What the ancestors give: the leaf's own entries are read with the leaf, as it is at each lookup.
                if let Some(w) = self.walked.as_mut() {
                    if self.doc.is_edited(node.num) {
                        w.edited.push(w.leaves.len());
                    }
                    w.at.insert(node.num, w.leaves.len());
                    w.leaves.push((node, parent.inherited.clone()));
                }
                return Some(leaf(node, d, &parent.inherited));
            }
            let mut inherited = parent.inherited.clone();
            for (key, owner) in INHERITABLE.iter().zip(&mut inherited) {
                if d.contains(key) {
                    *owner = Some(obj.clone());
                }
            }
            if let Some(w) = self.walked.as_mut() {
                w.note(self.doc, node, &obj);
            }
            let owner = match d.get(b"Kids") {
                Some(Object::Ref(r)) => {
                    let kids = self.doc.get(*r);
                    if let Some(w) = self.walked.as_mut() {
                        w.note(self.doc, *r, &kids);
                    }
                    kids
                }
                Some(Object::Array(_)) => obj.clone(),
                _ => continue,
            };
            self.pending.push(Children { owner, next: 0, inherited });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn doc(rotate: i64) -> Document {
        doc_with(rotate, "", "")
    }

    /// `pages` and `page` add entries to the page tree node and to the page.
    fn doc_with(rotate: i64, pages: &str, page: &str) -> Document {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] /Rotate {rotate} /Resources << /Font << >> >> {pages} >>"),
            format!("<< /Type /Page /Parent 2 0 R /CropBox [10 20 210 320] {page} >>"),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
        Document::open(Arc::new(out)).unwrap()
    }

    /// With the cache on, a page is found from the tree walked before but read as it is now; a document whose tree
    /// changed (or a copy with another tree) is walked anew.
    #[test]
    fn a_page_found_with_the_cache_on_is_read_as_it_is_now() {
        let mut d = doc(180);
        let root = ObjRef { num: 2, generation: 0 };
        let leaf = ObjRef { num: 3, generation: 0 };
        let _on = PageCache::on();
        assert_eq!(page(&d, 0), pages(&d).into_iter().next());
        assert_eq!(page(&d, 1), None);
        // The leaf's own entries: what it has now, and what it inherits once it no longer has it.
        d.update_dict(leaf, |dict| dict.set(b"Rotate".to_vec(), Object::Int(90))).unwrap();
        assert_eq!(page(&d, 0).unwrap().rotation(&d), 90);
        d.update_dict(leaf, |dict| {
            dict.remove(b"Rotate");
        })
        .unwrap();
        assert_eq!(page(&d, 0).unwrap().rotation(&d), 180);
        assert_eq!(page(&d, 0), pages(&d).into_iter().next());
        // Another page: the tree is another.
        let before = d.clone();
        let added = d.add(Object::Dict({
            let mut p = Dict::new();
            p.set(b"Type".to_vec(), Object::Name(b"Page".to_vec()));
            p.set(b"Parent".to_vec(), Object::Ref(root));
            p
        }));
        d.update_dict(root, |dict| {
            dict.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(leaf), Object::Ref(added)]));
            dict.set(b"Count".to_vec(), Object::Int(2));
        })
        .unwrap();
        assert_eq!(page(&d, 1).map(|p| p.obj), Some(added));
        assert_eq!(page(&before, 1), None);
        assert_eq!(page(&d, 1), pages(&d).into_iter().nth(1));
        // A page that became a node of the tree is not taken for a page.
        d.update_dict(added, |dict| {
            dict.set(b"Type".to_vec(), Object::Name(b"Pages".to_vec()));
            dict.set(b"Kids".to_vec(), Object::Array(Vec::new()));
        })
        .unwrap();
        assert_eq!(page(&d, 1), None);
    }

    /// A file of `n` pages in one node, each its own object.
    fn long_doc(n: usize) -> Document {
        let kids: String = (0..n).map(|i| format!("{} 0 R ", 3 + i)).collect();
        let mut objs = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_string(), format!("<< /Type /Pages /Kids [{kids}] /Count {n} /MediaBox [0 0 600 800] >>")];
        objs.extend((0..n).map(|i| format!("<< /Type /Page /Parent 2 0 R /Rotate {} >>", (i % 4) * 90)));
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
        Document::open(Arc::new(out)).unwrap()
    }

    /// A tree longer than the document keeps of the file's objects (they are read anew after a walk) is walked once
    /// for many lookups, in the document as it is changed and in a copy of it.
    #[test]
    fn a_long_page_tree_is_walked_once_with_the_cache_on() {
        for n in [2000, 10000] {
            let mut d = long_doc(n);
            let last = ObjRef { num: 2 + n as u32, generation: 0 };
            let _on = PageCache::on();
            let walks = page_walks();
            for i in 0..20 {
                assert_eq!(page(&d, n - 1).map(|p| p.obj), Some(last));
                d.update_dict(last, |dict| dict.set(b"Rotate".to_vec(), Object::Int(90 * (i % 4)))).unwrap();
                assert_eq!(page(&d, n - 1).unwrap().rotation(&d), 90 * (i % 4));
                assert_eq!(page(&d.clone(), n - 2).map(|p| p.obj.num), Some(1 + n as u32));
            }
            assert_eq!(page_walks() - walks, 1, "{n} pages");
            assert_eq!(page(&d, n - 1), pages(&d).pop());
            // A page before it that is no longer a page: the pages after it come one earlier.
            d.set(ObjRef { num: 3, generation: 0 }, Object::Null);
            assert_eq!(page(&d, n - 2), pages(&d).pop());
            assert_eq!(page(&d, n - 1), None);
        }
    }

    /// A tree walked in a copy where a leaf was changed into a page, used for the file it came from (where that leaf
    /// is no page): the pages after it are not taken one place too late.
    #[test]
    fn a_leaf_changed_when_the_tree_was_walked_is_read_in_the_file_it_came_from() {
        let mut out = b"%PDF-1.7\n".to_vec();
        let objs = ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>", "42", "<< /Type /Page /Parent 2 0 R >>"];
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
        let file = Document::open(Arc::new(out)).unwrap();
        let mut copy = file.clone();
        let made = ObjRef { num: 3, generation: 0 };
        copy.set(made, Object::Dict({
            let mut p = Dict::new();
            p.set(b"Type".to_vec(), Object::Name(b"Page".to_vec()));
            p
        }));
        let _on = PageCache::on();
        assert_eq!(page(&copy, 1).map(|p| p.obj.num), Some(4));
        assert_eq!(page(&file, 1), None);
        assert_eq!(page(&file, 0).map(|p| p.obj.num), Some(4));
    }

    #[test]
    fn repeated_children_do_not_queue_resource_copies() {
        let mut d = doc(0);
        let root = ObjRef { num: 2, generation: 0 };
        let leaf = ObjRef { num: 3, generation: 0 };
        d.update_dict(root, |dict| {
            // Modest fixture: the assertion measures retained work, not an OOM or timing.
            dict.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(leaf); 128]));
            let mut resources = Dict::new();
            resources.set(b"Payload".to_vec(), Object::Array(vec![Object::Int(42); 1024]));
            dict.set(b"Resources".to_vec(), Object::Dict(resources));
        })
        .unwrap();
        let mut walk = PageTree::new(&d);
        let p = walk.next().unwrap();
        assert_eq!(p.obj, leaf);
        assert_eq!(p.dict.get(b"Resources").unwrap().as_dict().unwrap().get(b"Payload").unwrap().as_array().unwrap().len(), 1024);
        assert!(walk.pending.len() <= 2, "duplicate edges retained {} pending entries", walk.pending.len());
        assert!(walk.next().is_none());
    }

    #[test]
    fn shared_children_keep_depth_first_order_and_nearest_attributes() {
        let mut d = doc(0);
        let root = ObjRef { num: 2, generation: 0 };
        let leaf = ObjRef { num: 3, generation: 0 };
        let mut second = d.get(leaf).as_dict().unwrap().clone();
        second.set(b"Rotate".to_vec(), Object::Int(180));
        let second = d.add(second);
        let mut branch = Dict::new();
        branch.set(b"Type".to_vec(), Object::name("Pages"));
        branch.set(b"Rotate".to_vec(), Object::Int(90));
        // A cycle, a shared child, an invalid entry, and an indirect Kids array.
        let kids = d.add(Object::Array(vec![Object::Ref(root), Object::Null, Object::Ref(leaf), Object::Ref(second)]));
        branch.set(b"Kids".to_vec(), Object::Ref(kids));
        let branch = d.add(branch);
        d.update_dict(root, |dict| {
            dict.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(branch), Object::Ref(leaf), Object::Ref(second)]));
        })
        .unwrap();
        let pages = pages(&d);
        assert_eq!(pages.iter().map(|p| p.obj).collect::<Vec<_>>(), vec![leaf, second]);
        assert_eq!(pages[0].rotation(&d), 90, "first depth-first occurrence supplies inheritance");
        assert_eq!(pages[1].rotation(&d), 180, "a leaf's own attribute wins");
        assert!(pages.iter().all(|p| p.dict.contains(b"Resources")));
    }

    #[test]
    fn wide_page_tree_retains_only_ancestor_cursors() {
        let mut d = doc(0);
        let root = ObjRef { num: 2, generation: 0 };
        let leaf = d.get(ObjRef { num: 3, generation: 0 }).as_dict().unwrap().clone();
        let kids: Vec<Object> = (0..64).map(|_| Object::Ref(d.add(leaf.clone()))).collect();
        d.update_dict(root, |dict| dict.set(b"Kids".to_vec(), Object::Array(kids.clone()))).unwrap();
        let mut walk = PageTree::new(&d);
        for kid in kids {
            assert_eq!(walk.next().unwrap().obj, kid.as_ref().unwrap());
            assert!(walk.pending.len() <= 2);
        }
        assert!(walk.next().is_none());
    }

    fn apply(m: [f64; 6], x: f64, y: f64) -> [f64; 2] {
        [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]
    }

    #[test]
    fn inherited_attributes_and_display_geometry() {
        for rotate in [0, 90, 180, 270, 450] {
            let d = doc(rotate);
            let p = &pages(&d)[0];
            assert!(p.dict.contains(b"Resources") && p.dict.contains(b"MediaBox"));
            assert_eq!(p.crop(&d), [10.0, 20.0, 210.0, 320.0]);
            let (w, h) = p.display_size(&d);
            let m = p.view_matrix(&d);
            // The displayed page's corners map onto the crop box's corners.
            let corners: Vec<[f64; 2]> = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)].iter().map(|(x, y)| apply(m, *x, *y)).collect();
            for c in &corners {
                assert!([10.0, 210.0].contains(&c[0]) && [20.0, 320.0].contains(&c[1]), "{rotate}: {c:?}");
            }
            // The displayed top-left corner is where a reader sees it.
            let tl = apply(m, 0.0, h);
            let expect = match rotate % 360 {
                0 => [10.0, 320.0],
                90 => [10.0, 20.0],
                180 => [210.0, 20.0],
                _ => [210.0, 320.0],
            };
            assert_eq!(tl, expect, "rotation {rotate}");
        }
    }

    /// A `/Rotate` that isn't a quarter turn counts as 0, as the renderer draws the page
    /// upright, so display space matches what's on screen.
    #[test]
    fn rotate_off_a_quarter_turn_counts_as_upright() {
        for rotate in [135, 30, -45, 359] {
            let d = doc(rotate);
            let p = &pages(&d)[0];
            assert_eq!(p.rotation(&d), 0, "{rotate}");
            assert_eq!(p.display_size(&d), (200.0, 300.0), "{rotate}");
            assert_eq!(p.view_matrix(&d), [1.0, 0.0, 0.0, 1.0, 10.0, 20.0], "{rotate}");
        }
        let d = doc(-90);
        assert_eq!(pages(&d)[0].rotation(&d), 270);
    }

    /// Display space is in points: `/UserUnit 2` doubles it. As in Acrobat, the value isn't
    /// inherited, values below 1 or not numbers count as 1, and values over 75,000 as 75,000.
    #[test]
    fn user_unit_scales_display_space() {
        for rotate in [0, 90, 180, 270] {
            let d = doc_with(rotate, "", "/UserUnit 2");
            let p = &pages(&d)[0];
            let (w, h) = p.display_size(&d);
            assert_eq!((w, h), if rotate % 180 == 0 { (400.0, 600.0) } else { (600.0, 400.0) }, "{rotate}");
            let plain = doc(rotate);
            let unscaled = pages(&plain)[0].view_matrix(&plain);
            for (x, y) in [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h), (37.0, 81.0)] {
                assert_eq!(apply(p.view_matrix(&d), x, y), apply(unscaled, x / 2.0, y / 2.0), "{rotate}: ({x}, {y})");
            }
        }
        for (pages_attrs, page_attrs, unit) in [
            ("/UserUnit 2", "", 1.0),
            ("", "/UserUnit 1.5", 1.5),
            ("", "/UserUnit 0.5", 1.0),
            ("", "/UserUnit 0", 1.0),
            ("", "/UserUnit -2", 1.0),
            ("", "/UserUnit /Two", 1.0),
            ("", "/UserUnit 100000", MAX_USER_UNIT),
        ] {
            let d = doc_with(0, pages_attrs, page_attrs);
            assert_eq!(pages(&d)[0].user_unit(&d), unit, "{pages_attrs} {page_attrs}");
        }
    }
}
